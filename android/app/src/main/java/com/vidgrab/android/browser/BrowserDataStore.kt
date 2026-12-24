package com.vidgrab.android.browser

import android.content.Context
import org.json.JSONArray
import org.json.JSONObject
import java.net.URI

data class BookmarkEntry(
    val url: String,
    val title: String,
    val createdAtMs: Long
)

data class HistoryEntry(
    val url: String,
    val title: String,
    val visitedAtMs: Long
)

data class ShortcutTile(
    val title: String,
    val url: String,
    val badge: String
)

/**
 * Lightweight local browser persistence for Bookmarks, Browsing History (non-Incognito),
 * and Chrome New Tab Page shortcuts — stored separately from VidGrab's SQLite Schema 11 engine DB.
 */
class BrowserDataStore(context: Context) {
    companion object {
        private const val PREFS_NAME = "vidgrab_browser_store"
        private const val KEY_BOOKMARKS = "bookmarks_json"
        private const val KEY_HISTORY = "history_json"
        private const val KEY_SHORTCUTS = "shortcuts_json"
        private const val MAX_HISTORY = 300
        private const val MAX_BOOKMARKS = 200

        val DEFAULT_SHORTCUTS = listOf(
            ShortcutTile("Google", "https://www.google.com", "G"),
            ShortcutTile("YouTube", "https://m.youtube.com", "YT"),
            ShortcutTile("Vimeo", "https://vimeo.com/watch", "V"),
            ShortcutTile("Twitch", "https://m.twitch.tv", "Tw"),
            ShortcutTile("Reddit", "https://www.reddit.com", "R"),
            ShortcutTile("Archive", "https://archive.org/details/movies", "IA"),
            ShortcutTile("Sample MP4", "https://interactive-examples.mdn.mozilla.net/media/cc0-videos/flower.mp4", "MP4")
        )
    }

    private val prefs = context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
    private val lock = Any()

    fun getBookmarks(): List<BookmarkEntry> = synchronized(lock) {
        val raw = prefs.getString(KEY_BOOKMARKS, null) ?: return emptyList()
        val arr = runCatching { JSONArray(raw) }.getOrNull() ?: return emptyList()
        buildList {
            for (i in 0 until arr.length()) {
                val o = arr.optJSONObject(i) ?: continue
                val url = o.optString("url")
                if (url.isNotBlank()) {
                    add(BookmarkEntry(url, o.optString("title", url), o.optLong("ts", 0L)))
                }
            }
        }
    }

    fun isBookmarked(url: String): Boolean {
        if (url.isBlank()) return false
        return getBookmarks().any { it.url == url }
    }

    fun toggleBookmark(url: String, title: String): Boolean = synchronized(lock) {
        if (!url.startsWith("http://") && !url.startsWith("https://")) return false
        val list = getBookmarks().toMutableList()
        val existingIdx = list.indexOfFirst { it.url == url }
        val added: Boolean
        if (existingIdx >= 0) {
            list.removeAt(existingIdx)
            added = false
        } else {
            val label = title.ifBlank { hostOf(url) ?: url }
            list.add(0, BookmarkEntry(url, label.take(120), System.currentTimeMillis()))
            while (list.size > MAX_BOOKMARKS) list.removeAt(list.lastIndex)
            added = true
        }
        saveBookmarks(list)
        added
    }

    fun removeBookmark(url: String) = synchronized(lock) {
        val list = getBookmarks().filterNot { it.url == url }
        saveBookmarks(list)
    }

    private fun saveBookmarks(list: List<BookmarkEntry>) {
        val arr = JSONArray()
        for (b in list) {
            arr.put(JSONObject().put("url", b.url).put("title", b.title).put("ts", b.createdAtMs))
        }
        prefs.edit().putString(KEY_BOOKMARKS, arr.toString()).apply()
    }

    fun getHistory(): List<HistoryEntry> = synchronized(lock) {
        val raw = prefs.getString(KEY_HISTORY, null) ?: return emptyList()
        val arr = runCatching { JSONArray(raw) }.getOrNull() ?: return emptyList()
        buildList {
            for (i in 0 until arr.length()) {
                val o = arr.optJSONObject(i) ?: continue
                val url = o.optString("url")
                if (url.isNotBlank()) {
                    add(HistoryEntry(url, o.optString("title", url), o.optLong("ts", 0L)))
                }
            }
        }
    }

    fun recordVisit(url: String, title: String) = synchronized(lock) {
        if (!url.startsWith("http://") && !url.startsWith("https://")) return
        val cleanTitle = title.ifBlank { hostOf(url) ?: url }.take(140)
        val list = getHistory().toMutableList()
        list.removeAll { it.url == url }
        list.add(0, HistoryEntry(url, cleanTitle, System.currentTimeMillis()))
        while (list.size > MAX_HISTORY) list.removeAt(list.lastIndex)
        saveHistory(list)
    }

    fun removeHistoryEntry(url: String) = synchronized(lock) {
        saveHistory(getHistory().filterNot { it.url == url })
    }

    fun clearHistory() = synchronized(lock) {
        prefs.edit().remove(KEY_HISTORY).apply()
    }

    private fun saveHistory(list: List<HistoryEntry>) {
        val arr = JSONArray()
        for (h in list) {
            arr.put(JSONObject().put("url", h.url).put("title", h.title).put("ts", h.visitedAtMs))
        }
        prefs.edit().putString(KEY_HISTORY, arr.toString()).apply()
    }

    fun getShortcuts(): List<ShortcutTile> = synchronized(lock) {
        val raw = prefs.getString(KEY_SHORTCUTS, null) ?: return DEFAULT_SHORTCUTS
        val arr = runCatching { JSONArray(raw) }.getOrNull() ?: return DEFAULT_SHORTCUTS
        val parsed = buildList {
            for (i in 0 until arr.length()) {
                val o = arr.optJSONObject(i) ?: continue
                val url = o.optString("url")
                val title = o.optString("title")
                val badge = o.optString("badge")
                if (url.isNotBlank() && title.isNotBlank()) {
                    add(ShortcutTile(title, url, badge.ifBlank { title.take(2).uppercase() }))
                }
            }
        }
        if (parsed.isEmpty()) DEFAULT_SHORTCUTS else parsed
    }

    fun addShortcut(title: String, url: String) = synchronized(lock) {
        val list = getShortcuts().toMutableList()
        list.removeAll { it.url == url }
        val badge = title.trim().split(' ').take(2).joinToString("") { it.take(1) }.uppercase().ifBlank { "W" }
        list.add(0, ShortcutTile(title.trim().take(24), url.trim(), badge.take(3)))
        saveShortcuts(list.take(12))
    }

    fun removeShortcut(url: String) = synchronized(lock) {
        saveShortcuts(getShortcuts().filterNot { it.url == url })
    }

    private fun saveShortcuts(list: List<ShortcutTile>) {
        val arr = JSONArray()
        for (s in list) {
            arr.put(JSONObject().put("title", s.title).put("url", s.url).put("badge", s.badge))
        }
        prefs.edit().putString(KEY_SHORTCUTS, arr.toString()).apply()
    }

    /**
     * Returns ranked Omnibox autocomplete suggestions matching the typed query from Bookmarks & History.
     */
    fun suggest(query: String, limit: Int = 6): List<Pair<String, String>> {
        val q = query.trim().lowercase()
        val seen = LinkedHashSet<String>()
        val results = mutableListOf<Pair<String, String>>()

        fun consider(title: String, url: String) {
            if (results.size >= limit || !seen.add(url)) return
            if (q.isEmpty() || title.lowercase().contains(q) || url.lowercase().contains(q)) {
                results.add(title to url)
            }
        }

        for (b in getBookmarks()) consider(b.title, b.url)
        for (h in getHistory()) consider(h.title, h.url)
        return results
    }

    private fun hostOf(url: String): String? = runCatching { URI(url).host }.getOrNull()
}
