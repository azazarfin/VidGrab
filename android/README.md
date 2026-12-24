# VidGrab for Android

Full VidGrab download system packed into a standalone Android app (`com.vidgrab.android`) with an embedded **Chromium browser base**, the **Pure-Rust `vidgrab-engine`** via JNI, and **complete bundled + updatable dependency management**.

## What Is Packed Inside the APK

| Component | Implementation | Purpose |
| --- | --- | --- |
| **Pure-Rust Core Engine** | `libvidgrab_android.so` (JNI over `engine/`) | Multi-connection HTTP Range chunking, HLS `.m3u8` + AES-128-CBC + signed query token inheritance, MPEG-DASH `.mpd`, native playlists, SQLite Schema 11, volatile scoped `AuthContext` (Bearer/headers/cookies), Bangla transliteration, Protocol v1 `ControlCore` |
| **Chrome-Parity Browser & Extension Overlay** | Multi-tab `android.webkit.WebView` + `androidx.webkit` (`UserAgentMetadata`, `addDocumentStartJavaScript`, `SafeBrowsing`, `BFCache`, `WebAuthn`) | Full-viewport Chrome Dark browser (pill omnibox, 3-dot Chrome menu, 2-column visual Tab Switcher, Incognito tabs, Bookmarks, History, Find in page, Pull-to-refresh, OAuth/`target="_blank"` popups, EME/DRM), authentic Google Chrome UA + `Sec-CH-UA` Client Hints (no `; wv` / no `X-Requested-With` package leak), plus pinned toolbar Extension badge, draggable edge-snapping floating downloader pill, and Trusted-Types-safe closed Shadow-DOM `<video>` corner `Save` button |
| **Python 3 + SSL CA Bundle** | `io.github.junkfood02.youtubedl-android:library:0.18.1` (`libpython.so`) | Android SELinux W^X-compliant Python 3 interpreter in `nativeLibraryDir` + OpenSSL + `cert.pem` |
| **yt-dlp (1,800+ Sites)** | Pre-bundled zipapp + in-app **SHA-256 verified GitHub updater** | Unlocks YouTube, Vimeo, TikTok, Reddit, etc. Updates pure-Python `yt-dlp` zipapp in-place into `filesDir/vidgrab/tools/yt-dlp` with rollback to bundled copy |
| **FFmpeg & ffprobe** | `io.github.junkfood02.youtubedl-android:ffmpeg:0.18.1` (`libffmpeg.so`, `libffprobe.so`) | MP4/MKV container remuxing, separate DASH/YouTube video+audio merging, and MP3/M4A/Opus/FLAC audio extraction |
| **QuickJS-ng v0.18.0** | NDK-compiled `libqjs.so` (`arm64-v8a` & `x86_64`) | Built-in JavaScript engine passed via `--js-runtimes quickjs:<path>` so `yt-dlp` solves YouTube EJS challenges with zero external JS runtime warnings |
| **Background & MediaStore** | `DownloadForegroundService` (`dataSync`) + `MediaExporter` | Persistent live progress/speed notification, Pause All action, wake-lock while active, automatic export to public `Downloads/VidGrab/`, Android Share Intent (`ACTION_SEND`) support |

## Building from Source

Prerequisites:
- Android SDK (`compileSdk 36`, NDK `r27+`, CMake `3.22+`)
- JDK 21 (or JDK 17+)
- Rust with `aarch64-linux-android` and `x86_64-linux-android` targets (`rustup target add aarch64-linux-android x86_64-linux-android`)

```bash
# Build universal release APK (arm64-v8a + x86_64)
./android/build-android.sh release

# Build per-ABI split APKs (smaller arm64-v8a APK for real phones + x86_64 + universal)
SPLIT_APKS=1 ./android/build-android.sh release

# Build debug APK
./android/build-android.sh debug
```

Output APKs are written to:
- `android/app/build/outputs/apk/release/`
- `android/app/build/outputs/apk/debug/`

## Architecture Notes

- `android/rust-bridge/` is a standalone Cargo workspace referencing `../../engine`, keeping the desktop workspace `Cargo.toml` and `Cargo.lock` untouched.
- `android:extractNativeLibs="true"` (`packaging.jniLibs.useLegacyPackaging = true`) is required so Android extracts `libpython.so`, `libffmpeg.so`, `libffprobe.so`, and `libqjs.so` into `applicationInfo.nativeLibraryDir` where SELinux permits execution on Android 10–16.
- `AndroidToolRuntime` creates executable symlinks in `filesDir/vidgrab/bin/{ffmpeg,ffprobe,qjs,python3}` pointing into `nativeLibraryDir`, allowing `yt-dlp --ffmpeg-location` and `vidgrab-engine` to invoke all tools cleanly under Android W^X.
- Volatile browser cookies, Bearer tokens, and custom CDN headers live strictly in RAM (5-minute TTL) and are never persisted to SQLite or diagnostic output.
