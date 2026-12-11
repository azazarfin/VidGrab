# VidGrab Third-Party Software Notices and Component Provenance

VidGrab's own source code (desktop application, Pure-Rust download engine, supervisor, native messaging bridge, browser extension, and optional legacy Python backend) is licensed under the MIT License (see the bundled `LICENSE` file).

Release packages (`.deb`, `.rpm`, Linux AppImage, Windows per-user NSIS installer, macOS `.dmg`, and signed engine update bundles) ship the lightweight Pure-Rust `vidgrab-engine` (native multi-connection HTTP + HLS `.m3u8`/AES-128 + DASH `.mpd` + SQLite queue + volatile Bearer/custom-header auth) plus the built-in MIT-licensed **QuickJS-ng** (`qjs`, ~1.2–2.4 MB) JavaScript engine, with automatic first-use and 1-click SHA-256-verified installation of `yt-dlp` and `FFmpeg`. Notices in this directory (`LICENSE`, `THIRD_PARTY.md`, `GPLv3.ffmpeg.txt`, and `FONTS_LICENSE.txt` / `extension/fonts/LICENSE.txt`) are staged into every package and verified by SHA-256 during signed updates.

---

## 1. Pure-Rust Engine (`vidgrab-engine`) & Optional Legacy Python Backend

- **Pure-Rust Download Engine (`engine/`, `Cargo.lock`):** Built with `tokio` (MIT), `reqwest` + `rustls` (MIT/Apache-2.0/ISC), `rusqlite` with bundled SQLite (MIT + Public Domain SQLite), `flate2` (MIT/Apache-2.0), `aes`/`cbc` (MIT/Apache-2.0), `sha2` (MIT/Apache-2.0), and `uuid`/`chrono`/`url` (MIT/Apache-2.0).
- **Optional On-Demand `yt-dlp`:** Downloaded on user request with SHA-256 verification against upstream `SHA2-256SUMS` from official `yt-dlp/yt-dlp` releases (The Unlicense, <https://github.com/yt-dlp/yt-dlp>).
- **Legacy Python Backend (`uv.lock`, opt-in `--engine python`):** CPython (PSF-2.0), FastAPI (MIT), Uvicorn (BSD-3-Clause), Pydantic (MIT), aiosqlite (MIT), httpx (BSD-3-Clause), and PyInstaller (GPLv2 with freeze exception).

## 2. JavaScript Runtime (`QuickJS-ng` & Legacy `Deno`)

- **QuickJS-ng (`v0.18.0`, bundled in Pure-Rust releases):** MIT License (<https://github.com/quickjs-ng/quickjs/blob/v0.18.0/LICENSE>). Standalone single-file JavaScript engine (`qjs` / `qjs.exe`, ~1.2–2.4 MB, `static-pie` on Linux with zero glibc dependency) used by `yt-dlp` for YouTube player challenge solving.
  - Linux x86_64: `qjs-linux-x86_64`, SHA-256 `85ded23b9fabe8c1644fc40a8d2bbdd71157affcbd807359c618cc717ee24d7d`
  - Linux ARM64: `qjs-linux-aarch64`, SHA-256 `2c005c7171424a598d31c53c8dc4a0ae2e4958eb6fbb37908c885a307c78187c`
  - Windows x64: `qjs-windows-x86_64.exe`, SHA-256 `ff03398d74ea6e6bd3a8e58058f7003225abcac229d7d57775b7aaae812a49c7`
  - macOS Apple Silicon: `qjs-darwin-arm64`, SHA-256 `91fe89916d3b0a6c01c4dc8382a99c3c1fd91ecfc214aa81ca051902bcce590d`
  - macOS Intel x64: `qjs-darwin-x86_64`, SHA-256 `fa2c5dc78095daff566b32fab995ced12927875253b84216b91b834af2ef2b74`
- **Legacy Deno (`v2.9.8`, opt-in `--engine python` builds only):** MIT License (<https://github.com/denoland/deno/blob/v2.9.8/LICENSE.md>).
  - Linux (`x86_64-unknown-linux-gnu`): `deno.zip`, SHA-256 `e890975bc2549807bbcc0b584ffafda72cc7c93349dd99c80483dd784f6c4609` (matches official Deno v2.9.8 release asset digest).
  - Windows (`x86_64-pc-windows-msvc`): `deno-x86_64-pc-windows-msvc.zip`, SHA-256 `cba84b26e0df5ae7f74fc66b86a95b866872a86292ebd84fa1e959927edd93bf` (matches official Deno v2.9.8 release asset digest).
  - Deno embeds V8 (BSD-3-Clause), Rust crates (MIT/Apache-2.0), and Tokio/Hyper ecosystems per Deno's upstream `THIRD_PARTY_LICENSES` documentation at <https://github.com/denoland/deno/tree/v2.9.8>.

## 3. FFmpeg & ffprobe (GPLv3)

FFmpeg and ffprobe executables are redistributed as standalone external tools invoked via subprocesses; the complete GNU General Public License Version 3 text extracted from each pinned upstream archive is bundled alongside this notice as `GPLv3.ffmpeg.txt`.

- **Linux (`x86_64-unknown-linux-gnu`):** `BtbN/FFmpeg-Builds` `autobuild-2026-07-31-14-10`, build `n7.1.5-12-g1fdbca85aa` (`ffmpeg-n7.1.5-12-g1fdbca85aa-linux64-gpl-7.1.tar.xz`, SHA-256 `c1e6caf48923dd8e6bc5e54d51ba70c321175b8162ae9c414c392990e72f0e79`, License: GPL-3.0). Dynamically links standard system glibc (`>=2.28`) libraries (`libm`, `libdl`, `librt`, `libpthread`, `libc`, `ld-linux-x86-64`, `libmvec`, `libgcc_s`). Replaces the earlier John Van Sickle 7.0.2 static build whose static glibc 2.28 gconv crashed on Ubuntu 24.04 glibc 2.39.
- **Linux ARM64 (`aarch64-unknown-linux-gnu`):** `BtbN/FFmpeg-Builds` `autobuild-2026-07-31-14-10`, build `n7.1.5-12-g1fdbca85aa` (`ffmpeg-n7.1.5-12-g1fdbca85aa-linuxarm64-gpl-7.1.tar.xz`, SHA-256 `a9a50c5782ef5e45306d58d1a9a819015b472d8da30ab6a77f15f571c861a71b`, License: GPL-3.0).
- **Windows (`x86_64-pc-windows-msvc`):** `GyanD/codexffmpeg` release `7.0.2` (`ffmpeg-7.0.2-essentials_build.zip`, SHA-256 `d5308d30872b2739cf53169df61faba8639d39a19b20b91e611c177ef676f64c`, License: GPL-3.0).
- **Corresponding Source Offer:** Exact upstream sources and build recipes for these GPL-3.0 FFmpeg builds are available at <https://ffmpeg.org/>, <https://github.com/BtbN/FFmpeg-Builds>, and <https://github.com/GyanD/codexffmpeg> (tag `n7.1.5` / `7.0.2`). In accordance with GPLv3 Section 6, if you require the corresponding source code directly from the VidGrab distributor, submit a request via the VidGrab repository issue tracker referencing the exact release version and SHA-256 pin above.

## 4. Desktop Shell, Installer & WebView Runtime

- **Tauri 2 & Rust Crates (`Cargo.lock`):** Tauri (`2.x`), `serde`, `serde_json`, `sha2`, `getrandom`, `libc`, `windows-sys`, `gtk-rs` / `gio` are licensed under `MIT OR Apache-2.0`.
- **Linux AppImage Runtime (`linuxdeploy` / `AppImageKit`):** MIT License; dynamically packaged against the Ubuntu 24.04 (`glibc <= 2.39`) compatibility baseline verified by `packaging/check_abi.py`.
- **Windows NSIS Installer Template:** `packaging/windows.installer.nsi` derives from Tauri upstream commit `52081e0` under its MIT/Apache-2.0 license (original template SHA-256 `d00089d3b1a2c4a30d7b6e098079100cb8f25e980f84d4515aca4597b95e967d`). Release customization selects per-user `currentUser` installation and replaces forceful Restart Manager closure with `vidgrab-supervisor.exe` idle-only hooks (`windows.nsis.nsh`). NSIS itself uses the zlib/libpng license.
- **Microsoft Edge WebView2 Bootstrapper (`Windows`):** Windows NSIS releases use Tauri's `downloadBootstrapper` mode subject to the Microsoft Edge WebView2 Software License Terms; the lightweight bootstrapper runs per-user without elevation only if a compatible system WebView2 runtime is absent.

## 5. Desktop & Extension Frontend Assets

- **Fonts (`Source Sans 3`, `Space Grotesk`):** SIL Open Font License Version 1.1 (`extension/fonts/LICENSE.txt`, bundled in release notices as `FONTS_LICENSE.txt`).
- **React 19, Vite, `@tauri-apps/api`:** MIT License (`desktop/package-lock.json`).
