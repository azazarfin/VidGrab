package com.vidgrab.android.engine

import android.content.Context
import android.os.Build
import android.system.Os
import android.util.Log
import androidx.webkit.WebViewCompat
import com.yausername.ffmpeg.FFmpeg
import com.yausername.youtubedl_android.YoutubeDL
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject
import java.io.File

data class AndroidRuntimeEnv(
    val dataDir: File,
    val downloadDir: File,
    val binBridgeDir: File,
    val nativeLibDir: File,
    val ytdlpBundledDir: File,
    val pythonBin: File,
    val pythonHome: File,
    val ldLibraryPath: String,
    val sslCertFile: File,
    val homeDir: File,
    val tempDir: File,
    val cacheDir: File,
    val chromiumPackage: String,
    val chromiumVersion: String,
    val initWarnings: List<String>
)

/**
 * Unpacks and wires all bundled Android dependencies for `vidgrab-engine`:
 *  - Python 3 + OpenSSL CA bundle + initial `yt-dlp` zipapp (`youtubedl-android:library`)
 *  - `ffmpeg` & `ffprobe` NDK executables + codec shared libraries (`youtubedl-android:ffmpeg`)
 *  - `QuickJS-ng v0.18.0` NDK binary (`libqjs.so` in `nativeLibraryDir`)
 *  - Symlink bridge directory `filesDir/vidgrab/bin/{ffmpeg,ffprobe,qjs}` pointing to `nativeLibraryDir/lib*.so`
 *    so `yt-dlp --ffmpeg-location` and `vidgrab-engine` locate exact executable names under Android SELinux W^X.
 *  - Live Android System Chromium WebView package/version inspection.
 */
object AndroidToolRuntime {
    private const val TAG = "AndroidToolRuntime"

    suspend fun prepare(context: Context): AndroidRuntimeEnv = withContext(Dispatchers.IO) {
        val appContext = context.applicationContext
        val warnings = mutableListOf<String>()

        val dataDir = File(appContext.filesDir, "vidgrab").apply { mkdirs() }
        val downloadDir = File(dataDir, "downloads").apply { mkdirs() }
        val binBridgeDir = File(dataDir, "bin").apply { mkdirs() }
        val homeDir = File(dataDir, "home").apply { mkdirs() }
        val tempDir = File(dataDir, "tmp").apply { mkdirs() }
        val cacheDir = File(dataDir, "cache").apply { mkdirs() }

        // 1. Initialize bundled Python 3 + yt-dlp zipapp + SSL CA certs.
        runCatching {
            YoutubeDL.getInstance().init(appContext)
        }.onFailure { err ->
            Log.e(TAG, "YoutubeDL runtime init failed", err)
            warnings.add("Python/yt-dlp unpack warning: ${err.message}")
        }

        // 2. Initialize bundled FFmpeg & ffprobe codec shared libraries.
        runCatching {
            FFmpeg.getInstance().init(appContext)
        }.onFailure { err ->
            Log.e(TAG, "FFmpeg runtime init failed", err)
            warnings.add("FFmpeg unpack warning: ${err.message}")
        }

        val nativeLibDir = File(appContext.applicationInfo.nativeLibraryDir)
        val ytdlBase = File(appContext.noBackupFilesDir, "youtubedl-android")
        val packagesDir = File(ytdlBase, "packages")
        val pythonDir = File(packagesDir, "python")
        val ffmpegDir = File(packagesDir, "ffmpeg")
        val ytdlpBundledDir = File(ytdlBase, "yt-dlp")

        val pythonBin = File(nativeLibDir, "libpython.so")
        val pythonHome = File(pythonDir, "usr")
        val sslCertFile = File(pythonDir, "usr/etc/tls/cert.pem")

        val ldPaths = listOf(
            File(pythonDir, "usr/lib").absolutePath,
            File(ffmpegDir, "usr/lib").absolutePath,
            nativeLibDir.absolutePath
        ).joinToString(":")

        // 3. Create executable symlinks in `filesDir/vidgrab/bin/` targeting `nativeLibraryDir/lib*.so`.
        // On Android 10+, symlinks pointing into `nativeLibraryDir` inherit `apk_data_file` SELinux exec context,
        // enabling `yt-dlp --ffmpeg-location <binBridgeDir>` to find `ffmpeg` & `ffprobe` by exact name.
        val symlinks = listOf(
            "ffmpeg" to "libffmpeg.so",
            "ffprobe" to "libffprobe.so",
            "qjs" to "libqjs.so",
            "python3" to "libpython.so"
        )
        for ((linkName, targetSo) in symlinks) {
            val target = File(nativeLibDir, targetSo)
            val link = File(binBridgeDir, linkName)
            if (target.exists()) {
                runCatching {
                    if (link.exists() || isSymlink(link)) {
                        link.delete()
                    }
                    Os.symlink(target.absolutePath, link.absolutePath)
                }.onFailure { err ->
                    Log.w(TAG, "Symlink failed for $linkName -> $targetSo: ${err.message}")
                }
            }
        }

        // 4. Inspect active Android Chromium WebView package & version.
        val webViewPkg = runCatching { WebViewCompat.getCurrentWebViewPackage(appContext) }.getOrNull()
        val chromiumPkg = webViewPkg?.packageName ?: "android.webkit.WebView"
        val chromiumVer = webViewPkg?.versionName ?: "Android ${Build.VERSION.RELEASE} WebView"

        AndroidRuntimeEnv(
            dataDir = dataDir,
            downloadDir = downloadDir,
            binBridgeDir = binBridgeDir,
            nativeLibDir = nativeLibDir,
            ytdlpBundledDir = ytdlpBundledDir,
            pythonBin = pythonBin,
            pythonHome = pythonHome,
            ldLibraryPath = ldPaths,
            sslCertFile = sslCertFile,
            homeDir = homeDir,
            tempDir = tempDir,
            cacheDir = cacheDir,
            chromiumPackage = chromiumPkg,
            chromiumVersion = chromiumVer,
            initWarnings = warnings
        )
    }

    private fun isSymlink(file: File): Boolean {
        return runCatching {
            val lstat = Os.lstat(file.absolutePath)
            (lstat.st_mode and 0xF000) == 0xA000
        }.getOrDefault(false)
    }

    fun toInitConfigJson(env: AndroidRuntimeEnv): JSONObject {
        // Tool discovery order:
        //  1) dataDir/tools (always checked first by ControlCore — holds SHA-256 updated yt-dlp)
        //  2) binBridgeDir (exact-named symlinks: ffmpeg, ffprobe, qjs, python3)
        //  3) ytdlpBundledDir (bundled yt-dlp zipapp fallback from youtubedl-android)
        //  4) nativeLibDir (direct lib*.so fallback)
        val extraDirs = JSONArray()
            .put(env.binBridgeDir.absolutePath)
            .put(env.ytdlpBundledDir.absolutePath)
            .put(env.nativeLibDir.absolutePath)

        return JSONObject()
            .put("data_dir", env.dataDir.absolutePath)
            .put("download_dir", env.downloadDir.absolutePath)
            .put("extra_tool_dirs", extraDirs)
            .put("python_bin", env.pythonBin.absolutePath)
            .put("python_home", env.pythonHome.absolutePath)
            .put("ld_library_path", env.ldLibraryPath)
            .put("ssl_cert_file", env.sslCertFile.absolutePath)
            .put("home_dir", env.homeDir.absolutePath)
            .put("temp_dir", env.tempDir.absolutePath)
            .put("xdg_cache_home", env.cacheDir.absolutePath)
    }

    /**
     * Runs live process self-checks for bundled Android sidecars (Python, yt-dlp, FFmpeg, ffprobe, QuickJS-ng)
     * and returns a human-readable diagnostic report.
     */
    suspend fun runSelfTests(env: AndroidRuntimeEnv): List<Pair<String, String>> = withContext(Dispatchers.IO) {
        val results = mutableListOf<Pair<String, String>>()
        results.add("Chromium WebView" to "${env.chromiumVersion} (${env.chromiumPackage})")

        val procEnv = mapOf(
            "PYTHONHOME" to env.pythonHome.absolutePath,
            "LD_LIBRARY_PATH" to env.ldLibraryPath,
            "SSL_CERT_FILE" to env.sslCertFile.absolutePath,
            "HOME" to env.homeDir.absolutePath,
            "TMPDIR" to env.tempDir.absolutePath
        )

        fun execCheck(label: String, cmd: List<String>) {
            val out = runCatching {
                val pb = ProcessBuilder(cmd).redirectErrorStream(true)
                pb.environment().putAll(procEnv)
                val p = pb.start()
                val text = p.inputStream.bufferedReader().readText().trim()
                val code = p.waitFor()
                val line = text.lineSequence().firstOrNull()?.trim().orEmpty()
                if (code == 0 || line.contains("QuickJS", ignoreCase = true)) {
                    "OK: ${line.ifBlank { "exit 0" }}"
                } else {
                    "FAIL (exit $code): ${line.take(120)}"
                }
            }.getOrElse { "ERROR: ${it.message}" }
            results.add(label to out)
        }

        val managedYtdlp = File(env.dataDir, "tools/yt-dlp")
        val activeYtdlp = if (managedYtdlp.isFile) managedYtdlp else File(env.ytdlpBundledDir, "yt-dlp")

        execCheck("Python 3", listOf(env.pythonBin.absolutePath, "--version"))
        if (activeYtdlp.isFile) {
            execCheck("yt-dlp", listOf(env.pythonBin.absolutePath, activeYtdlp.absolutePath, "--version"))
        } else {
            results.add("yt-dlp" to "MISSING")
        }
        execCheck("FFmpeg", listOf(File(env.nativeLibDir, "libffmpeg.so").absolutePath, "-version"))
        execCheck("ffprobe", listOf(File(env.nativeLibDir, "libffprobe.so").absolutePath, "-version"))
        execCheck("QuickJS-ng", listOf(File(env.nativeLibDir, "libqjs.so").absolutePath, "--version"))
        results
    }
}
