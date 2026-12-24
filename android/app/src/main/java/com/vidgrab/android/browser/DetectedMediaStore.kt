package com.vidgrab.android.browser

import android.webkit.CookieManager
import com.vidgrab.android.engine.AuthInput
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import java.net.URI
import java.util.concurrent.ConcurrentHashMap

data class DetectedMediaItem(
    val mediaUrl: String,
    val pageUrl: String,
    val title: String,
    val kind: String, // "hls", "dash", "video", "audio", "page"
    val mime: String,
    val source: String, // "request", "element", "page", "metadata", "link"
    val hasAuthHeaders: Boolean,
    val detectedAtMs: Long
)

private data class VolatileAuthRecord(
    val headers: Map<String, String>,
    val capturedAtMs: Long
)

/**
 * Volatile, in-memory detected media & scoped auth header store per Chromium browser tab.
 * Matches VidGrab's desktop security invariant: Bearer tokens & headers stay strictly in RAM
 * with a bounded 5-minute TTL and never touch SQLite or disk logs.
 */
class DetectedMediaStore {
    companion object {
        private const val AUTH_TTL_MS = 5 * 60 * 1000L
        private const val MAX_ITEMS_PER_TAB = 64
        private const val MAX_AUTH_ENTRIES = 256
    }

    private val lock = Any()
    private val perTabItems = ConcurrentHashMap<String, LinkedHashMap<String, DetectedMediaItem>>()
    private val volatileHeadersByUrl = ConcurrentHashMap<String, VolatileAuthRecord>()
    private val volatileHeadersByHost = ConcurrentHashMap<String, VolatileAuthRecord>()

    private val _activeTabId = MutableStateFlow("")
    private val _activeItems = MutableStateFlow<List<DetectedMediaItem>>(emptyList())
    val activeItems: StateFlow<List<DetectedMediaItem>> = _activeItems.asStateFlow()

    fun setActiveTab(tabId: String) {
        _activeTabId.value = tabId
        publishActive()
    }

    fun clearTab(tabId: String) {
        synchronized(lock) {
            perTabItems.remove(tabId)
        }
        if (_activeTabId.value == tabId) {
            publishActive()
        }
    }

    fun updateTabTitle(tabId: String, pageUrl: String, newTitle: String) {
        val cleaned = newTitle.trim()
        if (cleaned.isBlank() || cleaned in setOf("New tab", "New Tab", "YouTube", "Media", "Stream")) return
        var changed = false
        synchronized(lock) {
            val map = perTabItems[tabId] ?: return
            for ((key, item) in map.entries.toList()) {
                if (item.pageUrl == pageUrl || item.mediaUrl == pageUrl) {
                    if (item.title != cleaned) {
                        map[key] = item.copy(title = cleaned)
                        changed = true
                    }
                }
            }
        }
        if (changed && _activeTabId.value == tabId) {
            publishActive()
        }
    }

    fun recordHeaders(url: String, headers: Map<String, String>) {
        if (headers.isEmpty()) return
        val filtered = headers.filterKeys { k ->
            val low = k.lowercase()
            low == "authorization" || low == "origin" || low == "referer" ||
                (low.startsWith("x-") && (low.contains("auth") || low.contains("token") || low.contains("key") || low.contains("session")))
        }
        if (filtered.isEmpty()) return
        val now = System.currentTimeMillis()
        synchronized(lock) {
            pruneExpiredAuth(now)
            val prev = volatileHeadersByUrl[url]?.headers.orEmpty()
            val merged = prev + filtered
            volatileHeadersByUrl[url] = VolatileAuthRecord(merged, now)
            hostOf(url)?.let { host ->
                val prevHost = volatileHeadersByHost[host]?.headers.orEmpty()
                volatileHeadersByHost[host] = VolatileAuthRecord(prevHost + filtered, now)
            }
        }
    }

    fun recordMedia(
        tabId: String,
        mediaUrl: String,
        pageUrl: String,
        title: String,
        kind: String,
        mime: String,
        source: String,
        capturedHeaders: Map<String, String> = emptyMap()
    ) {
        if (mediaUrl.isBlank() || mediaUrl.startsWith("blob:") || mediaUrl.startsWith("data:")) return
        if (capturedHeaders.isNotEmpty()) {
            recordHeaders(mediaUrl, capturedHeaders)
        }
        val now = System.currentTimeMillis()
        val hasAuth = hasVolatileAuthFor(mediaUrl, pageUrl)
        synchronized(lock) {
            val map = perTabItems.getOrPut(tabId) { LinkedHashMap() }
            val existing = map[mediaUrl]
            if (existing != null) {
                val placeholders = setOf("Media", "Stream", "New Tab", "New tab", "YouTube", "Detected Stream", "Media page", hostOf(mediaUrl).orEmpty())
                val cleanedNext = title.trim().takeIf { it.isNotBlank() && it !in placeholders }
                val shouldUpdateTitle = cleanedNext != null && (
                    existing.title.isBlank() ||
                        existing.title in placeholders ||
                        (source == "page" && existing.title != cleanedNext)
                    )
                map[mediaUrl] = existing.copy(
                    title = if (shouldUpdateTitle) cleanedNext!! else existing.title,
                    mime = existing.mime.ifBlank { mime },
                    kind = if (existing.kind == "video" && kind in setOf("hls", "dash")) kind else existing.kind,
                    source = if (source == "request") "request" else existing.source,
                    hasAuthHeaders = existing.hasAuthHeaders || hasAuth,
                    detectedAtMs = now
                )
            } else {
                if (map.size >= MAX_ITEMS_PER_TAB) {
                    val oldestKey = map.keys.firstOrNull()
                    if (oldestKey != null) map.remove(oldestKey)
                }
                map[mediaUrl] = DetectedMediaItem(
                    mediaUrl = mediaUrl,
                    pageUrl = pageUrl,
                    title = title.ifBlank { deriveTitle(mediaUrl) },
                    kind = kind,
                    mime = mime,
                    source = source,
                    hasAuthHeaders = hasAuth,
                    detectedAtMs = now
                )
            }
        }
        if (_activeTabId.value == tabId) {
            publishActive()
        }
    }

    fun getItemsForTab(tabId: String): List<DetectedMediaItem> {
        synchronized(lock) {
            val raw = perTabItems[tabId]?.values?.toList().orEmpty()
            return rankAndDedupe(raw)
        }
    }

    fun buildAuthInput(item: DetectedMediaItem, webViewUserAgent: String?): AuthInput {
        val now = System.currentTimeMillis()
        val headers = LinkedHashMap<String, String>()
        synchronized(lock) {
            pruneExpiredAuth(now)
            hostOf(item.pageUrl)?.let { h ->
                volatileHeadersByHost[h]?.let { headers.putAll(it.headers) }
            }
            hostOf(item.mediaUrl)?.let { h ->
                volatileHeadersByHost[h]?.let { headers.putAll(it.headers) }
            }
            volatileHeadersByUrl[item.mediaUrl]?.let { headers.putAll(it.headers) }
        }

        // Collect live Chromium cookies for both the media URL and its page URL.
        val cm = runCatching { CookieManager.getInstance() }.getOrNull()
        val mediaCookies = runCatching { cm?.getCookie(item.mediaUrl) }.getOrNull().orEmpty()
        val pageCookies = runCatching { cm?.getCookie(item.pageUrl) }.getOrNull().orEmpty()
        val mergedCookies = mergeCookieHeaders(pageCookies, mediaCookies)

        var bearer: String? = null
        var referer: String? = null
        var origin: String? = null
        val extras = LinkedHashMap<String, String>()

        for ((k, v) in headers) {
            when (k.lowercase()) {
                "authorization" -> {
                    if (v.startsWith("Bearer ", ignoreCase = true)) {
                        bearer = v.removePrefix("Bearer ").removePrefix("bearer ").trim()
                    } else {
                        extras[k] = v
                    }
                }
                "referer" -> referer = v
                "origin" -> origin = v
                else -> extras[k] = v
            }
        }

        if (referer.isNullOrBlank() && item.pageUrl.startsWith("http")) {
            referer = runCatching {
                val u = URI(item.pageUrl)
                "${u.scheme}://${u.authority}/"
            }.getOrNull()
        }

        val allowedHosts = buildList {
            hostOf(item.mediaUrl)?.let { add(it) }
            hostOf(item.pageUrl)?.let { if (!contains(it)) add(it) }
        }

        return AuthInput(
            cookiesHeader = mergedCookies.ifBlank { null },
            bearerToken = bearer,
            referer = referer,
            origin = origin,
            userAgent = webViewUserAgent,
            extraHeaders = extras,
            allowedHosts = allowedHosts
        )
    }

    private fun hasVolatileAuthFor(mediaUrl: String, pageUrl: String): Boolean {
        val now = System.currentTimeMillis()
        synchronized(lock) {
            val direct = volatileHeadersByUrl[mediaUrl]?.takeIf { now - it.capturedAtMs <= AUTH_TTL_MS }
            if (direct != null && direct.headers.keys.any { it.equals("authorization", true) || it.lowercase().startsWith("x-") }) {
                return true
            }
            val host = hostOf(mediaUrl) ?: hostOf(pageUrl) ?: return false
            val hostRec = volatileHeadersByHost[host]?.takeIf { now - it.capturedAtMs <= AUTH_TTL_MS }
            return hostRec != null && hostRec.headers.keys.any { it.equals("authorization", true) || it.lowercase().startsWith("x-") }
        }
    }

    private fun pruneExpiredAuth(now: Long) {
        volatileHeadersByUrl.entries.removeIf { now - it.value.capturedAtMs > AUTH_TTL_MS }
        volatileHeadersByHost.entries.removeIf { now - it.value.capturedAtMs > AUTH_TTL_MS }
        while (volatileHeadersByUrl.size > MAX_AUTH_ENTRIES) {
            val k = volatileHeadersByUrl.keys.firstOrNull() ?: break
            volatileHeadersByUrl.remove(k)
        }
    }

    private fun publishActive() {
        val id = _activeTabId.value
        _activeItems.value = if (id.isBlank()) emptyList() else getItemsForTab(id)
    }

    private data class HlsPathInfo(
        val origin: String,
        val path: String,
        val dirPath: String,
        val role: String, // "master", "variant", "audio", "subtitle", "unknown"
        val height: Int
    )

    private fun parseHlsPathInfo(url: String): HlsPathInfo? {
        val uri = runCatching { URI(url) }.getOrNull() ?: return null
        val scheme = uri.scheme?.lowercase() ?: return null
        val host = uri.host?.lowercase() ?: return null
        val port = if (uri.port > 0) ":${uri.port}" else ""
        val origin = "$scheme://$host$port"
        val rawPath = uri.path.orEmpty().ifBlank { "/" }
        val segs = rawPath.split('/').filter { it.isNotBlank() }
        val fileName = segs.lastOrNull().orEmpty().lowercase()
        val stem = fileName.removeSuffix(".m3u8").removeSuffix(".m3u")
        val parentSeg = if (segs.size >= 2) segs[segs.size - 2].lowercase() else ""
        val dirPath = rawPath.substring(0, rawPath.lastIndexOf('/') + 1)

        var height = 0
        val pRegex = Regex("(?:^|[^0-9])(2160|1440|1080|720|540|480|360|240|144)p(?:$|[^a-z0-9])", RegexOption.IGNORE_CASE)
        val dimRegex = Regex("(?:^|[^0-9])(\\d{3,4})x(\\d{3,4})(?:$|[^0-9])", RegexOption.IGNORE_CASE)
        for (part in segs.takeLast(3).asReversed()) {
            val pm = pRegex.find(part)
            if (pm != null) {
                height = pm.groupValues[1].toIntOrNull() ?: 0
                break
            }
            val dm = dimRegex.find(part)
            if (dm != null) {
                val w = dm.groupValues[1].toIntOrNull() ?: 0
                val h = dm.groupValues[2].toIntOrNull() ?: 0
                if (w in 160..7680 && h in 90..4320) {
                    height = h
                    break
                }
            }
        }

        val isSubtitle = Regex("(?:^|[_-])(?:sub|subs|subtitle|subtitles|caption|captions|vtt|webvtt|cc)(?:$|[_-])").containsMatchIn(stem) ||
            Regex("(?:^|[_-])(?:sub|subs|subtitle|subtitles|caption|captions|vtt|webvtt)(?:$|[_-])").containsMatchIn(parentSeg)
        val isMasterName = Regex("^(?:master|manifest|main|playlist|index|hls|m3u8)(?:[_-](?:master|manifest|main))?$").matches(stem)
        val isAudio = !isSubtitle && !isMasterName && (
            Regex("(?:^|[_-])(?:audio|aac|mp4a|opus|sound)(?:$|[_-])").containsMatchIn(stem) ||
                Regex("^(?:audio|aac|mp4a|opus|audio[_-].*)$").matches(parentSeg)
            )
        val isVariantName = Regex("^(?:video|chunklist(?:[_-].*)?|prog_index|media(?:[_-].*)?|level(?:[_-].*)?|stream[_-]\\d+|index[_-]\\d+|playlist[_-]\\d+|tracks?[_-].*|rendition[_-].*|av[_-]\\d+|v\\d+)$").matches(stem)
        val isVariantParent = Regex("^(?:video|low|med|medium|high|sd|hd|fhd|uhd|v\\d+|level[_-]?\\d+|stream[_-]?\\d+|track[_-]?\\d+|bitrate[_-]?\\d+|\\d{3,4}k)$").matches(parentSeg)

        val role = when {
            isSubtitle -> "subtitle"
            isAudio -> "audio"
            height > 0 || isVariantName || isVariantParent -> "variant"
            isMasterName -> "master"
            else -> "unknown"
        }
        return HlsPathInfo(origin, rawPath, dirPath, role, height)
    }

    private fun isRedundantHlsChild(child: HlsPathInfo, parent: HlsPathInfo): Boolean {
        if (child.origin != parent.origin || child.path == parent.path) return false
        if (parent.role in setOf("variant", "audio", "subtitle")) return false
        if (child.path.startsWith(parent.dirPath) && child.dirPath.length > parent.dirPath.length) {
            if (child.role == "master") return false
            if (parent.dirPath != "/" || child.role in setOf("variant", "audio", "subtitle")) return true
        }
        if (child.dirPath == parent.dirPath && parent.role == "master" && child.role in setOf("variant", "audio", "subtitle")) {
            return true
        }
        return false
    }

    private fun rankAndDedupe(items: List<DetectedMediaItem>): List<DetectedMediaItem> {
        val pageYtIds = items
            .filter { it.source == "page" }
            .mapNotNull { youtubeVideoId(it.mediaUrl) }
            .toSet()

        val ytFiltered = if (pageYtIds.isEmpty()) {
            items
        } else {
            items.filter { item ->
                if (item.source == "page") return@filter true
                val ytid = youtubeVideoId(item.mediaUrl)
                !(item.source == "metadata" && ytid != null && ytid in pageYtIds)
            }
        }

        // Collapse child HLS rendition/audio/subtitle sub-playlists when their parent master is present.
        val hlsInfos = ytFiltered
            .filter { it.kind == "hls" }
            .mapNotNull { item -> parseHlsPathInfo(item.mediaUrl)?.let { item to it } }
        val droppedHls = HashSet<String>()
        if (hlsInfos.size > 1) {
            for ((childItem, childInfo) in hlsInfos) {
                for ((parentItem, parentInfo) in hlsInfos) {
                    if (childItem.mediaUrl == parentItem.mediaUrl) continue
                    if (isRedundantHlsChild(childInfo, parentInfo)) {
                        droppedHls.add(childItem.mediaUrl)
                        break
                    }
                }
            }
        }
        val filtered = if (droppedHls.isEmpty()) ytFiltered else ytFiltered.filter { it.mediaUrl !in droppedHls }

        fun priority(item: DetectedMediaItem): Int = when (item.kind) {
            "hls" -> {
                val info = parseHlsPathInfo(item.mediaUrl)
                when (info?.role) {
                    "master" -> 6000
                    "unknown" -> 5000
                    "variant" -> 3000 + info.height
                    "audio" -> 1500
                    "subtitle" -> 1000
                    else -> 4800
                }
            }
            "dash" -> 5500
            "page" -> 4500
            "video" -> 2500
            "audio" -> 2000
            else -> 1000
        }
        return filtered.sortedWith(
            compareByDescending<DetectedMediaItem> { priority(it) }
                .thenByDescending { it.hasAuthHeaders }
                .thenByDescending { it.detectedAtMs }
        )
    }

    private fun youtubeVideoId(url: String): String? {
        val uri = runCatching { URI(url) }.getOrNull() ?: return null
        val host = uri.host?.lowercase() ?: return null
        val path = uri.path.orEmpty()
        if (host == "youtu.be") {
            return path.trim('/').substringBefore('/').takeIf { it.isNotBlank() }
        }
        if (host.endsWith("youtube.com") || host.endsWith("youtube-nocookie.com")) {
            if (path == "/watch") {
                val q = uri.rawQuery.orEmpty()
                return q.split('&').firstOrNull { it.startsWith("v=") }?.substring(2)?.takeIf { it.isNotBlank() }
            }
            val m = Regex("^/(?:shorts|live|embed|v)/([A-Za-z0-9_-]{1,64})").find(path)
            return m?.groupValues?.getOrNull(1)
        }
        return null
    }

    private fun mergeCookieHeaders(first: String, second: String): String {
        val map = LinkedHashMap<String, String>()
        for (raw in listOf(first, second)) {
            if (raw.isBlank()) continue
            for (part in raw.split(';')) {
                val eq = part.indexOf('=')
                if (eq <= 0) continue
                val k = part.substring(0, eq).trim()
                val v = part.substring(eq + 1).trim()
                if (k.isNotEmpty()) map[k] = v
            }
        }
        return map.entries.joinToString("; ") { "${it.key}=${it.value}" }
    }

    private fun hostOf(url: String): String? = runCatching {
        URI(url).host?.lowercase()
    }.getOrNull()

    private fun deriveTitle(url: String): String {
        val seg = runCatching { URI(url).path?.trimEnd('/')?.substringAfterLast('/') }.getOrNull()
        return seg?.takeIf { it.isNotBlank() } ?: hostOf(url) ?: "Media"
    }
}
