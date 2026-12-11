# VidGrab Product Context

## What VidGrab Is
VidGrab is a fast, lightweight, cross-platform desktop video & media download manager with a companion browser extension (Chrome, Brave, Edge, Chromium, Vivaldi, Firefox, Zen, LibreWolf).

## Core Audience & Use Scene
- Power users, students, researchers, and media collectors saving videos, lectures, podcasts, direct CDN streams, and authenticated HLS (`.m3u8`) / DASH (`.mpd`) streams across Linux, Windows, and macOS (including low-RAM laptops and ARM devices).
- Primary use mode is **Operate**: users open VidGrab to paste a URL or DevTools `cURL`/`fetch` command, inspect formats, attach a Bearer token or custom CDN headers when required, monitor concurrent transfers at a glance, manage pauses/schedules/priorities, and set up browser integration without confusion.

## Architecture Truth
- **Pure-Rust Core Engine (`vidgrab-engine`):** Embedded directly inside the Tauri/Rust desktop companion (`tokio` + bundled `rusqlite` + `reqwest`/`rustls` + native multi-connection HTTP range chunker + concurrent HLS `.m3u8`/AES-128 segment downloader).
- **Optional Sidecar Plugins:** `yt-dlp` and `ffmpeg` are invoked on demand for 1,800+ extractor sites (YouTube, Vimeo, TikTok, etc.) and container muxing / audio extraction — no Python backend runtime or PyInstaller bloat is required for core operation.
- **Volatile Scoped Auth:** Bearer tokens, custom headers (`Authorization`, `Origin`, `Referer`, `X-*`), and browser cookies live strictly in volatile engine/extension memory with bounded TTLs and host-scoping; secrets never touch SQLite or diagnostics.

## Key UX Commitments
1. **Zero-ambiguity Browser Integration:** Clearly separate (1) Native bridge registration across auto-detected browsers, (2) Installing/loading the extension (with 1-click folder reveal & custom unpacked ID authorization), and (3) Live verified extension handshake.
2. **First-class Bearer / Custom Header Workflow:** Paste raw `curl` or `fetch` commands right into the URL field to auto-fill URL + Bearer token + headers, or edit them inline in a clean collapsible drawer.
3. **Calm, High-Density Operate Craft:** Crisp layered dark graphite surfaces, tabular transfer metrics (speed, size, ETA, progress), authored 1.75px SVG icons, and plain human language instead of protocol jargon.
