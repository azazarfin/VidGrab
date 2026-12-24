package com.vidgrab.android.engine

import android.content.Context
import android.util.Log
import com.vidgrab.android.service.DownloadForegroundService
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import org.json.JSONArray
import org.json.JSONObject
import java.net.URI
import java.util.UUID
import java.util.concurrent.atomic.AtomicBoolean

data class DownloadJob(
    val id: String,
    val url: String,
    val revision: Long,
    val title: String,
    val status: String,
    val progress: Double,
    val speed: Double,
    val eta: Double?,
    val fileSize: Long?,
    val filePath: String?,
    val errorCode: String?,
    val errorMessage: String?,
    val priority: Long,
    val jobKind: String,
    val createdAt: String?,
    val completedAt: String?,
    val exportedPath: String?
) {
    val isActive: Boolean
        get() = status in setOf("queued", "probing", "downloading", "postprocessing", "waiting_for_children", "pausing")

    val isHistory: Boolean
        get() = status in setOf("complete", "failed", "cancelled")
}

data class EngineSettings(
    val revision: Long = 1,
    val downloadDir: String = "",
    val maxConcurrent: Int = 3,
    val defaultFormat: String = "bestvideo+bestaudio/best",
    val defaultQuality: String = "1080",
    val speedLimitBytes: Long = 0,
    val downloadThreads: Int = 4,
    val postprocessCodec: String = "none",
    val transliterateBangla: Boolean = true
)

data class ManagedToolStatus(
    val id: String,
    val name: String,
    val description: String,
    val installed: Boolean,
    val managed: Boolean,
    val source: String,
    val version: String?,
    val path: String?,
    val sizeHint: String,
    val license: String,
    val supportedOnPlatform: Boolean
)

data class ProbeFormat(
    val formatId: String,
    val label: String,
    val ext: String,
    val resolution: String?,
    val filesize: Long?,
    val hasVideo: Boolean,
    val hasAudio: Boolean
)

data class ProbeResult(
    val url: String,
    val title: String,
    val duration: Double?,
    val uploader: String?,
    val isPlaylist: Boolean,
    val entryCount: Int,
    val formats: List<ProbeFormat>
)

data class AuthInput(
    val cookiesHeader: String? = null,
    val bearerToken: String? = null,
    val referer: String? = null,
    val origin: String? = null,
    val userAgent: String? = null,
    val extraHeaders: Map<String, String> = emptyMap(),
    val allowedHosts: List<String> = emptyList()
)

data class EngineUiState(
    val ready: Boolean = false,
    val initializing: Boolean = true,
    val initError: String? = null,
    val instanceId: String = "",
    val runtimeEnv: AndroidRuntimeEnv? = null,
    val jobs: List<DownloadJob> = emptyList(),
    val settings: EngineSettings = EngineSettings(),
    val tools: List<ManagedToolStatus> = emptyList(),
    val componentVersions: Map<String, String> = emptyMap(),
    val toolBusyId: String? = null,
    val toolProgressMessage: String? = null,
    val toolProgressPercent: Int = -1
) {
    val activeJobs: List<DownloadJob>
        get() = jobs.filter { !it.isHistory }

    val historyJobs: List<DownloadJob>
        get() = jobs.filter { it.isHistory }

    val runningCount: Int
        get() = jobs.count { it.isActive }
}

class EngineRepository(private val appContext: Context) {
    companion object {
        private const val TAG = "EngineRepository"
        private const val PREFS_APP = "vidgrab_android_prefs"
        const val KEY_AUTO_EXPORT = "auto_export_public_downloads"
        const val KEY_DESKTOP_UA = "browser_desktop_ua"
        const val KEY_STICKY_CUSTOM_TITLE = "sticky_custom_title"
        const val KEY_SEARCH_ENGINE = "browser_search_engine"
        const val KEY_FLOATING_OVERLAY = "ext_floating_overlay_enabled"
        const val KEY_IN_PAGE_OVERLAY = "ext_in_page_overlay_enabled"
        const val KEY_FORCE_DARK_SITES = "browser_force_dark_sites"
    }

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val refreshQueued = AtomicBoolean(false)
    private val exportedJobs = mutableSetOf<String>()

    private val _state = MutableStateFlow(EngineUiState())
    val state: StateFlow<EngineUiState> = _state.asStateFlow()

    val prefs = appContext.getSharedPreferences(PREFS_APP, Context.MODE_PRIVATE)

    var autoExportEnabled: Boolean
        get() = prefs.getBoolean(KEY_AUTO_EXPORT, true)
        set(value) = prefs.edit().putBoolean(KEY_AUTO_EXPORT, value).apply()

    var browserDesktopMode: Boolean
        get() = prefs.getBoolean(KEY_DESKTOP_UA, false)
        set(value) = prefs.edit().putBoolean(KEY_DESKTOP_UA, value).apply()

    var stickyCustomTitle: String
        get() = prefs.getString(KEY_STICKY_CUSTOM_TITLE, "") ?: ""
        set(value) = prefs.edit().putString(KEY_STICKY_CUSTOM_TITLE, value).apply()

    var searchEngine: String
        get() = prefs.getString(KEY_SEARCH_ENGINE, "google") ?: "google"
        set(value) = prefs.edit().putString(KEY_SEARCH_ENGINE, value).apply()

    var floatingOverlayEnabled: Boolean
        get() = prefs.getBoolean(KEY_FLOATING_OVERLAY, true)
        set(value) = prefs.edit().putBoolean(KEY_FLOATING_OVERLAY, value).apply()

    var inPageOverlayEnabled: Boolean
        get() = prefs.getBoolean(KEY_IN_PAGE_OVERLAY, true)
        set(value) = prefs.edit().putBoolean(KEY_IN_PAGE_OVERLAY, value).apply()

    var forceDarkWebPages: Boolean
        get() = prefs.getBoolean(KEY_FORCE_DARK_SITES, false)
        set(value) = prefs.edit().putBoolean(KEY_FORCE_DARK_SITES, value).apply()

    fun startInitialization() {
        if (_state.value.ready) return
        scope.launch {
            _state.value = _state.value.copy(initializing = true, initError = null)
            try {
                val env = AndroidToolRuntime.prepare(appContext)
                val initCfg = AndroidToolRuntime.toInitConfigJson(env)
                val initRes = VidGrabEngineBridge.init(initCfg)
                if (!initRes.optBoolean("ok", false)) {
                    val err = initRes.optString("error", "Engine startup failed")
                    _state.value = _state.value.copy(
                        ready = false,
                        initializing = false,
                        initError = err,
                        runtimeEnv = env
                    )
                    return@launch
                }

                val instanceId = initRes.optString("instance_id", "")
                val (tools, versions) = parseToolsPayload(initRes)

                _state.value = _state.value.copy(
                    ready = true,
                    initializing = false,
                    initError = null,
                    instanceId = instanceId,
                    runtimeEnv = env,
                    tools = tools,
                    componentVersions = versions
                )

                refreshAll()
                startEventObserver()
            } catch (t: Throwable) {
                Log.e(TAG, "Failed initializing VidGrab Android engine", t)
                _state.value = _state.value.copy(
                    ready = false,
                    initializing = false,
                    initError = t.message ?: "Unexpected initialization error"
                )
            }
        }
    }

    private fun startEventObserver() {
        scope.launch {
            VidGrabEngineBridge.events.collect { topic ->
                if (refreshQueued.compareAndSet(false, true)) {
                    scope.launch {
                        delay(90)
                        refreshQueued.set(false)
                        when (topic) {
                            "settings" -> refreshSettings()
                            "status" -> refreshTools()
                            else -> refreshJobs()
                        }
                    }
                }
            }
        }
        // Lightweight reconciliation heartbeat while jobs are active.
        scope.launch {
            while (true) {
                delay(if (_state.value.runningCount > 0) 1500 else 6000)
                if (_state.value.ready) {
                    refreshJobs()
                }
            }
        }
    }

    suspend fun refreshAll() {
        refreshJobs()
        refreshSettings()
        refreshTools()
    }

    suspend fun refreshJobs() {
        if (!_state.value.ready) return
        val res = VidGrabEngineBridge.dispatchV1(
            "downloads.list",
            JSONObject().put("limit", 100).put("view", "all")
        )
        if (!res.optBoolean("ok", false)) return
        val data = res.optJSONObject("data") ?: return
        val items = data.optJSONArray("jobs") ?: data.optJSONArray("items") ?: JSONArray()
        val parsed = mutableListOf<DownloadJob>()
        for (i in 0 until items.length()) {
            val obj = items.optJSONObject(i) ?: continue
            val id = obj.optString("id")
            val status = obj.optString("status", "queued")
            val filePath = obj.optString("file_path").takeIf { it.isNotBlank() && it != "null" }

            // Auto-export newly completed files to public Downloads/VidGrab/
            if (status == "complete" && !filePath.isNullOrBlank() && autoExportEnabled && exportedJobs.add(id)) {
                scope.launch {
                    val (_, disp) = MediaExporter.exportIfNeeded(appContext, id, filePath)
                    if (disp != null) {
                        refreshJobs()
                    }
                }
            }

            parsed.add(
                DownloadJob(
                    id = id,
                    url = obj.optString("url"),
                    revision = obj.optLong("revision", 1L),
                    title = obj.optString("title").takeIf { it.isNotBlank() && it != "null" }
                        ?: deriveTitleFromUrl(obj.optString("url")),
                    status = status,
                    progress = obj.optDouble("progress", 0.0),
                    speed = obj.optDouble("speed", 0.0),
                    eta = if (obj.isNull("eta")) null else obj.optDouble("eta"),
                    fileSize = if (obj.isNull("file_size")) null else obj.optLong("file_size"),
                    filePath = filePath,
                    errorCode = obj.optString("error_code").takeIf { it.isNotBlank() && it != "null" },
                    errorMessage = obj.optString("error_message").takeIf { it.isNotBlank() && it != "null" },
                    priority = obj.optLong("priority", 0L),
                    jobKind = obj.optString("job_kind", "media"),
                    createdAt = obj.optString("created_at").takeIf { it.isNotBlank() && it != "null" },
                    completedAt = obj.optString("completed_at").takeIf { it.isNotBlank() && it != "null" },
                    exportedPath = MediaExporter.getExportedDisplayPath(appContext, id)
                )
            )
        }
        _state.value = _state.value.copy(jobs = parsed)

        // Sync Foreground Service with active job state.
        val active = parsed.filter { it.isActive }
        if (active.isNotEmpty()) {
            val primary = active.firstOrNull { it.status == "downloading" || it.status == "postprocessing" } ?: active.first()
            DownloadForegroundService.update(
                appContext,
                activeCount = active.size,
                title = primary.title,
                progress = primary.progress.toInt().coerceIn(0, 100),
                speedBytesPerSec = primary.speed,
                status = primary.status
            )
        } else {
            DownloadForegroundService.stop(appContext)
        }
    }

    suspend fun refreshSettings() {
        if (!_state.value.ready) return
        val res = VidGrabEngineBridge.dispatchV1("settings.get")
        if (!res.optBoolean("ok", false)) return
        val data = res.optJSONObject("data") ?: return
        val values = data.optJSONObject("values") ?: return
        _state.value = _state.value.copy(
            settings = EngineSettings(
                revision = data.optLong("revision", 1L),
                downloadDir = values.optString("download_dir", ""),
                maxConcurrent = values.optInt("max_concurrent", 3),
                defaultFormat = values.optString("default_format", "bestvideo+bestaudio/best"),
                defaultQuality = values.optString("default_quality", "1080"),
                speedLimitBytes = values.optLong("speed_limit", 0L),
                downloadThreads = values.optInt("download_threads", 4),
                postprocessCodec = values.optString("postprocess_codec", "none"),
                transliterateBangla = values.optBoolean("transliterate_bangla_filenames", true)
            )
        )
    }

    suspend fun patchSettings(patch: JSONObject): Result<Unit> {
        val currentRev = _state.value.settings.revision
        val res = VidGrabEngineBridge.dispatchV1(
            operation = "settings.patch",
            params = JSONObject()
                .put("expected_revision", currentRev)
                .put("patch", patch),
            idempotencyKey = "settings-${UUID.randomUUID()}"
        )
        return if (res.optBoolean("ok", false)) {
            refreshSettings()
            Result.success(Unit)
        } else {
            Result.failure(IllegalStateException(extractErrorMessage(res)))
        }
    }

    suspend fun refreshTools() {
        if (!_state.value.ready) return
        val res = VidGrabEngineBridge.refreshTools()
        if (!res.optBoolean("ok", false)) return
        val (tools, versions) = parseToolsPayload(res)
        _state.value = _state.value.copy(tools = tools, componentVersions = versions)
    }

    suspend fun updateTool(toolId: String): Result<String> {
        _state.value = _state.value.copy(
            toolBusyId = toolId,
            toolProgressMessage = "Starting $toolId update…",
            toolProgressPercent = 0
        )
        val res = VidGrabEngineBridge.installTool(toolId) { ev ->
            val downloaded = ev.optLong("downloaded_bytes", 0L)
            val total = ev.optLong("total_bytes", -1L)
            val pct = if (total > 0L) ((downloaded * 100L) / total).toInt().coerceIn(0, 100) else -1
            _state.value = _state.value.copy(
                toolBusyId = toolId,
                toolProgressMessage = ev.optString("message", "Updating $toolId…"),
                toolProgressPercent = pct
            )
        }
        val (tools, versions) = res.optJSONObject("tools")?.let { parseToolsPayload(it) }
            ?: (_state.value.tools to _state.value.componentVersions)
        _state.value = _state.value.copy(
            tools = tools,
            componentVersions = versions,
            toolBusyId = null,
            toolProgressMessage = null,
            toolProgressPercent = -1
        )
        return if (res.optBoolean("ok", false)) {
            Result.success(res.optString("version", "updated"))
        } else {
            Result.failure(IllegalStateException(res.optString("error", "Tool update failed")))
        }
    }

    suspend fun removeManagedTool(toolId: String): Result<Boolean> {
        val res = VidGrabEngineBridge.removeTool(toolId)
        val (tools, versions) = res.optJSONObject("tools")?.let { parseToolsPayload(it) }
            ?: (_state.value.tools to _state.value.componentVersions)
        _state.value = _state.value.copy(tools = tools, componentVersions = versions)
        return if (res.optBoolean("ok", false)) {
            Result.success(res.optBoolean("removed", false))
        } else {
            Result.failure(IllegalStateException(res.optString("error", "Remove failed")))
        }
    }

    /**
     * Creates a volatile, host-scoped AuthContext inside Rust engine RAM (TTL 300s, never written to SQLite).
     */
    suspend fun createAuthContext(url: String, auth: AuthInput?, jobId: String? = null): Result<String?> {
        if (auth == null) return Result.success(null)
        val headersObj = JSONObject()
        for ((k, v) in auth.extraHeaders) {
            if (k.isNotBlank() && v.isNotBlank()) headersObj.put(k.trim(), v.trim())
        }
        val bearer = auth.bearerToken?.trim().orEmpty()
        if (bearer.isNotEmpty()) {
            val formatted = if (bearer.startsWith("Bearer ", ignoreCase = true)) bearer else "Bearer $bearer"
            headersObj.put("Authorization", formatted)
        }
        val origin = auth.origin?.trim().orEmpty()
        if (origin.isNotEmpty()) {
            headersObj.put("Origin", origin)
        }

        val cookiesArr = parseCookieHeaderToJsonArray(url, auth.cookiesHeader)
        val hasAny = headersObj.length() > 0 ||
            cookiesArr.length() > 0 ||
            !auth.referer.isNullOrBlank() ||
            !auth.userAgent.isNullOrBlank()

        if (!hasAny) return Result.success(null)

        val params = JSONObject()
            .put("instance_id", _state.value.instanceId)
            .put("url", url)
            .put("ttl_seconds", 300)
        if (!jobId.isNullOrBlank()) params.put("job_id", jobId)
        if (headersObj.length() > 0) params.put("headers", headersObj)
        if (cookiesArr.length() > 0) params.put("cookies", cookiesArr)
        if (!auth.referer.isNullOrBlank()) params.put("referer", auth.referer.trim())
        if (!auth.userAgent.isNullOrBlank()) params.put("user_agent", auth.userAgent.trim())
        if (auth.allowedHosts.isNotEmpty()) {
            params.put("allowed_header_hosts", VidGrabEngineBridge.jsonArrayOfStrings(auth.allowedHosts))
        }

        val res = VidGrabEngineBridge.dispatchV1(
            operation = "auth.create",
            params = params,
            idempotencyKey = "auth-${UUID.randomUUID()}"
        )
        return if (res.optBoolean("ok", false)) {
            val ref = res.optJSONObject("data")?.optString("reference")
            Result.success(ref)
        } else {
            Result.failure(IllegalStateException(extractErrorMessage(res)))
        }
    }

    suspend fun probeMedia(url: String, auth: AuthInput? = null): Result<ProbeResult> {
        val authRefRes = createAuthContext(url, auth)
        if (authRefRes.isFailure) {
            return Result.failure(authRefRes.exceptionOrNull()!!)
        }
        val params = JSONObject()
            .put("url", url)
            .put("format_limit", 40)
            .put("entry_limit", 50)
        authRefRes.getOrNull()?.let { params.put("auth_ref", it) }

        val res = VidGrabEngineBridge.dispatchV1("probes.create", params)
        if (!res.optBoolean("ok", false)) {
            return Result.failure(IllegalStateException(extractErrorMessage(res)))
        }
        val data = res.optJSONObject("data") ?: return Result.failure(IllegalStateException("Empty probe result"))
        val formatsArr = data.optJSONArray("formats") ?: JSONArray()
        val formats = mutableListOf<ProbeFormat>()
        for (i in 0 until formatsArr.length()) {
            val f = formatsArr.optJSONObject(i) ?: continue
            val fid = f.optString("format_id", "best")
            val ext = f.optString("ext", "mp4")
            val height = f.optInt("height", 0)
            val width = f.optInt("width", 0)
            val resText = when {
                height > 0 && width > 0 -> "${width}x${height} (${height}p)"
                height > 0 -> "${height}p"
                else -> f.optString("resolution").takeIf { it.isNotBlank() && it != "null" }
            }
            val size = when {
                !f.isNull("filesize") -> f.optLong("filesize")
                !f.isNull("filesize_approx") -> f.optLong("filesize_approx")
                else -> null
            }
            val vcodec = f.optString("vcodec", "")
            val acodec = f.optString("acodec", "")
            val hasV = f.optBoolean("has_video", vcodec.isNotBlank() && vcodec != "none")
            val hasA = f.optBoolean("has_audio", acodec.isNotBlank() && acodec != "none")
            val note = f.optString("format_note").takeIf { it.isNotBlank() && it != "null" }
            val label = buildString {
                if (!resText.isNullOrBlank()) append(resText)
                else if (hasA && !hasV) append("Audio")
                else append(fid)
                if (!note.isNullOrBlank() && !contains(note)) append(" · $note")
                append(" · ${ext.uppercase()}")
                if (hasV && !hasA) append(" (video+auto-audio)")
            }
            formats.add(
                ProbeFormat(
                    formatId = fid,
                    label = label,
                    ext = ext,
                    resolution = resText,
                    filesize = size,
                    hasVideo = hasV,
                    hasAudio = hasA
                )
            )
        }
        val entriesArr = data.optJSONArray("entries")
        val isPlaylist = data.optBoolean("is_playlist", false) || (entriesArr != null && entriesArr.length() > 1)
        return Result.success(
            ProbeResult(
                url = url,
                title = data.optString("title").takeIf { it.isNotBlank() && it != "null" } ?: deriveTitleFromUrl(url),
                duration = if (data.isNull("duration")) null else data.optDouble("duration"),
                uploader = data.optString("uploader").takeIf { it.isNotBlank() && it != "null" },
                isPlaylist = isPlaylist,
                entryCount = entriesArr?.length() ?: data.optInt("entry_count", 0),
                formats = formats
            )
        )
    }

    suspend fun enqueueDownload(
        url: String,
        title: String? = null,
        formatId: String? = null,
        audioOnly: Boolean = false,
        audioFormat: String = "mp3",
        playlistItems: String? = null,
        auth: AuthInput? = null
    ): Result<String> {
        val authRefRes = createAuthContext(url, auth)
        if (authRefRes.isFailure) {
            return Result.failure(authRefRes.exceptionOrNull()!!)
        }
        val params = JSONObject()
            .put("url", url)
            .put("audio_only", audioOnly)
            .put("audio_format", audioFormat)

        if (!title.isNullOrBlank()) params.put("title", title.trim())
        if (!formatId.isNullOrBlank()) params.put("format_id", formatId.trim())
        authRefRes.getOrNull()?.let { params.put("auth_ref", it) }

        if (!playlistItems.isNullOrBlank()) {
            params.put(
                "options",
                JSONObject()
                    .put("is_playlist", true)
                    .put("playlist_items", playlistItems.trim())
            )
        }

        val res = VidGrabEngineBridge.dispatchV1(
            operation = "downloads.enqueue",
            params = params,
            idempotencyKey = "dl-${UUID.randomUUID()}"
        )
        return if (res.optBoolean("ok", false)) {
            val jobId = res.optJSONObject("data")?.optString("job_id").orEmpty()
            refreshJobs()
            Result.success(jobId)
        } else {
            Result.failure(IllegalStateException(extractErrorMessage(res)))
        }
    }

    suspend fun performJobAction(job: DownloadJob, action: String): Result<Unit> {
        val res = VidGrabEngineBridge.dispatchV1(
            operation = "downloads.action",
            params = JSONObject()
                .put("job_id", job.id)
                .put("expected_revision", job.revision)
                .put("action", action),
            idempotencyKey = "act-$action-${job.id}-${UUID.randomUUID()}"
        )
        return if (res.optBoolean("ok", false)) {
            refreshJobs()
            Result.success(Unit)
        } else {
            refreshJobs()
            Result.failure(IllegalStateException(extractErrorMessage(res)))
        }
    }

    suspend fun pauseAllActive() {
        val active = _state.value.activeJobs.filter { it.status in setOf("downloading", "queued", "probing") }
        for (job in active) {
            performJobAction(job, "pause")
        }
    }

    suspend fun clearHistory(): Result<Unit> {
        val res = VidGrabEngineBridge.dispatchV1(
            operation = "downloads.clear_history",
            idempotencyKey = "clear-${UUID.randomUUID()}"
        )
        return if (res.optBoolean("ok", false)) {
            refreshJobs()
            Result.success(Unit)
        } else {
            Result.failure(IllegalStateException(extractErrorMessage(res)))
        }
    }

    suspend fun getRedactedDiagnostics(): String {
        val diag = VidGrabEngineBridge.dispatchV1("diagnostics.get")
        val env = _state.value.runtimeEnv
        val wrapper = JSONObject()
            .put("platform", "android")
            .put("chromium_package", env?.chromiumPackage ?: "unknown")
            .put("chromium_version", env?.chromiumVersion ?: "unknown")
            .put("native_lib_dir", env?.nativeLibDir?.absolutePath ?: "")
            .put("engine_diagnostics", diag.optJSONObject("data") ?: diag)
        return wrapper.toString(2)
    }

    private fun parseToolsPayload(payload: JSONObject): Pair<List<ManagedToolStatus>, Map<String, String>> {
        val toolsList = mutableListOf<ManagedToolStatus>()
        val arr = payload.optJSONArray("managed_tools") ?: JSONArray()
        for (i in 0 until arr.length()) {
            val t = arr.optJSONObject(i) ?: continue
            toolsList.add(
                ManagedToolStatus(
                    id = t.optString("id"),
                    name = t.optString("name"),
                    description = t.optString("description"),
                    installed = t.optBoolean("installed", false),
                    managed = t.optBoolean("managed", false),
                    source = t.optString("source", "missing"),
                    version = t.optString("version").takeIf { it.isNotBlank() && it != "null" },
                    path = t.optString("path").takeIf { it.isNotBlank() && it != "null" },
                    sizeHint = t.optString("download_size_hint", ""),
                    license = t.optString("license", ""),
                    supportedOnPlatform = t.optBoolean("supported_on_platform", false)
                )
            )
        }
        val versions = mutableMapOf<String, String>()
        val versObj = payload.optJSONObject("versions")
        if (versObj != null) {
            val keys = versObj.keys()
            while (keys.hasNext()) {
                val k = keys.next()
                versions[k] = versObj.optString(k)
            }
        }
        return toolsList to versions
    }

    private fun parseCookieHeaderToJsonArray(url: String, cookieHeader: String?): JSONArray {
        val arr = JSONArray()
        if (cookieHeader.isNullOrBlank()) return arr
        val uri = runCatching { URI(url) }.getOrNull()
        val host = uri?.host ?: return arr
        val isSecure = uri.scheme.equals("https", ignoreCase = true)
        for (pair in cookieHeader.split(';')) {
            val eq = pair.indexOf('=')
            if (eq <= 0) continue
            val name = pair.substring(0, eq).trim()
            val value = pair.substring(eq + 1).trim()
            if (name.isEmpty()) continue
            arr.put(
                JSONObject()
                    .put("domain", host)
                    .put("path", "/")
                    .put("name", name)
                    .put("value", value)
                    .put("secure", isSecure)
            )
        }
        return arr
    }

    private fun extractErrorMessage(res: JSONObject): String {
        val err = res.optJSONObject("error")
        if (err != null) {
            val code = err.optString("code", "")
            val msg = err.optString("message", "Operation failed")
            return if (code.isNotBlank()) "[$code] $msg" else msg
        }
        return res.optString("error", "Operation failed")
    }

    private fun deriveTitleFromUrl(url: String): String {
        val uri = runCatching { URI(url) }.getOrNull()
        val seg = uri?.path?.trimEnd('/')?.substringAfterLast('/')?.takeIf { it.isNotBlank() }
        return seg ?: uri?.host ?: url.take(48)
    }
}
