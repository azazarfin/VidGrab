document.addEventListener("DOMContentLoaded", () => {
  const api = window.vidGrabAPI;

  // DOM Elements
  const connectionStatus = document.getElementById("connection-status");
  const backendErrorOverlay = document.getElementById("backend-error-overlay");
  const retryBackendBtn = document.getElementById("retry-backend-btn");
  const openAppBtn = document.getElementById("open-app-btn");
  const offlineOpenAppBtn = document.getElementById("offline-open-app-btn");
  const recentOpenAppBtn = document.getElementById("recent-open-app-btn");
  const settingsBtn = document.getElementById("settings-btn");

  const tabBtns = document.querySelectorAll(".tab-btn");
  const tabContents = document.querySelectorAll(".tab-content");

  const queueList = document.getElementById("queue-list");
  const queueEmpty = document.getElementById("queue-empty");
  const recentSection = document.getElementById("recent-section");
  const recentList = document.getElementById("recent-list");

  const badgeQueue = document.getElementById("badge-queue");
  const badgeDetected = document.getElementById("badge-detected");

  const detectedList = document.getElementById("detected-list");
  const detectedEmpty = document.getElementById("detected-empty");
  const detectedRestartNotice = document.getElementById("detected-restart-notice");
  const detectedRestartSettingsBtn = document.getElementById("detected-restart-settings-btn");

  // Batch / Selection DOM Elements
  const detectedActions = document.getElementById("detected-actions");
  const detectedSelectAll = document.getElementById("detected-select-all");
  const detectedSelectedCountText = document.getElementById("detected-selected-count");
  const detectedDownloadBtn = document.getElementById("detected-download-btn");
  const detectedRemoveBtn = document.getElementById("detected-remove-btn");

  const batchModal = document.getElementById("batch-modal");
  const batchModalCloseBtn = document.getElementById("batch-modal-close-btn");
  const batchModalCancelBtn = document.getElementById("batch-modal-cancel-btn");
  const batchModalStartBtn = document.getElementById("batch-modal-start-btn");
  const batchQualitySelect = document.getElementById("batch-quality-select");
  const batchOptionAudioOnly = document.getElementById("batch-option-audio-only");

  let selectedDetectedUrls = new Set();
  let detectedCandidates = [];
  const jobSources = new Map();

  const videoUrlInput = document.getElementById("video-url-input");
  const pasteBtn = document.getElementById("paste-btn");
  const downloadBtn = document.getElementById("download-btn");

  // Modal Elements
  const formatModal = document.getElementById("format-modal");
  const modalHeaderTitle = document.getElementById("modal-header-title");
  const modalCloseBtn = document.getElementById("modal-close-btn");
  const modalCancelBtn = document.getElementById("modal-cancel-btn");
  const modalStartBtn = document.getElementById("modal-start-btn");
  const modalThumbnail = document.getElementById("modal-thumbnail");
  const modalTitle = document.getElementById("modal-title");
  const modalAuthor = document.getElementById("modal-author");
  const modalDuration = document.getElementById("modal-duration");
  const formatSelect = document.getElementById("format-select");
  const optionAudioOnly = document.getElementById("option-audio-only");
  const optionSubtitles = document.getElementById("option-subtitles");
  const optionThumbnail = document.getElementById("option-thumbnail");

  // Extended Modal Elements
  const modalSingleVideoContent = document.getElementById("modal-single-video-content");
  const videoQualityGroup = document.getElementById("video-quality-group");
  const audioFormatGroup = document.getElementById("audio-format-group");
  const audioFormatSelect = document.getElementById("audio-format-select");
  const subtitleOptionsGroup = document.getElementById("subtitle-options-group");
  const subtitleLangSelect = document.getElementById("subtitle-lang-select");
  const subtitleFormatSelect = document.getElementById("subtitle-format-select");
  const optionEmbedSubtitles = document.getElementById("option-embed-subtitles");

  // Playlist Modal Elements
  const modalPlaylistContent = document.getElementById("modal-playlist-content");
  const playlistTitle = document.getElementById("playlist-title");
  const playlistMeta = document.getElementById("playlist-meta");
  const playlistSelectedCount = document.getElementById("playlist-selected-count");
  const playlistSelectAll = document.getElementById("playlist-select-all");
  const playlistDeselectAll = document.getElementById("playlist-deselect-all");
  const playlistEntriesList = document.getElementById("playlist-entries-list");
  const playlistFormatSelect = document.getElementById("playlist-format-select");
  const customTitleInput = document.getElementById("custom-title-input");
  const optionCustomNaming = document.getElementById("option-custom-naming");
  const customNamingHelper = document.getElementById("custom-naming-helper");
  const customNamingHint = document.getElementById("custom-naming-hint");
  const loadLastTitleBtn = document.getElementById("load-last-title-btn");
  const resetCapturedTitleBtn = document.getElementById("reset-captured-title-btn");

  const modalDownloadDirInput = document.getElementById("modal-download-dir-input");
  const modalOutputTemplateInput = document.getElementById("modal-output-template-input");
  const playlistDownloadDirInput = document.getElementById("playlist-download-dir-input");
  const batchDownloadDirInput = document.getElementById("batch-download-dir-input");

  // Volatile Auth & Headers Drawer Elements
  const modalAuthDrawer = document.getElementById("modal-auth-drawer");
  const modalAuthBadge = document.getElementById("modal-auth-badge");
  const modalBearerInput = document.getElementById("modal-bearer-input");
  const modalBearerToggle = document.getElementById("modal-bearer-toggle");
  const modalOriginInput = document.getElementById("modal-origin-input");
  const modalRefererInput = document.getElementById("modal-referer-input");
  const modalCustomHeadersInput = document.getElementById("modal-custom-headers-input");
  const modalAllowedHostsInput = document.getElementById("modal-allowed-hosts-input");
  const modalAuthReprobeBtn = document.getElementById("modal-auth-reprobe-btn");
  const modalAuthClearBtn = document.getElementById("modal-auth-clear-btn");

  let modalAuthDirty = false;
  let modalHasCapturedAuth = false;

  // App State
  let tasksMap = new Map();
  let currentProbedUrl = "";
  let currentProbedData = null;
  let currentCandidate = null;
  let renderAllTimer = null;
  let activeTabId = null;
  let appDefaults = null;
  let counts = { total: 0, unfinished: 0 };
  let probeNumber = 0;
  let actionBusy = false;
  const clientStatus = document.getElementById("client-status");
  const agentTabBar = document.getElementById("agent-tab-bar");
  const targetTabSelect = document.getElementById("target-tab-select");
  const refreshTabsBtn = document.getElementById("refresh-tabs-btn");
  const checkRequestBtn = document.getElementById("check-request-btn");
  let fullTabMode = false;
  let ownTabId = null;
  const reviewRequestBtn = document.getElementById("review-request-btn");
  const loadMoreBtn = document.getElementById("load-more-btn");
  const jobsSummary = document.getElementById("jobs-summary");
  const freshProbeBtn = document.getElementById("fresh-probe-btn");
  const probeRecovery = document.getElementById("probe-recovery");
  const probeActionBtn = document.getElementById("probe-action-btn");
  let probeRecoveryAction = null;
  let probeDeadlineTimer = null;
  let expiredProbeRefreshed = false;
  let needsQualityChoice = false;

  const CUSTOM_NAMING_ENABLED_KEY = "customNamingEnabled";
  const LAST_CUSTOM_TITLE_KEY = "lastCustomTitle";
  let customNamingEnabled = false;
  let lastCustomTitle = "";
  let capturedProbedTitle = "";
  let customTitleEdited = false;
  let revertedToCaptured = false;

  function focusTitleInput(selectAll = false) {
    if (!customTitleInput || !formatModal.open) return;
    customTitleInput.focus();
    const len = customTitleInput.value.length;
    try {
      customTitleInput.setSelectionRange(selectAll ? 0 : len, len);
    } catch {}
  }

  function updateCustomNamingUI() {
    if (!optionCustomNaming || !customNamingHelper || !customNamingHint) return;
    const checked = optionCustomNaming.checked;
    const current = (customTitleInput?.value || "").trim();
    const captured = capturedProbedTitle.trim();
    const saved = lastCustomTitle.trim();

    optionCustomNaming.parentElement?.setAttribute(
      "title",
      saved
        ? `Keep and edit your previous custom name ("${saved}")`
        : "Keep the last custom name you set so you can edit it for the next video"
    );

    if (!checked) {
      customNamingHelper.hidden = true;
      if (loadLastTitleBtn) loadLastTitleBtn.hidden = true;
      if (resetCapturedTitleBtn) resetCapturedTitleBtn.hidden = true;
      return;
    }

    const canLoadLast = Boolean(saved && current !== saved);
    const canResetCaptured = Boolean(captured && current !== captured);
    if (loadLastTitleBtn) loadLastTitleBtn.hidden = !canLoadLast;
    if (resetCapturedTitleBtn) resetCapturedTitleBtn.hidden = !canResetCaptured;

    if (saved) {
      if (current === saved) {
        customNamingHint.textContent = captured && captured !== saved
          ? `Previous custom name · Captured: ${captured}`
          : "Reusing your previous custom name — edit for this video.";
      } else if (revertedToCaptured && captured) {
        customNamingHint.textContent = `Using captured name · Last custom kept: ${saved}`;
      } else {
        customNamingHint.textContent = captured && captured !== current
          ? `New custom name · Captured: ${captured}`
          : "Will remember this custom name for your next download.";
      }
    } else {
      customNamingHint.textContent = "Type a custom name — it will be pre-filled for your next video.";
    }
    customNamingHint.title = customNamingHint.textContent;
    customNamingHelper.hidden = false;
  }

  function applyLoadedCustomNaming() {
    if (optionCustomNaming) optionCustomNaming.checked = customNamingEnabled;
    if (formatModal.open && !currentProbedData?.is_playlist && !customTitleEdited && !revertedToCaptured) {
      if (customNamingEnabled && lastCustomTitle) {
        customTitleInput.value = lastCustomTitle;
      }
    }
    updateCustomNamingUI();
  }

  function loadCustomNamingState() {
    if (typeof chrome !== "undefined" && chrome.storage?.local?.get) {
      return new Promise(resolve => {
        chrome.storage.local.get([CUSTOM_NAMING_ENABLED_KEY, LAST_CUSTOM_TITLE_KEY], result => {
          customNamingEnabled = result?.[CUSTOM_NAMING_ENABLED_KEY] === true;
          lastCustomTitle = typeof result?.[LAST_CUSTOM_TITLE_KEY] === "string"
            ? result[LAST_CUSTOM_TITLE_KEY].trim()
            : "";
          applyLoadedCustomNaming();
          resolve();
        });
      });
    }
    try {
      customNamingEnabled = window.localStorage?.getItem(CUSTOM_NAMING_ENABLED_KEY) === "true";
      lastCustomTitle = (window.localStorage?.getItem(LAST_CUSTOM_TITLE_KEY) || "").trim();
    } catch {}
    applyLoadedCustomNaming();
    return Promise.resolve();
  }

  function persistCustomNamingState(patch) {
    if (typeof patch[CUSTOM_NAMING_ENABLED_KEY] === "boolean") {
      customNamingEnabled = patch[CUSTOM_NAMING_ENABLED_KEY];
    }
    if (typeof patch[LAST_CUSTOM_TITLE_KEY] === "string") {
      lastCustomTitle = patch[LAST_CUSTOM_TITLE_KEY].trim();
    }
    if (typeof chrome !== "undefined" && chrome.storage?.local?.set) {
      return new Promise(resolve => chrome.storage.local.set(patch, () => resolve()));
    }
    try {
      if (typeof patch[CUSTOM_NAMING_ENABLED_KEY] === "boolean") {
        window.localStorage?.setItem(CUSTOM_NAMING_ENABLED_KEY, String(customNamingEnabled));
      }
      if (typeof patch[LAST_CUSTOM_TITLE_KEY] === "string") {
        window.localStorage?.setItem(LAST_CUSTOM_TITLE_KEY, lastCustomTitle);
      }
    } catch {}
    return Promise.resolve();
  }

  const customNamingReady = loadCustomNamingState();

  if (customTitleInput) {
    customTitleInput.addEventListener("input", () => {
      customTitleEdited = true;
      revertedToCaptured = false;
      updateCustomNamingUI();
    });
    customTitleInput.addEventListener("keydown", (event) => {
      if (event.key === "Enter" && !modalStartBtn.disabled && !actionBusy && !currentProbedData?.is_playlist) {
        event.preventDefault();
        modalStartBtn.click();
      }
    });
  }

  if (optionCustomNaming) {
    optionCustomNaming.addEventListener("change", () => {
      const enabled = optionCustomNaming.checked;
      void persistCustomNamingState({ [CUSTOM_NAMING_ENABLED_KEY]: enabled });
      const current = (customTitleInput?.value || "").trim();
      const captured = capturedProbedTitle.trim();
      if (enabled) {
        revertedToCaptured = false;
        if (lastCustomTitle && (!customTitleEdited || !current || current === captured)) {
          customTitleInput.value = lastCustomTitle;
          customTitleEdited = false;
          focusTitleInput(false);
        } else if (!lastCustomTitle) {
          focusTitleInput(true);
        } else {
          focusTitleInput(false);
        }
      } else if (captured && (!customTitleEdited || current === lastCustomTitle)) {
        customTitleInput.value = capturedProbedTitle;
        customTitleEdited = false;
        revertedToCaptured = false;
      }
      updateCustomNamingUI();
    });
  }

  if (loadLastTitleBtn) {
    loadLastTitleBtn.addEventListener("click", () => {
      if (!lastCustomTitle || !customTitleInput) return;
      customTitleInput.value = lastCustomTitle;
      customTitleEdited = false;
      revertedToCaptured = false;
      focusTitleInput(false);
      updateCustomNamingUI();
    });
  }

  if (resetCapturedTitleBtn) {
    resetCapturedTitleBtn.addEventListener("click", () => {
      if (!capturedProbedTitle || !customTitleInput) return;
      customTitleInput.value = capturedProbedTitle;
      customTitleEdited = false;
      revertedToCaptured = true;
      focusTitleInput(false);
      updateCustomNamingUI();
    });
  }

  const TERMINAL_STATUSES = new Set(["complete", "failed", "cancelled"]);
  const PAUSABLE_STATUSES = new Set(["queued", "scheduled", "retry_wait", "downloading", "probing"]);

  function showClientStatus(message, error = false) {
    clientStatus.textContent = message;
    clientStatus.hidden = !message;
    clientStatus.setAttribute("role", error ? "alert" : "status");
    clientStatus.classList.toggle("error", error);
    checkRequestBtn.hidden = api.session.pending === null;
  }

  function updateDefaults() {
    for (const input of [modalDownloadDirInput, playlistDownloadDirInput, batchDownloadDirInput]) {
      input.readOnly = true;
      input.value = appDefaults?.download_dir || "";
    }
    modalOutputTemplateInput.readOnly = true;
    modalOutputTemplateInput.value = appDefaults?.filename_template || "";
    for (const select of [formatSelect, playlistFormatSelect, batchQualitySelect]) {
      const option = select.querySelector('option[value=""]');
      if (option) option.textContent = "App default (" + (appDefaults?.default_format || "loading") + ")";
    }
  }

  function isValidUrl(value) {
    try { window.vidGrabMediaUrl(value); return true; } catch { return false; }
  }

  function tokenizeShell(input) {
    const tokens = [];
    let current = "";
    let quote = null;
    let escaped = false;
    for (let i = 0; i < input.length; i++) {
      const ch = input[i];
      if (escaped) {
        if (ch !== "\n" && ch !== "\r") current += ch;
        escaped = false;
        continue;
      }
      if (ch === "\\" && quote !== "'") {
        escaped = true;
        continue;
      }
      if (quote) {
        if (ch === quote) quote = null;
        else current += ch;
        continue;
      }
      if (ch === "'" || ch === '"') {
        quote = ch;
        continue;
      }
      if (/\s/u.test(ch)) {
        if (current) { tokens.push(current); current = ""; }
      } else {
        current += ch;
      }
    }
    if (current) tokens.push(current);
    return tokens;
  }

  function parseRequestSnippet(raw) {
    const trimmed = String(raw || "").trim();
    if (!trimmed) return null;
    if (/^fetch\s*\(/iu.test(trimmed)) {
      const urlMatch = trimmed.match(/fetch\s*\(\s*["'`](https?:\/\/[^"'`]+)["'`]/iu);
      if (!urlMatch || !isValidUrl(urlMatch[1])) return null;
      const headers = {};
      const headersMatch = trimmed.match(/headers\s*:\s*\{([\s\S]*?)\}/iu);
      if (headersMatch) {
        const pairRe = /["'`]([^"'`]+)["'`]\s*:\s*["'`]([^"'`]+)["'`]/gu;
        let m;
        while ((m = pairRe.exec(headersMatch[1])) !== null) {
          headers[m[1].trim()] = m[2].trim();
        }
      }
      const refMatch = trimmed.match(/referrer\s*:\s*["'`](https?:\/\/[^"'`]+)["'`]/iu);
      return { url: urlMatch[1], headers, referer: refMatch?.[1] || null };
    }
    if (!/^curl(?:\.exe)?\s+/iu.test(trimmed)) return null;
    const normalized = trimmed.replace(/\\\r?\n/gu, " ").replace(/\^\r?\n/gu, " ");
    const tokens = tokenizeShell(normalized);
    let url = null;
    const headers = {};
    let referer = null;
    for (let i = 1; i < tokens.length; i++) {
      const tok = tokens[i];
      if ((tok === "-H" || tok === "--header") && tokens[i + 1]) {
        const rawHdr = tokens[++i];
        const idx = rawHdr.indexOf(":");
        if (idx > 0) {
          const name = rawHdr.slice(0, idx).trim();
          const val = rawHdr.slice(idx + 1).trim();
          if (name.toLowerCase() === "referer") referer = val;
          else if (name.toLowerCase() !== "cookie") headers[name] = val;
        }
      } else if ((tok === "-e" || tok === "--referer") && tokens[i + 1]) {
        referer = tokens[++i];
      } else if (tok === "--url" && tokens[i + 1]) {
        url = tokens[++i];
      } else if (!tok.startsWith("-") && !url && /^https?:\/\//iu.test(tok)) {
        url = tok;
      }
    }
    if (!url || !isValidUrl(url)) return null;
    return { url, headers, referer };
  }

  function populateAuthDrawer(headers = {}, referer = null, markDirty = false) {
    if (!modalBearerInput) return;
    let bearer = "";
    let origin = "";
    const extras = [];
    for (const [k, v] of Object.entries(headers || {})) {
      const lower = k.toLowerCase();
      if (lower === "authorization") {
        bearer = v;
      } else if (lower === "origin") {
        origin = v;
      } else if (lower === "referer") {
        if (!referer) referer = v;
      } else {
        extras.push(`${k}: ${v}`);
      }
    }
    modalBearerInput.value = bearer;
    modalBearerInput.type = "password";
    if (modalBearerToggle) modalBearerToggle.textContent = "Show";
    if (modalOriginInput) modalOriginInput.value = origin;
    if (modalRefererInput) modalRefererInput.value = referer || "";
    if (modalCustomHeadersInput) modalCustomHeadersInput.value = extras.join("\n");
    if (modalAllowedHostsInput && !markDirty) modalAllowedHostsInput.value = "";
    modalAuthDirty = markDirty;
    modalHasCapturedAuth = !markDirty && (Boolean(bearer || origin || extras.length || referer));
    updateAuthBadge();
  }

  function clearAuthDrawer(markDirty = false) {
    if (modalBearerInput) {
      modalBearerInput.value = "";
      modalBearerInput.type = "password";
    }
    if (modalBearerToggle) modalBearerToggle.textContent = "Show";
    if (modalOriginInput) modalOriginInput.value = "";
    if (modalRefererInput) modalRefererInput.value = "";
    if (modalCustomHeadersInput) modalCustomHeadersInput.value = "";
    if (modalAllowedHostsInput) modalAllowedHostsInput.value = "";
    if (modalAuthDrawer) modalAuthDrawer.open = false;
    modalAuthDirty = markDirty;
    modalHasCapturedAuth = false;
    updateAuthBadge();
  }

  function collectModalCustomAuth() {
    if (!modalAuthDirty) return null;
    const headers = {};
    const rawBearer = modalBearerInput?.value.trim() || "";
    if (rawBearer) {
      headers.Authorization = /^bearer\s+/iu.test(rawBearer) || /^basic\s+/iu.test(rawBearer)
        ? rawBearer
        : "Bearer " + rawBearer;
    }
    const rawOrigin = modalOriginInput?.value.trim() || "";
    if (rawOrigin) headers.Origin = rawOrigin;
    const rawExtras = modalCustomHeadersInput?.value || "";
    for (const line of rawExtras.split(/\r?\n/u)) {
      const idx = line.indexOf(":");
      if (idx > 0) {
        const name = line.slice(0, idx).trim();
        const value = line.slice(idx + 1).trim();
        if (name && value) headers[name] = value;
      }
    }
    const referer = modalRefererInput?.value.trim() || null;
    const hostsRaw = modalAllowedHostsInput?.value.trim() || "";
    const allowed_header_hosts = hostsRaw
      ? hostsRaw.split(/[,\s]+/u).map(s => s.trim()).filter(Boolean)
      : null;
    return {
      headers: Object.keys(headers).length ? headers : null,
      headers_edited: true,
      referer,
      allowed_header_hosts,
    };
  }

  function updateAuthBadge() {
    if (!modalAuthBadge) return;
    let count = 0;
    if (modalBearerInput?.value.trim()) count += 1;
    if (modalOriginInput?.value.trim()) count += 1;
    if (modalRefererInput?.value.trim()) count += 1;
    const extras = (modalCustomHeadersInput?.value || "").split(/\r?\n/u).filter(l => l.includes(":")).length;
    count += extras;
    if (count > 0) {
      modalAuthBadge.textContent = modalAuthDirty
        ? `${count} header${count === 1 ? "" : "s"}`
        : `Captured (${count})`;
      modalAuthBadge.hidden = false;
    } else {
      modalAuthBadge.textContent = "";
      modalAuthBadge.hidden = true;
    }
  }

  for (const field of [modalBearerInput, modalOriginInput, modalRefererInput, modalCustomHeadersInput, modalAllowedHostsInput]) {
    if (field) {
      field.addEventListener("input", () => {
        modalAuthDirty = true;
        updateAuthBadge();
      });
    }
  }
  if (modalBearerToggle && modalBearerInput) {
    modalBearerToggle.addEventListener("click", () => {
      const showing = modalBearerInput.type === "text";
      modalBearerInput.type = showing ? "password" : "text";
      modalBearerToggle.textContent = showing ? "Show" : "Hide";
    });
  }
  if (modalAuthClearBtn) {
    modalAuthClearBtn.addEventListener("click", () => {
      clearAuthDrawer(true);
      if (modalAuthDrawer) modalAuthDrawer.open = true;
    });
  }
  if (modalAuthReprobeBtn) {
    modalAuthReprobeBtn.addEventListener("click", () => {
      if (!currentProbedUrl) return;
      modalAuthDirty = true;
      const draftTitle = customTitleEdited ? customTitleInput?.value ?? null : null;
      void triggerProbe(currentProbedUrl, true, currentCandidate, null, { preserveAuth: true, draftTitle });
    });
  }

  async function refreshPermissions() {
    if (!detectedRestartNotice) return;
    try {
      const permissions = await api.getPermissions();
      detectedRestartNotice.hidden = !permissions?.request_observation_restart_required;
    } catch {
      detectedRestartNotice.hidden = true;
    }
  }
  if (detectedRestartSettingsBtn) detectedRestartSettingsBtn.addEventListener("click", () => settingsBtn.click());

  async function triggerOpenApp(triggerButton) {
    if (triggerButton) triggerButton.disabled = true;
    try {
      await api.openApp();
      showClientStatus("Opening VidGrab desktop app.");
    } catch (error) {
      showClientStatus(error?.message || "Could not open VidGrab. Check that the desktop companion is installed and connected.", true);
    } finally {
      if (triggerButton) triggerButton.disabled = false;
    }
  }

  for (const button of [openAppBtn, offlineOpenAppBtn, recentOpenAppBtn]) {
    if (button) button.addEventListener("click", () => { void triggerOpenApp(button); });
  }

  let ffmpegAvailable = false;
  function connect() {
    api.connect();
    void refreshPermissions();
    void api.getPending().then(pending => {
      reviewRequestBtn.hidden = pending.length === 0;
      if (pending.length) showClientStatus("A previous request may have succeeded. Review downloads before submitting the same request again.", true);
    }).catch(error => showClientStatus(error.message, true));
  }
  reviewRequestBtn.addEventListener("click", () => chrome.runtime.openOptionsPage());

  async function checkBackendHealth() {
    try { await api.sync(true); } catch (error) { onBackendOffline(error); }
  }

  function onBackendOffline(error) {
    connectionStatus.classList.remove("online");
    connectionStatus.querySelector(".status-text").textContent = error?.code === "APP_INCOMPATIBLE" ? "Update required" : "Unavailable";
    connectionStatus.title = error?.message || "Companion unavailable";
    backendErrorOverlay.hidden = false;
    backendErrorOverlay.querySelector("h3").textContent = error?.code === "APP_INCOMPATIBLE" ? "Update required" : "Companion unavailable";
    const description = backendErrorOverlay.querySelector("p");
    if (description) {
      description.textContent = error?.message || "Open VidGrab and test the native browser connection. Page detection in Detected remains usable.";
    }
    renderAll();
  }

  api.addEventListener("snapshot", event => {
    const state = event.detail;
    tasksMap = new Map(state.snapshot.jobs.map(job => [job.id, job]));
    appDefaults = state.snapshot.settings.values;
    counts = state.snapshot.counts;
    ffmpegAvailable = Boolean(state.capabilities.component_versions.ffmpeg);
    connectionStatus.classList.add("online");
    connectionStatus.querySelector(".status-text").textContent = "Connected";
    connectionStatus.title = "Native companion connected";
    backendErrorOverlay.hidden = true;
    const warning = document.getElementById("modal-ffmpeg-warning");
    if (warning) warning.style.display = ffmpegAvailable ? "none" : "block";
    loadMoreBtn.hidden = !state.snapshot.next_after;
    jobsSummary.textContent = state.snapshot.jobs.length + " shown · " + counts.total + " total · " + counts.unfinished + " unfinished";
    updateDefaults();
    renderAll();
  });

  api.addEventListener("connection_change", event => {
    if (!event.detail.connected) onBackendOffline(event.detail.error);
  });

  async function refreshLists() {
    try { await api.sync(); } catch (error) { showClientStatus(error.message, true); }
  }

  loadMoreBtn.addEventListener("click", async () => {
    loadMoreBtn.disabled = true;
    try { await api.loadMore(); } catch (error) { showClientStatus(error.message, true); }
    finally { loadMoreBtn.disabled = false; }
  });

  checkRequestBtn.addEventListener("click", async () => {
    checkRequestBtn.disabled = true;
    try {
      await api.retryPending();
      await api.sync(true);
      closeModal();
      showClientStatus("Request checked. Current downloads refreshed.");
    } catch (error) {
      if (error.details?.replay_available === false) reviewRequestBtn.hidden = false;
      showClientStatus(error.message, true);
    } finally { checkRequestBtn.disabled = false; }
  });

  window.addEventListener("pagehide", () => api.disconnect());

  // --- Helper: Format Utilities ---
  function formatBytes(bytes, decimals = 2) {
    if (!bytes) return "0 Bytes";
    const k = 1024;
    const dm = decimals < 0 ? 0 : decimals;
    const sizes = ["Bytes", "KB", "MB", "GB", "TB"];
    const i = Math.floor(Math.log(bytes) / Math.log(k));
    return parseFloat((bytes / Math.pow(k, i)).toFixed(dm)) + " " + sizes[i];
  }

  function formatSpeed(bytesPerSec) {
    if (!bytesPerSec || !Number.isFinite(bytesPerSec) || bytesPerSec <= 0) return "";
    return formatBytes(bytesPerSec, 1) + "/s";
  }

  function formatEta(seconds) {
    if (seconds === null || seconds === undefined || !Number.isFinite(seconds) || seconds < 0) return "";
    const total = Math.round(seconds);
    const hrs = Math.floor(total / 3600);
    const mins = Math.floor((total % 3600) / 60);
    const secs = total % 60;
    if (hrs > 0) return `${hrs}h ${mins}m`;
    if (mins > 0) return `${mins}m ${secs}s`;
    return `${secs}s`;
  }

  function formatDuration(seconds) {
    if (!seconds) return "0:00";
    const hrs = Math.floor(seconds / 3600);
    const mins = Math.floor((seconds % 3600) / 60);
    const secs = Math.floor(seconds % 60);
    if (hrs > 0) {
      return `${hrs}:${mins.toString().padStart(2, "0")}:${secs.toString().padStart(2, "0")}`;
    }
    return `${mins}:${secs.toString().padStart(2, "0")}`;
  }

  // --- DOM Rendering ---
  function renderAll() {
    if (renderAllTimer) cancelAnimationFrame(renderAllTimer);
    renderAllTimer = requestAnimationFrame(_renderAllNow);
  }

  function _renderAllNow() {
    const tasks = Array.from(tasksMap.values());
    const unfinishedTasks = tasks.filter(task => !TERMINAL_STATUSES.has(task.status));
    const recentTasks = tasks.filter(task => TERMINAL_STATUSES.has(task.status)).slice(0, 6);

    badgeQueue.textContent = counts.unfinished || unfinishedTasks.length;

    queueList.replaceChildren();
    if (unfinishedTasks.length === 0) {
      queueEmpty.style.display = backendErrorOverlay.hidden ? "flex" : "none";
    } else {
      queueEmpty.style.display = "none";
      for (const task of unfinishedTasks) {
        queueList.appendChild(createTaskCard(task));
      }
    }

    recentList.replaceChildren();
    recentSection.hidden = recentTasks.length === 0;
    for (const task of recentTasks) {
      recentList.appendChild(createTaskCard(task));
    }
  }

  function createTaskCard(task) {
    const card = document.createElement("div");
    card.className = "download-card";
    card.id = "task-card-" + task.id;
    const thumbnail = document.createElement("img");
    thumbnail.className = "card-thumbnail";
    thumbnail.src = "../icons/icon128.png";
    thumbnail.alt = "";
    card.appendChild(thumbnail);
    const content = document.createElement("div");
    content.className = "card-content";
    const title = document.createElement("div");
    title.className = "card-title";
    title.textContent = task.title || task.url || "Download";
    title.title = title.textContent;
    content.appendChild(title);
    if (!TERMINAL_STATUSES.has(task.status)) {
      const isIndeterminate = ["probing", "postprocessing"].includes(task.status)
        || (task.status === "downloading" && !(task.progress > 0));
      const progress = document.createElement("progress");
      progress.className = isIndeterminate ? "download-progress is-indeterminate" : "download-progress";
      progress.max = 100;
      if (!isIndeterminate) progress.value = task.progress;
      progress.setAttribute("aria-label", title.textContent + " progress");
      content.appendChild(progress);

      const statsParts = [];
      if (task.status === "probing") {
        statsParts.push("Checking media…");
      } else if (task.status === "postprocessing") {
        statsParts.push("Merging streams…");
      } else {
        const pct = task.progress > 0 && task.progress < 10
          ? task.progress.toFixed(1)
          : String(Math.round(task.progress || 0));
        statsParts.push(`${pct}%`);
      }
      if (task.status === "downloading") {
        const speedText = formatSpeed(task.speed);
        if (speedText) statsParts.push(speedText);
        const etaText = formatEta(task.eta);
        if (etaText) statsParts.push("ETA " + etaText);
      }
      if (task.file_size) statsParts.push(formatBytes(task.file_size, 1));
      if (statsParts.length) {
        const stats = document.createElement("div");
        stats.className = "card-progress-stats tabular";
        stats.textContent = statsParts.join(" · ");
        content.appendChild(stats);
      }
    }
    const meta = document.createElement("div");
    meta.className = "card-meta";
    const status = document.createElement("span");
    status.className = "card-status-badge " + task.status;
    status.textContent = {
      waiting_for_auth: "Fresh cookies needed",
      retry_wait: "Retry scheduled",
      waiting_children: "Waiting for playlist items",
      waiting_for_children: "Waiting for playlist items",
      cancelling: "Cancelling",
      pausing: "Pausing",
      paused: "Paused",
      scheduled: "Scheduled",
      probing: "Checking media",
      postprocessing: "Merging",
    }[task.status] || task.status;
    meta.appendChild(status);
    if (task.status === "complete" && task.file_size) {
      const sizeSpan = document.createElement("span");
      sizeSpan.className = "meta-details tabular";
      sizeSpan.textContent = formatBytes(task.file_size, 1);
      meta.appendChild(sizeSpan);
    }
    const headerRequired = task.error_code === "BROWSER_CONTEXT_REQUIRED";
    if (task.status === "waiting_for_auth" && headerRequired) status.textContent = "Fresh browser context needed";
    const sources = detectedCandidates.filter(candidate => candidate.url === task.url && candidate.id
      && candidate.browser_context?.tab_id === activeTabId && isValidUrl(candidate.frame_url));
    const sourceActions = [];
    if (["waiting_for_auth", "failed", "cancelled"].includes(task.status) && sources.length) {
      const group = document.createElement("div");
      group.className = "job-context";
      const label = document.createElement("label");
      label.htmlFor = "job-source-" + task.id;
      label.textContent = "Source frame";
      const select = document.createElement("select");
      select.id = label.htmlFor;
      select.className = "form-select";
      select.disabled = actionBusy;
      select.appendChild(new Option("Choose source frame", ""));
      for (const candidate of sources) {
        const frame = new URL(candidate.frame_url);
        select.appendChild(new Option("Frame " + candidate.browser_context.frame_id + " · " + frame.host + frame.pathname, candidate.id));
      }
      select.value = sources.some(candidate => candidate.id === jobSources.get(task.id)) ? jobSources.get(task.id) : "";
      select.addEventListener("change", () => {
        if (select.value) jobSources.set(task.id, select.value);
        else jobSources.delete(task.id);
        for (const button of sourceActions) button.disabled = actionBusy || !select.value;
      });
      group.append(label, select);
      content.appendChild(group);
    }
    if (task.error_code || task.retry_at || task.scheduled_at || task.file_path) {
      const detail = document.createElement("span");
      detail.className = "card-detail";
      detail.textContent = task.file_path
        || (task.scheduled_at && task.status === "scheduled" ? "Scheduled for " + new Date(task.scheduled_at).toLocaleString()
          : task.retry_at ? "Retry after " + new Date(task.retry_at * 1000).toLocaleString() : task.error_code);
      meta.appendChild(detail);
    }
    const actions = document.createElement("div");
    actions.className = "card-actions";
    const addAction = (label, execute, requiresSource = false) => {
      const button = document.createElement("button");
      button.className = "job-action";
      button.type = "button";
      button.textContent = label;
      button.disabled = actionBusy || (requiresSource && !jobSources.get(task.id));
      if (requiresSource) sourceActions.push(button);
      button.addEventListener("click", async () => {
        if (actionBusy || (requiresSource && !jobSources.get(task.id))) return;
        actionBusy = true; renderAll();
        try { await execute(); await api.sync(); showClientStatus("Download action accepted."); }
        catch (error) {
          showClientStatus(error.code === "REVISION_CONFLICT" ? "This download changed. Review its current state before trying again."
            : api.session.pending ? "The request may have succeeded. Check it before submitting another action." : error.message, true);
          if (!api.session.pending) await refreshLists();
        } finally { actionBusy = false; renderAll(); }
      });
      actions.appendChild(button);
    };
    const selectedSource = () => ({ candidate_id: jobSources.get(task.id) || null, ...(fullTabMode && Number.isInteger(activeTabId) ? { target_tab_id: activeTabId } : {}) });
    if (task.status === "waiting_for_auth") {
      if (headerRequired && !sources.length) addAction("Choose another source", chooseAnotherSource);
      else addAction(headerRequired ? "Share fresh context" : "Share fresh cookies", () => api.authenticate(task, selectedSource()),
        headerRequired || sources.length > 1);
    }
    if (PAUSABLE_STATUSES.has(task.status)) addAction("Pause", () => api.pauseDownload(task));
    if (task.status === "paused") addAction("Resume", () => api.resumeDownload(task));
    if (["failed", "cancelled"].includes(task.status)) addAction("Retry", () => api.retryDownload(task, selectedSource()),
      headerRequired || sources.length > 1);
    else if (task.status !== "complete" && task.status !== "cancelling") addAction("Cancel", () => api.cancelDownload(task));
    meta.appendChild(actions); content.appendChild(meta); card.appendChild(content);
    return card;
  }

  // --- Tab Navigation ---
  function switchTab(targetTab) {
    tabBtns.forEach(b => b.classList.toggle("active", b.getAttribute("data-tab") === targetTab));
    tabContents.forEach(c => c.classList.toggle("active", c.id === `panel-${targetTab}`));
    if (targetTab === "detected") void refreshPermissions();
  }

  tabBtns.forEach(btn => {
    btn.addEventListener("click", () => {
      switchTab(btn.getAttribute("data-tab"));
    });
  });

  // --- Quick Download Trigger & Probe ---
  function submitInputUrl() {
    const raw = videoUrlInput.value.trim();
    if (!raw) return;
    const snippet = parseRequestSnippet(raw);
    if (snippet) {
      videoUrlInput.value = snippet.url;
      populateAuthDrawer(snippet.headers, snippet.referer, true);
      if (modalAuthDrawer) modalAuthDrawer.open = true;
      showClientStatus("Extracted URL and volatile auth headers from request snippet.");
      void triggerProbe(snippet.url, false, null, null, { preserveAuth: true });
      return;
    }
    if (!isValidUrl(raw)) {
      showClientStatus("Enter an HTTP/HTTPS media URL or paste a DevTools cURL/fetch command.", true);
      return;
    }
    triggerProbe(raw);
  }

  downloadBtn.addEventListener("click", submitInputUrl);
  videoUrlInput.addEventListener("keydown", (e) => {
    if (e.key === "Enter") submitInputUrl();
  });

  pasteBtn.addEventListener("click", async () => {
    try {
      const text = await navigator.clipboard.readText();
      videoUrlInput.value = text;
      videoUrlInput.focus();
    } catch (err) {
      console.warn("Could not read from clipboard:", err);
    }
  });

  function clearProbeRecovery() {
    clearTimeout(probeDeadlineTimer);
    probeDeadlineTimer = null;
    probeRecoveryAction = null;
    probeRecovery.hidden = true;
    probeActionBtn.hidden = true;
    probeActionBtn.disabled = false;
    freshProbeBtn.hidden = true;
  }

  function chooseAnotherSource() {
    closeModal();
    switchTab("detected");
  }

  function showProbeFailure(error) {
    clearProbeRecovery();
    currentProbedData = null;
    modalStartBtn.disabled = true;
    modalTitle.textContent = "Video information unavailable";
    modalAuthor.textContent = error.message;
    if (["AUTH_REQUIRED", "AUTH_CONTEXT_EXPIRED", "BROWSER_CONTEXT_REQUIRED"].includes(error.code)) {
      probeActionBtn.textContent = "Open source page";
      probeRecoveryAction = () => {
        const source = currentCandidate?.page_url || currentProbedUrl;
        if (isValidUrl(source)) chrome.tabs.create({ url: source });
      };
      freshProbeBtn.hidden = false;
    } else if (error.code === "RATE_LIMITED") {
      const deadline = Number.isFinite(error.retry_at) ? error.retry_at * 1000 : null;
      const updateDeadline = () => {
        const remaining = deadline === null ? 0 : Math.max(0, deadline - Date.now());
        probeActionBtn.textContent = remaining ? "Retry after " + new Date(deadline).toLocaleString() : "Retry probe";
        probeActionBtn.disabled = remaining > 0;
        if (remaining) probeDeadlineTimer = setTimeout(updateDeadline, Math.min(remaining, 2147483647));
      };
      updateDeadline();
      probeRecoveryAction = () => {
        if (deadline !== null && Date.now() < deadline) return;
        void triggerProbe(currentProbedUrl, true, currentCandidate);
      };
    } else if (error.code === "APP_INCOMPATIBLE") {
      probeActionBtn.textContent = "Review VidGrab update";
      probeRecoveryAction = () => chrome.runtime.openOptionsPage();
    } else if (error.code === "APP_UNAVAILABLE") {
      probeActionBtn.textContent = "Open in VidGrab";
      probeRecoveryAction = () => { void triggerOpenApp(probeActionBtn); };
    } else if (["UNSUPPORTED_MEDIA", "BROWSER_CONTEXT_EXPIRED", "FORMAT_UNAVAILABLE"].includes(error.code)) {
      probeActionBtn.textContent = "Choose another source";
      probeRecoveryAction = chooseAnotherSource;
    } else if (["PROBE_EXPIRED", "PROBE_CONTEXT_SCOPE"].includes(error.code)) {
      freshProbeBtn.hidden = false;
    } else if (["NETWORK_ERROR", "HTTP_ERROR"].includes(error.code)) {
      probeActionBtn.textContent = "Retry probe";
      probeRecoveryAction = () => { void triggerProbe(currentProbedUrl, true, currentCandidate); };
    }
    freshProbeBtn.textContent = currentCandidate || ["PROBE_EXPIRED", "PROBE_CONTEXT_SCOPE"].includes(error.code)
      ? "Probe with fresh context" : "Probe with fresh cookies";
    probeActionBtn.hidden = probeRecoveryAction === null;
    probeRecovery.hidden = probeActionBtn.hidden && freshProbeBtn.hidden;
  }

  probeActionBtn.addEventListener("click", () => {
    if (!probeActionBtn.disabled && probeRecoveryAction) probeRecoveryAction();
  });

  function modalSelection() {
    return { format: currentProbedData?.formats?.find(format => format.format_id === formatSelect.value),
      title: customTitleInput.value, custom_naming: Boolean(optionCustomNaming?.checked),
      title_edited: customTitleEdited, reverted_to_captured: revertedToCaptured,
      audio_only: optionAudioOnly.checked, audio_format: audioFormatSelect.value,
      subtitles: optionSubtitles.checked, languages: Array.from(subtitleLangSelect.selectedOptions).map(option => option.value),
      subtitle_format: subtitleFormatSelect.value, embed_subtitles: optionEmbedSubtitles.checked, thumbnail: optionThumbnail.checked };
  }

  function equivalentFormat(left, right) {
    return left.resolution === right.resolution && left.ext === right.ext && (left.fps ?? null) === (right.fps ?? null)
      && (left.container || left.ext) === (right.container || right.ext)
      && (left.acodec === "none" || !left.acodec) === (right.acodec === "none" || !right.acodec);
  }

  function restoreModalSelection(review, info) {
    const equivalent = review.format && info.formats?.find(format => equivalentFormat(review.format, format));
    formatSelect.value = equivalent?.format_id || "";
    if (optionCustomNaming) optionCustomNaming.checked = Boolean(review.custom_naming);
    customTitleEdited = Boolean(review.title_edited);
    revertedToCaptured = Boolean(review.reverted_to_captured);
    customTitleInput.value = review.title;
    updateCustomNamingUI();
    optionAudioOnly.checked = review.audio_only && !optionAudioOnly.disabled;
    audioFormatSelect.value = review.audio_format;
    optionSubtitles.checked = review.subtitles && !optionSubtitles.disabled;
    for (const option of subtitleLangSelect.options) option.selected = review.languages.includes(option.value);
    subtitleFormatSelect.value = review.subtitle_format;
    optionEmbedSubtitles.checked = review.embed_subtitles && !optionEmbedSubtitles.disabled;
    optionThumbnail.checked = review.thumbnail && !optionThumbnail.disabled;
    optionAudioOnly.dispatchEvent(new Event("change"));
    optionSubtitles.dispatchEvent(new Event("change"));
    needsQualityChoice = Boolean(review.format && !equivalent);
    modalStartBtn.disabled = needsQualityChoice;
    modalAuthor.textContent = equivalent || !review.format
      ? "Formats refreshed once. Review the selection, then press Start Download."
      : "Formats refreshed once. The previous quality is unavailable. Choose another quality before starting.";
    formatSelect.focus();
  }

  formatSelect.addEventListener("change", () => {
    needsQualityChoice = false;
    if (currentProbedData && !actionBusy) modalStartBtn.disabled = false;
  });

  async function triggerProbe(url, fresh = false, candidate = null, review = null, { preserveAuth = false, expandAuth = false, draftTitle = null } = {}) {
    const sequence = ++probeNumber;
    if (review === null) expiredProbeRefreshed = false;
    needsQualityChoice = false;
    currentProbedUrl = url;
    currentProbedData = null;
    currentCandidate = candidate;
    if (!preserveAuth) {
      clearAuthDrawer(false);
    }
    if (expandAuth && modalAuthDrawer) {
      modalAuthDrawer.open = true;
    }
    showModalLoading();
    if (typeof draftTitle === "string" && customTitleInput) {
      customTitleInput.value = draftTitle;
      customTitleEdited = true;
      revertedToCaptured = false;
      updateCustomNamingUI();
    }
    updateDefaults();
    clearProbeRecovery();
    formatModal.classList.add("active");
    if (!formatModal.open) formatModal.showModal();
    if (!preserveAuth && candidate?.has_auth_headers && typeof api.getCapturedHeaders === "function") {
      try {
        const captured = await api.getCapturedHeaders(candidate);
        if (sequence === probeNumber && captured && (Object.keys(captured.headers || {}).length || captured.referer)) {
          populateAuthDrawer(captured.headers || {}, captured.referer || null, false);
        }
      } catch {}
    }
    try {
      const custom_auth = collectModalCustomAuth();
      const targetTabOpt = fullTabMode && Number.isInteger(activeTabId) ? { target_tab_id: activeTabId } : {};
      const [info] = await Promise.all([
        api.probeUrl(url, { fresh, candidate_id: candidate?.id || null, ...targetTabOpt, ...(custom_auth ? { custom_auth } : {}) }),
        customNamingReady,
      ]);
      if (sequence !== probeNumber || currentProbedUrl !== url) return;
      currentProbedData = info;
      showModalDetails(info);
      updateDefaults();
      if (review) restoreModalSelection(review, info);
    } catch (error) {
      if (sequence !== probeNumber) return;
      showProbeFailure(error);
    }
  }
  freshProbeBtn.addEventListener("click", () => { if (currentProbedUrl) void triggerProbe(currentProbedUrl, true, currentCandidate, null, { preserveAuth: modalAuthDirty }); });

  // --- Extended Option Listeners ---
  optionAudioOnly.addEventListener("change", () => {
    if (optionAudioOnly.checked) {
      videoQualityGroup.style.display = "none";
      audioFormatGroup.style.display = "block";
      needsQualityChoice = false;
      if (currentProbedData && !actionBusy) modalStartBtn.disabled = false;
    } else {
      videoQualityGroup.style.display = "block";
      audioFormatGroup.style.display = "none";
    }
  });

  optionSubtitles.addEventListener("change", () => {
    subtitleOptionsGroup.style.display = optionSubtitles.checked ? "block" : "none";
  });

  playlistSelectAll.addEventListener("click", () => {
    playlistEntriesList.querySelectorAll(".playlist-item-checkbox").forEach(cb => cb.checked = true);
    updatePlaylistSelectedCount();
  });

  playlistDeselectAll.addEventListener("click", () => {
    playlistEntriesList.querySelectorAll(".playlist-item-checkbox").forEach(cb => cb.checked = false);
    updatePlaylistSelectedCount();
  });

  function updatePlaylistSelectedCount() {
    const checked = playlistEntriesList.querySelectorAll(".playlist-item-checkbox:checked");
    playlistSelectedCount.textContent = `${checked.length} of ${playlistEntriesList.querySelectorAll(".playlist-item-checkbox").length} items selected`;
    modalStartBtn.disabled = checked.length === 0;
  }

  // --- Modal View Management ---
  function showModalLoading() {
    modalThumbnail.src = "../icons/icon128.png";
    modalTitle.textContent = "Fetching video information...";
    modalAuthor.textContent = "Reading media information…";
    modalDuration.textContent = "";
    formatSelect.replaceChildren(new Option("App default", ""));
    formatSelect.disabled = true;
    modalStartBtn.disabled = true;

    optionAudioOnly.checked = false;
    optionSubtitles.checked = false;
    optionThumbnail.checked = false;
    optionEmbedSubtitles.checked = false;
    videoQualityGroup.style.display = "block";
    audioFormatGroup.style.display = "none";
    subtitleOptionsGroup.style.display = "none";
    subtitleLangSelect.innerHTML = "";

    modalSingleVideoContent.style.display = "block";
    modalPlaylistContent.style.display = "none";

    capturedProbedTitle = "";
    customTitleEdited = false;
    revertedToCaptured = false;
    if (optionCustomNaming) optionCustomNaming.checked = customNamingEnabled;
    if (customTitleInput) {
      customTitleInput.value = customNamingEnabled && lastCustomTitle ? lastCustomTitle : "";
    }
    updateCustomNamingUI();
  }

  function showModalDetails(info) {
    for (const checkbox of [optionAudioOnly, optionSubtitles, optionEmbedSubtitles, optionThumbnail]) {
      checkbox.disabled = !ffmpegAvailable;
      if (!ffmpegAvailable) checkbox.checked = false;
      checkbox.parentElement.style.opacity = ffmpegAvailable ? "1" : "0.5";
      checkbox.parentElement.style.pointerEvents = ffmpegAvailable ? "auto" : "none";
    }
    if (!ffmpegAvailable) {
      videoQualityGroup.style.display = "block";
      audioFormatGroup.style.display = "none";
      subtitleOptionsGroup.style.display = "none";
    }

    if (info.is_playlist) {
      modalHeaderTitle.textContent = "Download Playlist";
      modalSingleVideoContent.style.display = "none";
      modalPlaylistContent.style.display = "block";

      playlistTitle.textContent = info.title;
      playlistMeta.textContent = `${info.entries ? info.entries.length : 0} videos • ${info.uploader || "Unknown Channel"}`;

      playlistEntriesList.innerHTML = "";
      if (info.entries && info.entries.length > 0) {
        info.entries.forEach((entry, idx) => {
          const row = document.createElement("div");
          row.className = "playlist-entry-row";

          const checkbox = document.createElement("input");
          checkbox.type = "checkbox";
          checkbox.checked = true;
          checkbox.className = "playlist-item-checkbox";
          checkbox.dataset.position = String(idx + 1);
          checkbox.dataset.url = entry.url;
          checkbox.dataset.title = entry.title;
          checkbox.dataset.thumbnail = entry.thumbnail || "";
          checkbox.dataset.duration = entry.duration || "";
          checkbox.addEventListener("change", updatePlaylistSelectedCount);

          const thumbnail = document.createElement("img");
          thumbnail.src = entry.thumbnail || "../icons/icon128.png";
          thumbnail.className = "playlist-entry-thumb";
          thumbnail.alt = "";

          const titleText = document.createElement("span");
          titleText.textContent = `${idx + 1}. ${entry.title}`;
          titleText.className = "playlist-entry-title";

          const durationText = document.createElement("span");
          durationText.textContent = entry.duration ? formatDuration(entry.duration) : "";
          durationText.className = "playlist-entry-dur tabular";

          row.append(checkbox, thumbnail, titleText, durationText);
          playlistEntriesList.appendChild(row);
        });
      }

      updatePlaylistSelectedCount();
      modalStartBtn.disabled = false;
    } else {
      modalHeaderTitle.textContent = "Download Options";
      modalSingleVideoContent.style.display = "block";
      modalPlaylistContent.style.display = "none";

      modalThumbnail.src = info.thumbnail || "../icons/icon128.png";
      modalTitle.textContent = info.title || "Unknown Title";
      capturedProbedTitle = info.title || "";
      if (optionCustomNaming) optionCustomNaming.checked = customNamingEnabled;
      if (!customTitleEdited) {
        if (customNamingEnabled && lastCustomTitle) {
          customTitleInput.value = lastCustomTitle;
          revertedToCaptured = false;
        } else {
          customTitleInput.value = capturedProbedTitle;
          revertedToCaptured = false;
        }
      }
      updateCustomNamingUI();
      modalAuthor.textContent = info.uploader || "Unknown Uploader";
      modalDuration.textContent = info.duration ? formatDuration(info.duration) : "";

      formatSelect.innerHTML = "";
      const bestOpt = document.createElement("option");
      bestOpt.value = "";
      bestOpt.textContent = "App default (" + (appDefaults?.default_format || "loading") + ")";
      formatSelect.appendChild(bestOpt);

      if (info.formats) {
        const uniqueFormats = new Set();
        const cleanFormats = [];
        info.formats.forEach(f => {
          const identity = JSON.stringify([f.resolution, f.ext, f.fps, f.container, f.acodec === "none" || !f.acodec]);
          if (f.resolution && !uniqueFormats.has(identity)) {
            uniqueFormats.add(identity);
            cleanFormats.push(f);
          }
        });
        cleanFormats.forEach(f => {
          const opt = document.createElement("option");
          opt.value = f.format_id;
          const sizeStr = f.filesize ? ` (~${formatBytes(f.filesize)})` : "";
          opt.textContent = `${f.resolution} (${f.ext.toUpperCase()}${f.fps ? ", " + f.fps + " fps" : ""})${sizeStr}`;
          formatSelect.appendChild(opt);
        });
      }

      subtitleLangSelect.innerHTML = "";
      if (info.subtitles && Object.keys(info.subtitles).length > 0) {
        Object.keys(info.subtitles).forEach(lang => {
          const opt = document.createElement("option");
          opt.value = lang;
          const subType = info.subtitles[lang][0]?.name || "Official";
          opt.textContent = `${lang.toUpperCase()} (${subType})`;
          subtitleLangSelect.appendChild(opt);
        });
      } else {
        const opt = document.createElement("option");
        opt.value = "";
        opt.textContent = "No subtitles available";
        opt.disabled = true;
        subtitleLangSelect.appendChild(opt);
      }

      formatSelect.disabled = false;
      modalStartBtn.disabled = false;
      if (customNamingEnabled && !modalAuthDrawer?.open) {
        focusTitleInput(!lastCustomTitle && !customTitleEdited);
      }
    }
  }

  function closeModal() {
    ++probeNumber;
    clearProbeRecovery();
    clearAuthDrawer(false);
    formatModal.classList.remove("active");
    if (formatModal.open) formatModal.close();
    currentProbedUrl = "";
    currentProbedData = null;
    currentCandidate = null;
    capturedProbedTitle = "";
    customTitleEdited = false;
    revertedToCaptured = false;
    if (customTitleInput) customTitleInput.value = "";
    if (modalDownloadDirInput) modalDownloadDirInput.value = "";
    if (modalOutputTemplateInput) modalOutputTemplateInput.value = "";
    if (playlistDownloadDirInput) playlistDownloadDirInput.value = "";
    updateCustomNamingUI();
  }

  modalCloseBtn.addEventListener("click", closeModal);
  modalCancelBtn.addEventListener("click", closeModal);
  formatModal.addEventListener("cancel", event => { event.preventDefault(); closeModal(); });

  modalStartBtn.addEventListener("click", async () => {
    if (!currentProbedUrl || !currentProbedData || actionBusy || needsQualityChoice) return;
    const submissionSequence = probeNumber;
    modalStartBtn.disabled = true;
    actionBusy = true;
    const review = modalSelection();
    showClientStatus("");
    try {
      let formatId;
      let options;
      let probeId = null;
      if (currentProbedData.is_playlist) {
        const selected = Array.from(playlistEntriesList.querySelectorAll(".playlist-item-checkbox:checked"));
        if (!selected.length) throw new Error("Select at least one playlist item.");
        formatId = playlistFormatSelect.value || null;
        options = { is_playlist: true, playlist_items: selected.map(checkbox => checkbox.dataset.position).join(","),
          audio_only: formatId === "bestaudio/best", audio_format: "mp3" };
      } else {
        formatId = optionAudioOnly.checked ? null : formatSelect.value || null;
        const selected = currentProbedData.formats?.find(format => format.format_id === formatId);
        if (selected && !optionAudioOnly.checked) probeId = currentProbedData.probe_id;
        const isNativeStreamFormat = selected?.container === "hls" || selected?.container === "dash"
          || (typeof formatId === "string" && (formatId.startsWith("hls-") || formatId.startsWith("dash-")));
        if (!optionAudioOnly.checked && !isNativeStreamFormat && selected?.vcodec && selected.vcodec !== "none" && (!selected.acodec || selected.acodec === "none")) {
          formatId += "+bestaudio/best";
        }
        const languages = Array.from(subtitleLangSelect.selectedOptions).map(option => option.value).filter(Boolean);
        options = { audio_only: optionAudioOnly.checked, audio_format: audioFormatSelect.value,
          download_subtitles: optionSubtitles.checked, subtitle_langs: languages.length ? languages : null,
          subtitle_format: subtitleFormatSelect.value, embed_subtitles: optionEmbedSubtitles.checked,
          embed_thumbnail: optionThumbnail.checked };
      }
      const custom_auth = collectModalCustomAuth();
      const submittedTitle = customTitleInput.value.trim();
      const finalTitle = submittedTitle || currentProbedData.title;
      const capturedTrimmed = capturedProbedTitle.trim();
      const shouldRememberCustomTitle = !currentProbedData.is_playlist
        && Boolean(submittedTitle)
        && !revertedToCaptured
        && (
          (customTitleEdited && submittedTitle !== capturedTrimmed)
          || (Boolean(optionCustomNaming?.checked) && (customTitleEdited || submittedTitle === lastCustomTitle))
        );
      const targetTabOpt = fullTabMode && Number.isInteger(activeTabId) ? { target_tab_id: activeTabId } : {};
      await api.startDownload(currentProbedUrl, formatId, finalTitle,
        currentProbedData.thumbnail, options, { candidate_id: currentCandidate?.id || null, probe_id: probeId, ...targetTabOpt, ...(custom_auth ? { custom_auth } : {}) });
      if (shouldRememberCustomTitle) {
        await persistCustomNamingState({ [LAST_CUSTOM_TITLE_KEY]: submittedTitle });
      }
      videoUrlInput.value = "";
      closeModal();
      await api.sync();
      switchTab("queue");
      showClientStatus("Download queued.");
    } catch (error) {
      if (submissionSequence !== probeNumber && !api.session.pending) return;
      if (error.code === "PROBE_EXPIRED" && !api.session.pending) {
        if (!expiredProbeRefreshed) {
          expiredProbeRefreshed = true;
          await triggerProbe(currentProbedUrl, true, currentCandidate, review, { preserveAuth: modalAuthDirty });
        } else showProbeFailure({ ...error, message: "The refreshed selection expired again. Probe explicitly to review new formats." });
        return;
      }
      if (api.session.pending) closeModal();
      else if (["AUTH_REQUIRED", "AUTH_CONTEXT_EXPIRED", "BROWSER_CONTEXT_REQUIRED", "BROWSER_CONTEXT_EXPIRED", "PROBE_CONTEXT_SCOPE", "APP_INCOMPATIBLE", "APP_UNAVAILABLE"].includes(error.code)) showProbeFailure(error);
      else modalAuthor.textContent = error.message;
      showClientStatus(api.session.pending ? "The request may have succeeded. Check it before starting another download." : error.message, true);
      if (api.session.pending) checkRequestBtn.focus();
    } finally { actionBusy = false; modalStartBtn.disabled = !currentProbedData || needsQualityChoice; renderAll(); }
  });

  retryBackendBtn.addEventListener("click", () => { void checkBackendHealth(); });

  settingsBtn.addEventListener("click", () => {
    if (typeof chrome !== "undefined" && chrome.runtime && chrome.runtime.openOptionsPage) {
      chrome.runtime.openOptionsPage();
    } else {
      const url = typeof chrome !== "undefined" && chrome.runtime ? chrome.runtime.getURL("options/options.html") : "../options/options.html";
      window.open(url);
    }
  });

  // --- Detected Videos Handling ---
  const selectionKey = video => video.id || video.url;
  function loadDetectedVideos() {
    if (activeTabId == null) return;
    const storageKey = `detected_videos_${activeTabId}`;
    chrome.storage.local.get([storageKey], (result) => {
      renderDetectedVideos(result[storageKey] || []);
    });
  }

  function detectedDisplayRank(video) {
    if (video.browser_local) return 500;
    if (video.kind === "hls") {
      const info = window.vidGrabMedia?.hlsStreamInfo?.(video.url);
      if (info?.role === "master") return 6000;
      if (info?.role === "unknown") return 5000;
      if (info?.role === "variant") return 3000 + (info.height || 0);
      if (info?.role === "audio") return 1500;
      if (info?.role === "subtitle") return 1000;
      return 4800;
    }
    if (video.kind === "dash") return 5500;
    if (video.source === "page") return 4500;
    return 2500;
  }

  function orderDetectedVideosForDisplay(videos) {
    return videos
      .map((video, index) => ({ video, index, rank: detectedDisplayRank(video) }))
      .sort((left, right) => {
        if (right.rank !== left.rank) return right.rank - left.rank;
        if (left.video.source === "request" && right.video.source === "request") {
          return right.index - left.index;
        }
        return left.index - right.index;
      })
      .map(entry => entry.video);
  }

  function renderDetectedVideos(videos) {
    const orderedVideos = orderDetectedVideosForDisplay(videos);
    detectedCandidates = orderedVideos;
    for (const [job, source] of jobSources) if (!orderedVideos.some(candidate => candidate.id === source)) jobSources.delete(job);
    renderAll();
    if (!detectedList) return;

    badgeDetected.textContent = orderedVideos.length;
    detectedList.innerHTML = "";

    const currentUrls = new Set(orderedVideos.map(selectionKey));
    for (const url of selectedDetectedUrls) {
      if (!currentUrls.has(url)) selectedDetectedUrls.delete(url);
    }

    if (orderedVideos.length === 0) {
      detectedEmpty.style.display = "flex";
      detectedList.style.display = "none";
      if (detectedActions) detectedActions.style.display = "none";
    } else {
      detectedEmpty.style.display = "none";
      detectedList.style.display = "block";
      if (detectedActions) detectedActions.style.display = "flex";

      orderedVideos.forEach((video) => {
        const card = document.createElement("div");
        card.className = "download-card";

        let hostname = "";
        try { hostname = new URL(video.url).hostname; } catch { hostname = video.url; }
        const isChecked = selectedDetectedUrls.has(selectionKey(video));

        card.innerHTML = `
          <label class="checkbox-container detected-checkbox-wrap">
            <input type="checkbox" class="detected-item-checkbox">
            <span class="checkbox-checkmark"></span>
          </label>
          <img class="card-thumbnail" src="../icons/icon128.png" alt="">
          <div class="card-content">
            <div class="card-title"></div>
            <div class="card-meta">
              <span class="card-status-badge detected-kind-badge">Detected</span>
              <span class="meta-details"></span>
              <div class="card-actions">
                <button class="icon-button download-detected-btn" type="button" title="Download Video">
                  <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"></path><polyline points="7 10 12 15 17 10"></polyline><line x1="12" y1="15" x2="12" y2="3"></line></svg>
                </button>
              </div>
            </div>
          </div>
        `;

        const checkbox = card.querySelector(".detected-item-checkbox");
        checkbox.dataset.url = video.url;
        checkbox.dataset.selection = selectionKey(video);
        checkbox.checked = isChecked;
        checkbox.setAttribute("aria-label", "Select " + (video.title || "detected video"));
        const title = card.querySelector(".card-title");
        title.textContent = video.title || "Detected video";
        title.title = title.textContent;
        const details = card.querySelector(".meta-details");
        details.textContent = hostname;
        details.title = video.url;
        const kinds = { audio: "Audio", video: "Video", hls: "HLS", dash: "DASH", page: "Page", browser_stream: "Browser stream" };
        const hlsInfo = video.kind === "hls" && !video.browser_local ? window.vidGrabMedia?.hlsStreamInfo?.(video.url) : null;
        let badgeLabel = kinds[video.kind] || "Detected";
        if (hlsInfo) {
          if (hlsInfo.role === "master") badgeLabel = "HLS Master";
          else if (hlsInfo.role === "variant" && hlsInfo.qualityLabel) badgeLabel = "HLS " + hlsInfo.qualityLabel;
          else if (hlsInfo.role === "audio") badgeLabel = "HLS Audio";
          else if (hlsInfo.role === "subtitle") badgeLabel = "HLS Subtitles";
        }
        card.querySelector(".card-status-badge").textContent = badgeLabel;
        card.dataset.vidgrabId = selectionKey(video);
        card.dataset.vidgrabUrl = video.url;
        card.dataset.vidgrabKind = video.kind || "video";
        if (hlsInfo?.role) card.dataset.vidgrabRole = hlsInfo.role;
        if (hlsInfo?.qualityLabel) card.dataset.vidgrabQuality = hlsInfo.qualityLabel;
        if (video.has_auth_headers) {
          const authBadge = document.createElement("span");
          authBadge.className = "card-status-badge auth-captured-badge";
          authBadge.textContent = "Bearer / Auth";
          authBadge.title = "Volatile request auth headers captured in memory for this stream";
          card.querySelector(".card-status-badge").insertAdjacentElement("afterend", authBadge);

          const inspectAuthBtn = document.createElement("button");
          inspectAuthBtn.className = "icon-button inspect-auth-btn";
          inspectAuthBtn.type = "button";
          inspectAuthBtn.title = "Inspect or edit captured auth headers";
          inspectAuthBtn.setAttribute("aria-label", "Inspect or edit captured auth headers");
          inspectAuthBtn.innerHTML = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M21 2l-2 2m-7.61 7.61a5.5 5.5 0 1 1-7.778 7.778 5.5 5.5 0 0 1 7.777-7.777zm0 0L15.5 7.5m0 0l3 3L22 7l-3-3m-3.5 3.5L19 4"></path></svg>';
          inspectAuthBtn.addEventListener("click", () => {
            void triggerProbe(video.url, false, video, null, { expandAuth: true });
          });
          card.querySelector(".card-actions").prepend(inspectAuthBtn);
        }
        if (hlsInfo) {
          let frameHost = "";
          if (video.frame_url) { try { frameHost = new URL(video.frame_url).hostname; } catch {} }
          const pathLabel = hlsInfo.shortPath || hostname;
          details.textContent = pathLabel && hostname && pathLabel !== hostname ? `${pathLabel} · ${hostname}` : (hostname || pathLabel);
          details.title = [hlsInfo.pathname, hostname, frameHost && frameHost !== hostname ? "via " + frameHost : ""].filter(Boolean).join(" · ");
        } else if (video.frame_url) {
          const frameHost = new URL(video.frame_url).hostname;
          details.textContent = (video.browser_local ? "Page probe · " : "") + (video.browser_local || !hostname ? frameHost : hostname);
          details.title = (video.observed_content_type || video.source || "Media") + " · " + (hostname || frameHost);
        }
        checkbox.addEventListener("change", () => {
          if (checkbox.checked) selectedDetectedUrls.add(selectionKey(video));
          else selectedDetectedUrls.delete(selectionKey(video));
          updateDetectedSelectionUI(orderedVideos);
        });

        const dlBtn = card.querySelector(".download-detected-btn");
        dlBtn.title = video.browser_local ? "Check page for downloadable media" : "Choose media download options";
        dlBtn.setAttribute("aria-label", video.browser_local
          ? "Check page for downloadable media"
          : `Download ${badgeLabel} ${video.title || "video"}`);
        dlBtn.addEventListener("click", () => { triggerProbe(video.url, false, video); });

        detectedList.appendChild(card);
      });
    }

    updateDetectedSelectionUI(orderedVideos);
  }

  function updateDetectedSelectionUI(videos) {
    if (!detectedSelectedCountText) return;
    detectedSelectedCountText.textContent = `${selectedDetectedUrls.size} selected`;
    const hasSelection = selectedDetectedUrls.size > 0;
    detectedDownloadBtn.disabled = !hasSelection;
    detectedRemoveBtn.disabled = !hasSelection;
    detectedSelectAll.checked = videos.length > 0 && videos.every(v => selectedDetectedUrls.has(selectionKey(v)));
  }

  function closeBatchModal() {
    if (batchModal) batchModal.classList.remove("active");
    if (batchModal?.open) batchModal.close();
    if (batchDownloadDirInput) batchDownloadDirInput.value = "";
  }

  // --- Batch Event Listeners ---
  if (detectedSelectAll) {
    detectedSelectAll.addEventListener("change", () => {
      if (activeTabId == null) return;
      const storageKey = `detected_videos_${activeTabId}`;
      chrome.storage.local.get([storageKey], (result) => {
        const videos = result[storageKey] || [];
        if (detectedSelectAll.checked) videos.forEach(v => selectedDetectedUrls.add(selectionKey(v)));
        else videos.forEach(v => selectedDetectedUrls.delete(selectionKey(v)));
        detectedList.querySelectorAll(".detected-item-checkbox").forEach(cb => { cb.checked = detectedSelectAll.checked; });
        updateDetectedSelectionUI(videos);
      });
    });
  }

  if (detectedRemoveBtn) {
    detectedRemoveBtn.addEventListener("click", async () => {
      if (activeTabId == null || selectedDetectedUrls.size === 0) return;
      try {
        await api.removeCandidates(activeTabId, [...selectedDetectedUrls]);
        selectedDetectedUrls.clear();
        loadDetectedVideos();
      } catch (error) { showClientStatus(error.message, true); }
    });
  }

  if (detectedDownloadBtn) {
    detectedDownloadBtn.addEventListener("click", () => {
      if (selectedDetectedUrls.size === 0) return;
      if (batchModal) batchModal.classList.add("active");
      if (batchModal && !batchModal.open) batchModal.showModal();
    });
  }

  if (batchModalCloseBtn) batchModalCloseBtn.addEventListener("click", closeBatchModal);
  if (batchModalCancelBtn) batchModalCancelBtn.addEventListener("click", closeBatchModal);
  if (batchModal) batchModal.addEventListener("cancel", event => { event.preventDefault(); closeBatchModal(); });

  if (batchModalStartBtn) batchModalStartBtn.addEventListener("click", async () => {
    if (actionBusy) return;
    actionBusy = true; batchModalStartBtn.disabled = true;
    let added = 0;
    try {
      const data = await new Promise(resolve => chrome.storage.local.get(["detected_videos_" + activeTabId], resolve));
      const videos = data["detected_videos_" + activeTabId] || [];
      for (const video of videos) {
        if (!selectedDetectedUrls.has(selectionKey(video))) continue;
        const audioOnly = batchOptionAudioOnly.checked;
        const targetTabOpt = fullTabMode && Number.isInteger(activeTabId) ? { target_tab_id: activeTabId } : {};
        await api.startDownload(video.url, audioOnly ? "bestaudio/best" : batchQualitySelect.value || null,
          video.title || null, null, { audio_only: audioOnly, audio_format: "mp3" }, { candidate_id: video.id || null, ...targetTabOpt });
        added++;
      }
      closeBatchModal();
      await api.sync();
      switchTab("queue");
      showClientStatus(added + " downloads queued.");
    } catch (error) {
      closeBatchModal();
      showClientStatus(added + " queued. " + (api.session.pending ? "The last request may have succeeded. Check it before continuing." : error.message), true);
      if (api.session.pending) checkRequestBtn.focus();
    } finally { actionBusy = false; batchModalStartBtn.disabled = false; renderAll(); }
  });

  // --- Browsing-Agent Full-Tab Mode & Privileged Extension Automation API ---
  const urlParams = new URLSearchParams(window.location.search || "");
  const explicitTabParam = urlParams.has("tabId") ? Number(urlParams.get("tabId")) : null;
  const explicitPageUrlParam = (urlParams.get("pageUrl") || "").trim() || null;
  const explicitAgentParam = urlParams.get("agent") === "1" || urlParams.has("tabId") || Boolean(explicitPageUrlParam);

  function isInspectableWebTab(tab) {
    return Boolean(tab && Number.isInteger(tab.id) && tab.id !== ownTabId && typeof tab.url === "string" && /^https?:\/\//iu.test(tab.url));
  }

  async function listInspectableTabs() {
    if (typeof chrome === "undefined" || !chrome.tabs?.query) return [];
    const allTabs = await new Promise(resolve => chrome.tabs.query({ currentWindow: true }, tabs => resolve(tabs || [])));
    const webTabs = allTabs.filter(isInspectableWebTab);
    const keys = webTabs.map(tab => `detected_videos_${tab.id}`);
    const stored = keys.length && chrome.storage?.local?.get
      ? await new Promise(resolve => chrome.storage.local.get(keys, value => resolve(value || {})))
      : {};
    return webTabs
      .map(tab => {
        const items = orderDetectedVideosForDisplay(stored[`detected_videos_${tab.id}`] || []);
        return {
          tab_id: tab.id,
          url: tab.url,
          title: tab.title || tab.url,
          active: tab.active === true,
          last_accessed: tab.lastAccessed || 0,
          detected_count: items.length,
          has_hls_master: items.some(v => v.kind === "hls" && window.vidGrabMedia?.hlsStreamInfo?.(v.url)?.role === "master"),
        };
      })
      .sort((a, b) => {
        if (b.detected_count !== a.detected_count) return b.detected_count - a.detected_count;
        return (b.last_accessed || 0) - (a.last_accessed || 0);
      });
  }

  async function refreshAgentTabSelector(preferredTabId = null) {
    if (!fullTabMode || !agentTabBar || !targetTabSelect) return [];
    const tabs = await listInspectableTabs();
    agentTabBar.hidden = false;
    targetTabSelect.innerHTML = "";
    if (!tabs.length) {
      targetTabSelect.appendChild(new Option("No open web tabs", ""));
      return tabs;
    }
    for (const tab of tabs) {
      const prefix = tab.detected_count ? `[${tab.detected_count}] ` : "";
      const label = `${prefix}${tab.title}`.slice(0, 96);
      targetTabSelect.appendChild(new Option(label, String(tab.tab_id)));
    }
    const chosen = (Number.isInteger(preferredTabId) && tabs.find(t => t.tab_id === preferredTabId))
      || (explicitPageUrlParam && tabs.find(t => t.url === explicitPageUrlParam || t.url.startsWith(explicitPageUrlParam)))
      || (Number.isInteger(activeTabId) && tabs.find(t => t.tab_id === activeTabId))
      || tabs[0];
    if (chosen) {
      activeTabId = chosen.tab_id;
      targetTabSelect.value = String(chosen.tab_id);
      loadDetectedVideos();
    }
    return tabs;
  }

  if (targetTabSelect) {
    targetTabSelect.addEventListener("change", () => {
      const nextId = Number(targetTabSelect.value);
      if (Number.isInteger(nextId) && nextId >= 0) {
        activeTabId = nextId;
        selectedDetectedUrls.clear();
        loadDetectedVideos();
      }
    });
  }
  if (refreshTabsBtn) {
    refreshTabsBtn.addEventListener("click", () => { void refreshAgentTabSelector(activeTabId); });
  }

  function parseFormatHeight(format) {
    if (!format) return 0;
    if (Number.isFinite(format.height) && format.height > 0) return format.height;
    const res = String(format.resolution || "");
    const dim = /(\d{3,4})\s*[xX]\s*(\d{3,4})/u.exec(res);
    if (dim) return Number(dim[2]);
    const p = /(\d{3,4})p/iu.exec(res);
    if (p) return Number(p[1]);
    return 0;
  }

  function resolveQualityFormat(formats, requestedQuality) {
    const q = String(requestedQuality || "best").trim().toLowerCase();
    if (!q || q === "best" || q === "default" || q === "highest") {
      return { formatId: null, audioOnly: false };
    }
    if (q === "audio" || q === "audio_only" || q === "mp3") {
      return { formatId: null, audioOnly: true };
    }
    const list = Array.isArray(formats) ? formats : [];
    const exact = list.find(f => String(f.format_id || "").toLowerCase() === q);
    if (exact) {
      let fid = exact.format_id;
      const isNative = exact.container === "hls" || exact.container === "dash"
        || fid.startsWith("hls-") || fid.startsWith("dash-");
      if (!isNative && exact.vcodec && exact.vcodec !== "none" && (!exact.acodec || exact.acodec === "none")) {
        fid += "+bestaudio/best";
      }
      return { formatId: fid, audioOnly: false, matched: exact };
    }
    const capMatch = /^(\d{3,4})p?$/iu.exec(q);
    if (capMatch && list.length) {
      const cap = Number(capMatch[1]);
      const withVideo = list
        .filter(f => parseFormatHeight(f) > 0 && f.vcodec !== "none")
        .sort((a, b) => (parseFormatHeight(b) - parseFormatHeight(a)) || ((b.tbr || 0) - (a.tbr || 0)));
      const pick = withVideo.find(f => parseFormatHeight(f) <= cap) || withVideo.at(-1) || null;
      if (pick) {
        let fid = pick.format_id;
        const isNative = pick.container === "hls" || pick.container === "dash"
          || fid.startsWith("hls-") || fid.startsWith("dash-");
        if (!isNative && pick.vcodec && pick.vcodec !== "none" && (!pick.acodec || pick.acodec === "none")) {
          fid += "+bestaudio/best";
        }
        return { formatId: fid, audioOnly: false, matched: pick };
      }
      return { formatId: `bestvideo[height<=?${cap}]+bestaudio/best`, audioOnly: false };
    }
    return { formatId: requestedQuality, audioOnly: false };
  }

  function summarizeCandidate(video) {
    const hlsInfo = video.kind === "hls" && !video.browser_local ? window.vidGrabMedia?.hlsStreamInfo?.(video.url) : null;
    return {
      id: video.id || null,
      url: video.url,
      page_url: video.page_url || null,
      title: video.title || "",
      kind: video.kind || "video",
      role: hlsInfo?.role || null,
      quality: hlsInfo?.qualityLabel || null,
      short_path: hlsInfo?.shortPath || null,
      source: video.source || null,
      browser_local: video.browser_local === true,
      has_auth_headers: video.has_auth_headers === true,
      tab_id: video.browser_context?.tab_id ?? activeTabId,
    };
  }

  // Privileged automation helper exposed ONLY inside the extension's own popup page.
  window.vidGrabAgent = {
    version: 1,
    async listTabs() {
      const tabs = await listInspectableTabs();
      return { active_tab_id: activeTabId, full_tab_mode: fullTabMode, tabs };
    },
    async selectTab(tabId) {
      if (!Number.isInteger(tabId) || tabId < 0) throw new Error("A valid tabId integer is required");
      activeTabId = tabId;
      if (targetTabSelect) targetTabSelect.value = String(tabId);
      const items = await this.listDetected(tabId);
      return { active_tab_id: activeTabId, detected: items };
    },
    async listDetected(tabId = null) {
      const target = Number.isInteger(tabId) && tabId >= 0 ? tabId : activeTabId;
      if (!Number.isInteger(target)) return [];
      const key = `detected_videos_${target}`;
      const result = await new Promise(resolve => chrome.storage.local.get([key], value => resolve(value || {})));
      const ordered = orderDetectedVideosForDisplay(result[key] || []);
      if (target === activeTabId) renderDetectedVideos(ordered);
      return ordered.map(summarizeCandidate);
    },
    async status() {
      const state = await api.sync(true);
      const permissions = await api.getPermissions();
      return {
        connected: true,
        active_tab_id: activeTabId,
        full_tab_mode: fullTabMode,
        settings: state.snapshot.settings.values,
        settings_revision: state.snapshot.settings.revision,
        counts: state.snapshot.counts,
        component_versions: state.capabilities.component_versions,
        permissions: {
          request_observation_enabled: permissions.request_observation_enabled,
          request_observation_granted: permissions.request_observation_granted,
          request_observation_restart_required: permissions.request_observation_restart_required,
          cookie_forwarding_enabled: permissions.cookie_forwarding_enabled,
          native_granted: permissions.native_granted,
        },
        jobs: state.snapshot.jobs,
      };
    },
    async probe(candidateOrUrl, { tabId = null, fresh = false } = {}) {
      const target = Number.isInteger(tabId) && tabId >= 0 ? tabId : activeTabId;
      let candidate = null;
      let url = null;
      if (typeof candidateOrUrl === "string" && isValidUrl(candidateOrUrl)) {
        url = candidateOrUrl;
      } else {
        const key = `detected_videos_${target}`;
        const result = await new Promise(resolve => chrome.storage.local.get([key], value => resolve(value || {})));
        const ordered = orderDetectedVideosForDisplay(result[key] || []);
        candidate = typeof candidateOrUrl === "string"
          ? ordered.find(item => item.id === candidateOrUrl || item.url === candidateOrUrl) || null
          : ordered[0] || null;
        if (!candidate) throw new Error("No detected media candidate found for the target tab");
        url = candidate.url;
      }
      const targetTabOpt = (fullTabMode || Number.isInteger(tabId)) && Number.isInteger(target) ? { target_tab_id: target } : {};
      return api.probeUrl(url, { fresh, candidate_id: candidate?.id || null, ...targetTabOpt });
    },
    async download({
      candidateId = null,
      url = null,
      tabId = null,
      title = null,
      quality = "best",
      formatId = null,
      audioOnly = false,
      audioFormat = "mp3",
      downloadSubtitles = false,
      subtitleLangs = null,
      subtitleFormat = "srt",
      embedSubtitles = false,
      embedThumbnail = false,
      isPlaylist = false,
      playlistItems = null,
      fresh = false,
    } = {}) {
      const target = Number.isInteger(tabId) && tabId >= 0 ? tabId : activeTabId;
      let candidate = null;
      let mediaUrl = url;
      if (!mediaUrl || candidateId) {
        const key = `detected_videos_${target}`;
        const result = await new Promise(resolve => chrome.storage.local.get([key], value => resolve(value || {})));
        const ordered = orderDetectedVideosForDisplay(result[key] || []);
        candidate = candidateId
          ? ordered.find(item => item.id === candidateId) || null
          : ordered[0] || null;
        if (candidate) mediaUrl = candidate.url;
      }
      if (!mediaUrl || !isValidUrl(mediaUrl)) {
        throw new Error("Provide a valid media URL or ensure media is detected on the target tab");
      }
      const targetTabOpt = (fullTabMode || Number.isInteger(tabId)) && Number.isInteger(target) ? { target_tab_id: target } : {};
      const probe = await api.probeUrl(mediaUrl, { fresh, candidate_id: candidate?.id || null, ...targetTabOpt });
      const resolved = formatId
        ? { formatId, audioOnly: Boolean(audioOnly), matched: probe.formats?.find(f => f.format_id === formatId) || null }
        : resolveQualityFormat(probe.formats, audioOnly ? "audio" : quality);
      const finalAudioOnly = Boolean(audioOnly || resolved.audioOnly);
      const finalFormatId = finalAudioOnly ? null : resolved.formatId;
      const probeId = !finalAudioOnly && resolved.matched ? probe.probe_id : null;
      const finalTitle = (typeof title === "string" && title.trim()) ? title.trim() : (probe.title || candidate?.title || null);
      const options = {
        audio_only: finalAudioOnly,
        audio_format: audioFormat || "mp3",
        download_subtitles: Boolean(downloadSubtitles),
        subtitle_langs: Array.isArray(subtitleLangs) && subtitleLangs.length ? subtitleLangs : null,
        subtitle_format: subtitleFormat || "srt",
        embed_subtitles: Boolean(embedSubtitles),
        embed_thumbnail: Boolean(embedThumbnail),
        ...(isPlaylist ? { is_playlist: true } : {}),
        ...(playlistItems ? { playlist_items: String(playlistItems) } : {}),
      };
      const enqueued = await api.startDownload(
        mediaUrl,
        finalFormatId,
        finalTitle,
        probe.thumbnail || null,
        options,
        { candidate_id: candidate?.id || null, probe_id: probeId, ...targetTabOpt }
      );
      await api.sync(true);
      return {
        enqueued,
        url: mediaUrl,
        title: finalTitle,
        selected_format_id: finalFormatId,
        matched_resolution: resolved.matched?.resolution || probe.formats?.[0]?.resolution || null,
        available_formats: (probe.formats || []).slice(0, 10).map(f => ({
          format_id: f.format_id, resolution: f.resolution, ext: f.ext,
        })),
      };
    },
    async listDownloads() {
      const state = await api.sync(true);
      return { counts: state.snapshot.counts, jobs: state.snapshot.jobs };
    },
    async updateSettings(patch) {
      const state = await api.sync(true);
      const result = await api.updateConfig(patch, state.snapshot.settings.revision);
      await api.sync(true);
      return result;
    },
    async controlDownload(jobId, action) {
      const state = await api.sync(true);
      const job = state.snapshot.jobs.find(j => j.id === jobId);
      if (!job) throw new Error("Download job not found: " + jobId);
      if (action === "pause") return api.pauseDownload(job);
      if (action === "resume") return api.resumeDownload(job);
      if (action === "cancel") return api.cancelDownload(job);
      if (action === "retry") return api.retryDownload(job);
      throw new Error("Unsupported action: " + action);
    },
  };

  // --- Startup ---
  connect();

  function finishTabStartup(targetTab) {
    if (!targetTab) return;
    activeTabId = targetTab.id;
    loadDetectedVideos();
    chrome.storage.local.get(["pendingVideoCandidate", "pendingVideoUrl", "detected_videos_" + activeTabId], result => {
      const pending = result.pendingVideoCandidate;
      if (pending) {
        if (pending.browser_context?.tab_id !== activeTabId) return;
        chrome.storage.local.remove(["pendingVideoCandidate", "pendingVideoUrl"]);
        const selected = (result["detected_videos_" + activeTabId] || []).find(item => item.id === pending.id);
        if (!selected || (targetTab.url && selected.page_url !== targetTab.url)) {
          showClientStatus("The source page changed. Select media from the current tab.", true); return;
        }
        videoUrlInput.value = selected.url;
        void triggerProbe(selected.url, false, selected);
      } else if (isValidUrl(result.pendingVideoUrl)) {
        chrome.storage.local.remove("pendingVideoUrl");
        videoUrlInput.value = result.pendingVideoUrl;
        void triggerProbe(result.pendingVideoUrl);
      }
    });
  }

  if (typeof chrome !== "undefined" && chrome.tabs) {
    const startWithTabDetection = async () => {
      let currentTab = null;
      if (typeof chrome.tabs.getCurrent === "function") {
        currentTab = await new Promise(resolve => chrome.tabs.getCurrent(tab => resolve(chrome.runtime.lastError ? null : tab || null)));
      }
      if (currentTab && Number.isInteger(currentTab.id)) {
        ownTabId = currentTab.id;
        fullTabMode = true;
      } else if (explicitAgentParam) {
        fullTabMode = true;
      }

      if (fullTabMode) {
        document.documentElement.classList.add("full-tab-mode");
        const preferredId = Number.isInteger(explicitTabParam) && explicitTabParam >= 0 ? explicitTabParam : null;
        await refreshAgentTabSelector(preferredId);
        if (explicitAgentParam) switchTab("detected");
        return;
      }

      chrome.tabs.query({ active: true, currentWindow: true }, (tabs) => {
        if (tabs && tabs[0]) finishTabStartup(tabs[0]);
      });
    };
    void startWithTabDetection();

    chrome.storage.onChanged.addListener((changes, areaName) => {
      if (areaName === "local" && activeTabId !== null && changes[`detected_videos_${activeTabId}`]) {
        renderDetectedVideos(changes[`detected_videos_${activeTabId}`].newValue || []);
      }
      if (areaName === "local" && fullTabMode && Object.keys(changes).some(k => k.startsWith("detected_videos_"))) {
        void refreshAgentTabSelector(activeTabId);
      }
      if (areaName === "local" && changes.requestObservationEnabled) void refreshPermissions();
      if (areaName === "local" && (changes[CUSTOM_NAMING_ENABLED_KEY] || changes[LAST_CUSTOM_TITLE_KEY])) {
        if (changes[CUSTOM_NAMING_ENABLED_KEY]) {
          customNamingEnabled = changes[CUSTOM_NAMING_ENABLED_KEY].newValue === true;
          if (optionCustomNaming) optionCustomNaming.checked = customNamingEnabled;
        }
        if (changes[LAST_CUSTOM_TITLE_KEY]) {
          lastCustomTitle = typeof changes[LAST_CUSTOM_TITLE_KEY].newValue === "string"
            ? changes[LAST_CUSTOM_TITLE_KEY].newValue.trim()
            : "";
        }
        updateCustomNamingUI();
      }
    });
  }

  chrome.permissions?.onAdded?.addListener?.(() => void refreshPermissions());
  chrome.permissions?.onRemoved?.addListener?.(() => void refreshPermissions());
});
