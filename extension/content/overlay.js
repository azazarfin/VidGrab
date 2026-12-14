/**
 * VidGrab Content Script — Floating Download Overlay
 * Shows a floating Select button in the top-right corner of visible media players.
 * Anchored with fixed viewport coordinates from the right edge so hover expansion never
 * overflows or jumps, and hit-tested via pointermove so layered players (YouTube, Twitch,
 * Vimeo) never swallow hover events.
 */

(function () {
  "use strict";

  let overlayBtn = null;
  let tooltipEl = null;
  let currentVideo = null;
  let hideTimeout = null;
  let tooltipTimeout = null;
  let successResetTimeout = null;
  let resizeObserver = null;
  let pointerRaf = null;
  let lastPointer = null;
  let lastHref = location.href;

  const PREVIEW_SELECTOR = "ytd-thumbnail, ytd-moving-thumbnail-renderer, #inline-preview-player, #video-preview";

  const DOWNLOAD_ICON = `
    <svg class="vidgrab-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5"
         stroke-linecap="round" stroke-linejoin="round" width="16" height="16">
      <path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/>
      <polyline points="7 10 12 15 17 10"/>
      <line x1="12" y1="15" x2="12" y2="3"/>
    </svg>
  `;

  const CHECK_ICON = `
    <svg class="vidgrab-icon success" viewBox="0 0 24 24" fill="none" stroke="#00D2A0" stroke-width="3"
         stroke-linecap="round" stroke-linejoin="round" width="16" height="16">
      <polyline points="20 6 9 17 4 12"/>
    </svg>
  `;

  function isEligibleMedia(el) {
    if (!el || !el.isConnected) return false;
    if (el.closest?.(PREVIEW_SELECTOR)) return false;
    const rect = el.getBoundingClientRect();
    if (rect.width <= 100 || rect.height < 24) return false;
    if (rect.bottom < 32 || rect.top > window.innerHeight - 32) return false;
    if (rect.right < 32 || rect.left > window.innerWidth - 32) return false;
    const style = getComputedStyle(el);
    if (style.display === "none" || style.visibility === "hidden" || Number(style.opacity) === 0) return false;
    return true;
  }

  function createOverlay() {
    if (overlayBtn && overlayBtn.isConnected) return;
    if (!document.body) return;

    overlayBtn = document.createElement("button");
    overlayBtn.id = "vidgrab-overlay-btn";
    overlayBtn.type = "button";
    overlayBtn.setAttribute("aria-label", "Select media in VidGrab");
    overlayBtn.tabIndex = -1;

    setButtonState("idle");

    overlayBtn.addEventListener("click", (e) => {
      e.stopPropagation();
      e.preventDefault();

      const candidate = currentVideo && window.__vidgrab_candidateFor?.(currentVideo);
      if (!candidate) {
        showTooltip("Media changed. Select it from VidGrab's Detected tab.");
        return;
      }
      overlayBtn.disabled = true;
      try {
        chrome.runtime.sendMessage(
          { type: "video_selected", media_url: candidate.media_url, frame_url: candidate.frame_url },
          (result) => {
            overlayBtn.disabled = false;
            if (chrome.runtime.lastError || !result?.success) {
              showTooltip("The source changed. Select the media again.");
              return;
            }
            setButtonState("success");
            showTooltip();
            try {
              chrome.runtime.sendMessage({ type: "open_popup" }, () => { void chrome.runtime.lastError; });
            } catch {}
            clearTimeout(successResetTimeout);
            successResetTimeout = setTimeout(() => setButtonState("idle"), 3500);
          }
        );
      } catch {
        overlayBtn.disabled = false;
        showTooltip("Open VidGrab to select this media.");
      }
    });

    overlayBtn.addEventListener("mouseenter", () => {
      clearTimeout(hideTimeout);
    });

    overlayBtn.addEventListener("mouseleave", () => {
      scheduleHide();
    });

    document.body.appendChild(overlayBtn);
  }

  function createTooltip() {
    if (tooltipEl && tooltipEl.isConnected) return;
    if (!document.body) return;
    tooltipEl = document.createElement("div");
    tooltipEl.id = "vidgrab-tooltip";
    tooltipEl.setAttribute("role", "status");
    document.body.appendChild(tooltipEl);
  }

  function showTooltip(message = "Media selected. Open VidGrab in the toolbar to choose download options.") {
    createTooltip();
    if (!tooltipEl) return;
    tooltipEl.textContent = message;
    clearTimeout(tooltipTimeout);

    positionTooltip();
    tooltipEl.classList.add("visible");

    tooltipTimeout = setTimeout(() => {
      hideTooltip();
    }, 4500);
  }

  function hideTooltip() {
    clearTimeout(tooltipTimeout);
    if (tooltipEl) {
      tooltipEl.classList.remove("visible");
    }
  }

  function positionTooltip() {
    if (!tooltipEl || !overlayBtn) return;
    const btnRect = overlayBtn.getBoundingClientRect();
    const top = Math.min(window.innerHeight - 60, btnRect.bottom + 8);
    const right = Math.max(8, Math.min(window.innerWidth - 232, window.innerWidth - btnRect.right));
    tooltipEl.style.top = `${Math.round(Math.max(8, top))}px`;
    tooltipEl.style.right = `${Math.round(right)}px`;
    tooltipEl.style.left = "auto";
  }

  function setButtonState(state) {
    if (!overlayBtn) return;

    if (state === "idle") {
      overlayBtn.classList.remove("success");
      overlayBtn.innerHTML = `
        ${DOWNLOAD_ICON}
        <span class="vidgrab-overlay-label">Select</span>
      `;
    } else if (state === "success") {
      overlayBtn.classList.add("success");
      overlayBtn.innerHTML = `
        ${CHECK_ICON}
        <span class="vidgrab-overlay-label">Selected</span>
      `;
    }
  }

  function hideNow(resetState = false) {
    clearTimeout(hideTimeout);
    if (resetState) {
      clearTimeout(successResetTimeout);
      setButtonState("idle");
    }
    if (overlayBtn) {
      overlayBtn.classList.remove("visible");
      overlayBtn.tabIndex = -1;
    }
    currentVideo = null;
    hideTooltip();
    cleanupTracking();
  }

  function positionOverlay(videoEl) {
    if (!overlayBtn || !videoEl) return;
    if (document.fullscreenElement || !isEligibleMedia(videoEl)) {
      hideNow(false);
      return;
    }

    const rect = videoEl.getBoundingClientRect();
    const top = Math.max(8, Math.min(window.innerHeight - 52, rect.top + 12));
    const right = Math.max(8, Math.min(window.innerWidth - 52, window.innerWidth - rect.right + 12));

    // Anchor from the right edge so hover expansion grows smoothly inward to the left.
    overlayBtn.style.top = `${Math.round(top)}px`;
    overlayBtn.style.right = `${Math.round(right)}px`;
    overlayBtn.style.left = "auto";

    if (tooltipEl && tooltipEl.classList.contains("visible")) {
      positionTooltip();
    }
  }

  function showOverlay(videoEl) {
    if (document.fullscreenElement || !isEligibleMedia(videoEl)) return;
    clearTimeout(hideTimeout);
    createOverlay();
    if (!overlayBtn) return;

    const changed = currentVideo !== videoEl;
    currentVideo = videoEl;
    if (changed) {
      setupTracking(videoEl);
    }
    positionOverlay(videoEl);
    overlayBtn.classList.add("visible");
    overlayBtn.tabIndex = 0;
  }

  function setupTracking(videoEl) {
    cleanupTracking();

    if (typeof ResizeObserver !== "undefined") {
      resizeObserver = new ResizeObserver(() => {
        if (currentVideo === videoEl) positionOverlay(videoEl);
      });
      resizeObserver.observe(videoEl);
    }

    window.addEventListener("resize", handleWindowUpdate);
    window.addEventListener("scroll", handleWindowUpdate, true);
  }

  function cleanupTracking() {
    if (resizeObserver) {
      resizeObserver.disconnect();
      resizeObserver = null;
    }
    window.removeEventListener("resize", handleWindowUpdate);
    window.removeEventListener("scroll", handleWindowUpdate, true);
  }

  function handleWindowUpdate() {
    if (currentVideo) {
      positionOverlay(currentVideo);
    }
  }

  function scheduleHide() {
    clearTimeout(hideTimeout);
    hideTimeout = setTimeout(() => {
      if (
        overlayBtn
        && !overlayBtn.classList.contains("success")
        && !overlayBtn.matches(":hover")
        && !overlayBtn.matches(":focus-within")
      ) {
        hideNow(false);
      }
    }, 450);
  }

  function findMediaUnderPoint(x, y) {
    const candidates = document.querySelectorAll("video, audio");
    let best = null;
    let bestArea = -1;
    for (const el of candidates) {
      if (!isEligibleMedia(el)) continue;
      const rect = el.getBoundingClientRect();
      if (x >= rect.left && x <= rect.right && y >= rect.top && y <= rect.bottom) {
        const area = rect.width * rect.height;
        if (area > bestArea) {
          bestArea = area;
          best = el;
        }
      }
    }
    return best;
  }

  function handlePointerCheck() {
    pointerRaf = null;
    if (!lastPointer || document.fullscreenElement) return;
    if (location.href !== lastHref) {
      lastHref = location.href;
      hideNow(true);
      return;
    }
    const { x, y, target } = lastPointer;
    if (overlayBtn && (target === overlayBtn || overlayBtn.contains?.(target))) {
      clearTimeout(hideTimeout);
      return;
    }
    const hit = findMediaUnderPoint(x, y);
    if (hit) {
      showOverlay(hit);
    } else if (currentVideo) {
      scheduleHide();
    }
  }

  // Direct hover on raw <video>/<audio> elements (fast path & automated hover compatibility)
  document.addEventListener("mouseenter", (e) => {
    const videoEl = e.target?.closest?.("video, audio");
    if (videoEl && isEligibleMedia(videoEl)) {
      showOverlay(videoEl);
    }
  }, true);

  document.addEventListener("mouseleave", (e) => {
    const videoEl = e.target?.closest?.("video, audio");
    if (videoEl && videoEl === currentVideo) {
      scheduleHide();
    }
  }, true);

  // Layered player hit-testing (YouTube, Twitch, Vimeo place transparent overlays over <video>)
  document.addEventListener("pointermove", (e) => {
    lastPointer = { x: e.clientX, y: e.clientY, target: e.target };
    if (pointerRaf === null) {
      pointerRaf = requestAnimationFrame(handlePointerCheck);
    }
  }, { passive: true, capture: true });

  document.addEventListener("fullscreenchange", () => {
    if (document.fullscreenElement) hideNow(false);
  });

  for (const navEvent of ["popstate", "hashchange", "yt-navigate-finish"]) {
    window.addEventListener(navEvent, () => {
      lastHref = location.href;
      hideNow(true);
    });
  }
})();
