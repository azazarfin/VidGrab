package com.vidgrab.android.browser

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Bitmap
import android.net.Uri
import android.net.http.SslError
import android.os.Build
import android.os.Message
import android.util.Log
import android.view.View
import android.webkit.CookieManager
import android.webkit.JavascriptInterface
import android.webkit.JsPromptResult
import android.webkit.JsResult
import android.webkit.PermissionRequest
import android.webkit.SslErrorHandler
import android.webkit.ValueCallback
import android.webkit.WebChromeClient
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.webkit.UserAgentMetadata
import androidx.webkit.WebSettingsCompat
import androidx.webkit.WebViewCompat
import androidx.webkit.WebViewFeature
import com.vidgrab.android.BuildConfig
import org.json.JSONObject
import java.net.URI
import java.util.UUID

data class BrowserTab(
    val id: String = UUID.randomUUID().toString(),
    val webView: WebView,
    var title: String = "New tab",
    var url: String = "",
    var favicon: Bitmap? = null,
    var progress: Int = 0,
    var isLoading: Boolean = false,
    var desktopMode: Boolean = false,
    var isIncognito: Boolean = false
)

interface BrowserCallbacks {
    fun onTabStateChanged(tab: BrowserTab)
    fun onTabCreatedAndSelected(tab: BrowserTab)
    fun onTabClosedAndSelected(nextTab: BrowserTab)
    fun onDirectDownloadRequested(url: String, userAgent: String?, contentDisposition: String?, mimeType: String?)
    fun onVideoOverlayClicked(tab: BrowserTab, mediaUrl: String, pageUrl: String, title: String)
    fun onEnterFullscreen(view: View, callback: WebChromeClient.CustomViewCallback)
    fun onExitFullscreen()
    fun onShowFileChooser(callback: ValueCallback<Array<Uri>>, params: WebChromeClient.FileChooserParams): Boolean
    fun onWebPermissionRequest(request: PermissionRequest)
    fun onJsAlert(message: String, result: JsResult): Boolean
    fun onJsConfirm(message: String, result: JsResult): Boolean
    fun onJsPrompt(message: String, defaultValue: String?, result: JsPromptResult): Boolean
    fun onSslError(handler: SslErrorHandler, error: SslError)
    fun getSearchEngine(): String
    fun isInPageOverlayEnabled(): Boolean
    fun isForceDarkWebPagesEnabled(): Boolean
}

/**
 * Multi-tab Chromium browser engine configured for authentic Google Chrome Mobile/Desktop parity:
 *  - Chrome Reduced User-Agent matched to the device's real Chromium version (no `; wv`, no `Version/4.0`).
 *  - Native `UserAgentMetadata` (`Sec-CH-UA` HTTP Client Hints & `navigator.userAgentData` reporting Google Chrome).
 *  - Suppresses `X-Requested-With` header via `WebSettingsCompat.setRequestedWithHeaderOriginAllowList(emptySet())`.
 *  - Document-start script injection for clean `window.chrome`, early `fetch`/`XHR` media + Bearer sniffing,
 *    and a subtle closed Shadow-DOM `<video>` corner Save badge.
 *  - Full multi-window (`target="_blank"` & OAuth popups), EME/DRM media playback, Safe Browsing,
 *    Back/Forward Cache, WebAuthn, file uploads, favicons, and JS/SSL dialogs.
 */
class ChromiumTabManager(
    private val context: Context,
    private val mediaStore: DetectedMediaStore,
    private val dataStore: BrowserDataStore,
    private val callbacks: BrowserCallbacks
) {
    companion object {
        private const val TAG = "ChromiumTabManager"
        private val CHROME_NAV_HEADERS = mapOf("X-Requested-With" to "")

        private val STREAM_EXT_RE = Regex(
            """\.(m3u8|mpd|mp4|webm|mov|m4v|mkv|avi|ogv|mp3|m4a|aac|ogg|flac|opus|wav)(\?|$)""",
            RegexOption.IGNORE_CASE
        )
        private val CHROME_VER_RE = Regex("""Chrome/(\d+)\.(\d+)\.(\d+)\.(\d+)""")
        private val KNOWN_SITES = listOf(
            "youtube.com", "youtu.be", "vimeo.com", "dailymotion.com", "twitch.tv",
            "twitter.com", "x.com", "reddit.com", "facebook.com", "instagram.com",
            "tiktok.com", "bilibili.com", "soundcloud.com", "bandcamp.com"
        )
    }

    private val detectorJs: String by lazy {
        runCatching {
            context.assets.open("vidgrab_android_detector.js").bufferedReader().use { it.readText() }
        }.getOrElse {
            Log.e(TAG, "Failed reading vidgrab_android_detector.js asset", it)
            ""
        }
    }

    private val tabs = mutableListOf<BrowserTab>()
    private var activeIndex = -1

    private val chromeFullVersion: String by lazy { detectChromeFullVersion() }
    private val chromeMajorVersion: String by lazy { chromeFullVersion.substringBefore('.').ifBlank { "131" } }
    private val mobileChromeUa: String by lazy {
        "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/$chromeMajorVersion.0.0.0 Mobile Safari/537.36"
    }
    private val desktopChromeUa: String by lazy {
        "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/$chromeMajorVersion.0.0.0 Safari/537.36"
    }

    init {
        if (BuildConfig.DEBUG) {
            runCatching { WebView.setWebContentsDebuggingEnabled(true) }
        }
    }

    private fun detectChromeFullVersion(): String {
        val pkgVer = runCatching { WebViewCompat.getCurrentWebViewPackage(context)?.versionName }.getOrNull()
        if (!pkgVer.isNullOrBlank() && Regex("""^\d+\.\d+\.\d+\.\d+$""").matches(pkgVer.trim())) {
            return pkgVer.trim()
        }
        val rawUa = runCatching { WebSettings.getDefaultUserAgent(context) }.getOrNull().orEmpty()
        val m = CHROME_VER_RE.find(rawUa)
        if (m != null) {
            return "${m.groupValues[1]}.${m.groupValues[2]}.${m.groupValues[3]}.${m.groupValues[4]}"
        }
        return "131.0.6778.200"
    }

    fun getEffectiveUserAgent(desktopMode: Boolean): String = if (desktopMode) desktopChromeUa else mobileChromeUa

    fun getTabs(): List<BrowserTab> = tabs.toList()

    fun activeTab(): BrowserTab? = tabs.getOrNull(activeIndex)

    @SuppressLint("SetJavaScriptEnabled")
    fun createTab(
        initialUrl: String? = null,
        desktopMode: Boolean = false,
        incognito: Boolean = false,
        selectImmediately: Boolean = true
    ): BrowserTab {
        val tabId = UUID.randomUUID().toString()
        val wv = WebView(context)

        val tab = BrowserTab(
            id = tabId,
            webView = wv,
            title = if (incognito) "Incognito tab" else "New tab",
            url = initialUrl.orEmpty(),
            desktopMode = desktopMode,
            isIncognito = incognito
        )

        configureWebView(tab)
        tabs.add(tab)
        if (selectImmediately) {
            selectTab(tabs.lastIndex)
        }

        if (!initialUrl.isNullOrBlank()) {
            wv.loadUrl(initialUrl, CHROME_NAV_HEADERS)
        }
        return tab
    }

    fun selectTab(index: Int): BrowserTab? {
        if (index !in tabs.indices) return null
        activeIndex = index
        val tab = tabs[index]
        mediaStore.setActiveTab(tab.id)
        callbacks.onTabStateChanged(tab)
        return tab
    }

    fun closeTab(index: Int): BrowserTab? {
        if (index !in tabs.indices) return activeTab()
        val removed = tabs.removeAt(index)
        mediaStore.clearTab(removed.id)
        runCatching {
            removed.webView.stopLoading()
            removed.webView.destroy()
        }

        if (tabs.isEmpty()) {
            return createTab(initialUrl = null, desktopMode = removed.desktopMode, incognito = false)
        }
        val nextIndex = index.coerceAtMost(tabs.lastIndex)
        return selectTab(nextIndex)
    }

    fun closeAllTabs(defaultDesktopMode: Boolean): BrowserTab {
        for (tab in tabs) {
            mediaStore.clearTab(tab.id)
            runCatching {
                tab.webView.stopLoading()
                tab.webView.destroy()
            }
        }
        tabs.clear()
        activeIndex = -1
        return createTab(initialUrl = null, desktopMode = defaultDesktopMode, incognito = false)
    }

    fun toggleDesktopMode(tab: BrowserTab): Boolean {
        tab.desktopMode = !tab.desktopMode
        applyChromeIdentity(tab.webView.settings, tab.desktopMode)
        tab.webView.settings.useWideViewPort = true
        tab.webView.settings.loadWithOverviewMode = true
        if (tab.url.startsWith("http")) {
            tab.webView.loadUrl(tab.url, CHROME_NAV_HEADERS)
        }
        callbacks.onTabStateChanged(tab)
        return tab.desktopMode
    }

    fun refreshBrowserSettingsAcrossTabs() {
        val forceDark = callbacks.isForceDarkWebPagesEnabled()
        for (tab in tabs) {
            if (WebViewFeature.isFeatureSupported(WebViewFeature.ALGORITHMIC_DARKENING)) {
                runCatching { WebSettingsCompat.setAlgorithmicDarkeningAllowed(tab.webView.settings, forceDark) }
            }
            tab.webView.post {
                runCatching {
                    tab.webView.evaluateJavascript("window.dispatchEvent(new Event('vg:overlay-refresh'));", null)
                }
            }
        }
    }

    fun triggerRescan(tab: BrowserTab) {
        tab.webView.post {
            runCatching {
                tab.webView.evaluateJavascript("window.dispatchEvent(new Event('vg:rescan'));", null)
            }
        }
    }

    fun navigate(tab: BrowserTab, rawInput: String) {
        val trimmed = rawInput.trim()
        if (trimmed.isEmpty()) return
        val targetUrl = resolveNavigationUrl(trimmed)
        mediaStore.clearTab(tab.id)
        tab.url = targetUrl
        tab.title = ""
        tab.favicon = null
        tab.webView.loadUrl(targetUrl, CHROME_NAV_HEADERS)
        callbacks.onTabStateChanged(tab)
    }

    fun resolveNavigationUrl(trimmed: String): String {
        return when {
            trimmed.startsWith("http://", ignoreCase = true) ||
                trimmed.startsWith("https://", ignoreCase = true) -> trimmed
            trimmed.startsWith("localhost", ignoreCase = true) ||
                trimmed.startsWith("127.0.0.1") ||
                trimmed.startsWith("10.") ||
                trimmed.startsWith("192.168.") -> "http://$trimmed"
            trimmed.contains('.') && !trimmed.contains(' ') -> "https://$trimmed"
            else -> {
                val encoded = Uri.encode(trimmed)
                when (callbacks.getSearchEngine()) {
                    "duckduckgo" -> "https://duckduckgo.com/?q=$encoded"
                    "bing" -> "https://www.bing.com/search?q=$encoded"
                    else -> "https://www.google.com/search?q=$encoded"
                }
            }
        }
    }

    fun destroyAll() {
        for (tab in tabs) {
            mediaStore.clearTab(tab.id)
            runCatching {
                tab.webView.stopLoading()
                tab.webView.destroy()
            }
        }
        tabs.clear()
        activeIndex = -1
    }

    private fun applyChromeIdentity(settings: WebSettings, desktopMode: Boolean) {
        settings.userAgentString = getEffectiveUserAgent(desktopMode)

        // 1. Suppress `X-Requested-With: com.vidgrab.android` completely (100% Chrome parity).
        if (WebViewFeature.isFeatureSupported(WebViewFeature.REQUESTED_WITH_HEADER_ALLOW_LIST)) {
            runCatching {
                WebSettingsCompat.setRequestedWithHeaderOriginAllowList(settings, emptySet())
            }
        }

        // 2. Native Sec-CH-UA HTTP Client Hints & JS `navigator.userAgentData` reporting Google Chrome.
        if (WebViewFeature.isFeatureSupported(WebViewFeature.USER_AGENT_METADATA)) {
            runCatching {
                val brands = listOf(
                    UserAgentMetadata.BrandVersion.Builder()
                        .setBrand("Not-A.Brand")
                        .setMajorVersion("99")
                        .setFullVersion("99.0.0.0")
                        .build(),
                    UserAgentMetadata.BrandVersion.Builder()
                        .setBrand("Chromium")
                        .setMajorVersion(chromeMajorVersion)
                        .setFullVersion(chromeFullVersion)
                        .build(),
                    UserAgentMetadata.BrandVersion.Builder()
                        .setBrand("Google Chrome")
                        .setMajorVersion(chromeMajorVersion)
                        .setFullVersion(chromeFullVersion)
                        .build()
                )
                val metaBuilder = UserAgentMetadata.Builder()
                    .setBrandVersionList(brands)
                    .setFullVersion(chromeFullVersion)
                    .setWow64(false)

                if (desktopMode) {
                    metaBuilder
                        .setMobile(false)
                        .setPlatform("Linux")
                        .setPlatformVersion("6.6.0")
                        .setArchitecture("x86")
                        .setBitness(64)
                        .setModel("")
                } else {
                    val release = Build.VERSION.RELEASE.ifBlank { "14" }
                    val platformVer = if (release.contains('.')) release else "$release.0.0"
                    metaBuilder
                        .setMobile(true)
                        .setPlatform("Android")
                        .setPlatformVersion(platformVer)
                        .setArchitecture("")
                        .setModel(Build.MODEL.orEmpty())
                }
                WebSettingsCompat.setUserAgentMetadata(settings, metaBuilder.build())
            }.onFailure { err ->
                Log.w(TAG, "Failed applying Chrome UserAgentMetadata: ${err.message}")
            }
        }
    }

    @SuppressLint("SetJavaScriptEnabled")
    private fun configureWebView(tab: BrowserTab) {
        val wv = tab.webView
        val settings = wv.settings
        settings.javaScriptEnabled = true
        settings.domStorageEnabled = true
        settings.mediaPlaybackRequiresUserGesture = false
        settings.mixedContentMode = WebSettings.MIXED_CONTENT_COMPATIBILITY_MODE
        settings.useWideViewPort = true
        settings.loadWithOverviewMode = true
        settings.setSupportZoom(true)
        settings.builtInZoomControls = true
        settings.displayZoomControls = false
        settings.setSupportMultipleWindows(true)
        settings.javaScriptCanOpenWindowsAutomatically = true
        settings.allowFileAccess = false
        settings.allowContentAccess = true
        settings.cacheMode = if (tab.isIncognito) WebSettings.LOAD_NO_CACHE else WebSettings.LOAD_DEFAULT
        @Suppress("DEPRECATION")
        settings.saveFormData = !tab.isIncognito

        applyChromeIdentity(settings, tab.desktopMode)

        if (WebViewFeature.isFeatureSupported(WebViewFeature.SAFE_BROWSING_ENABLE)) {
            runCatching { WebSettingsCompat.setSafeBrowsingEnabled(settings, true) }
        }
        if (WebViewFeature.isFeatureSupported(WebViewFeature.BACK_FORWARD_CACHE)) {
            runCatching { WebSettingsCompat.setBackForwardCacheEnabled(settings, true) }
        }
        if (WebViewFeature.isFeatureSupported(WebViewFeature.WEB_AUTHENTICATION)) {
            runCatching {
                WebSettingsCompat.setWebAuthenticationSupport(
                    settings,
                    WebSettingsCompat.WEB_AUTHENTICATION_SUPPORT_FOR_BROWSER
                )
            }
        }
        if (WebViewFeature.isFeatureSupported(WebViewFeature.ALGORITHMIC_DARKENING)) {
            runCatching {
                WebSettingsCompat.setAlgorithmicDarkeningAllowed(
                    settings,
                    callbacks.isForceDarkWebPagesEnabled()
                )
            }
        }

        val cm = CookieManager.getInstance()
        cm.setAcceptCookie(true)
        cm.setAcceptThirdPartyCookies(wv, true)

        wv.addJavascriptInterface(JsBridge(tab), "__vgNativeBridge")

        // Inject document-start Chrome parity + early media/Bearer sniffer before page JS runs.
        val docStartSupported = WebViewFeature.isFeatureSupported(WebViewFeature.DOCUMENT_START_SCRIPT)
        if (docStartSupported && detectorJs.isNotBlank()) {
            runCatching {
                WebViewCompat.addDocumentStartJavaScript(wv, detectorJs, setOf("*"))
            }.onFailure { err ->
                Log.w(TAG, "addDocumentStartJavaScript failed, will use fallback: ${err.message}")
            }
        }

        wv.setDownloadListener { url, userAgent, contentDisposition, mimetype, _ ->
            callbacks.onDirectDownloadRequested(url, userAgent, contentDisposition, mimetype)
        }

        wv.webChromeClient = object : WebChromeClient() {
            override fun onProgressChanged(view: WebView?, newProgress: Int) {
                tab.progress = newProgress
                tab.isLoading = newProgress in 1..99
                if (activeTab()?.id == tab.id) {
                    callbacks.onTabStateChanged(tab)
                }
            }

            override fun onReceivedTitle(view: WebView?, title: String?) {
                if (!title.isNullOrBlank()) {
                    tab.title = title
                    if (tab.url.startsWith("http")) {
                        val cleaned = cleanPageTitle(title, tab.url)
                        mediaStore.updateTabTitle(tab.id, tab.url, cleaned)
                        if (!tab.isIncognito) {
                            dataStore.recordVisit(tab.url, title)
                        }
                    }
                    if (activeTab()?.id == tab.id) {
                        callbacks.onTabStateChanged(tab)
                    }
                }
            }

            override fun onReceivedIcon(view: WebView?, icon: Bitmap?) {
                if (icon != null) {
                    tab.favicon = icon
                    if (activeTab()?.id == tab.id) {
                        callbacks.onTabStateChanged(tab)
                    }
                }
            }

            override fun onCreateWindow(
                view: WebView?,
                isDialog: Boolean,
                isUserGesture: Boolean,
                resultMsg: Message?
            ): Boolean {
                val transport = resultMsg?.obj as? WebView.WebViewTransport ?: return false
                val newTab = createTab(
                    initialUrl = null,
                    desktopMode = tab.desktopMode,
                    incognito = tab.isIncognito,
                    selectImmediately = true
                )
                transport.webView = newTab.webView
                resultMsg.sendToTarget()
                callbacks.onTabCreatedAndSelected(newTab)
                return true
            }

            override fun onCloseWindow(window: WebView?) {
                val idx = tabs.indexOfFirst { it.webView === window }
                if (idx >= 0) {
                    val next = closeTab(idx)
                    if (next != null) {
                        callbacks.onTabClosedAndSelected(next)
                    }
                }
            }

            override fun onShowCustomView(view: View?, callback: CustomViewCallback?) {
                if (view != null && callback != null) {
                    callbacks.onEnterFullscreen(view, callback)
                }
            }

            override fun onHideCustomView() {
                callbacks.onExitFullscreen()
            }

            override fun onPermissionRequest(request: PermissionRequest?) {
                if (request == null) return
                val resources = request.resources ?: emptyArray()
                // Auto-grant EME / Protected Media ID (DRM video playback on streaming sites) like Chrome.
                if (resources.isNotEmpty() && resources.all { it == PermissionRequest.RESOURCE_PROTECTED_MEDIA_ID }) {
                    request.grant(resources)
                } else {
                    callbacks.onWebPermissionRequest(request)
                }
            }

            override fun onShowFileChooser(
                webView: WebView?,
                filePathCallback: ValueCallback<Array<Uri>>?,
                fileChooserParams: FileChooserParams?
            ): Boolean {
                if (filePathCallback == null || fileChooserParams == null) return false
                return callbacks.onShowFileChooser(filePathCallback, fileChooserParams)
            }

            override fun onJsAlert(view: WebView?, url: String?, message: String?, result: JsResult?): Boolean {
                return if (result != null) callbacks.onJsAlert(message.orEmpty(), result) else super.onJsAlert(view, url, message, result)
            }

            override fun onJsConfirm(view: WebView?, url: String?, message: String?, result: JsResult?): Boolean {
                return if (result != null) callbacks.onJsConfirm(message.orEmpty(), result) else super.onJsConfirm(view, url, message, result)
            }

            override fun onJsPrompt(
                view: WebView?,
                url: String?,
                message: String?,
                defaultValue: String?,
                result: JsPromptResult?
            ): Boolean {
                return if (result != null) {
                    callbacks.onJsPrompt(message.orEmpty(), defaultValue, result)
                } else {
                    super.onJsPrompt(view, url, message, defaultValue, result)
                }
            }
        }

        wv.webViewClient = object : WebViewClient() {
            override fun shouldOverrideUrlLoading(view: WebView?, request: WebResourceRequest?): Boolean {
                val uri = request?.url ?: return false
                val scheme = uri.scheme?.lowercase() ?: return false
                if (scheme == "http" || scheme == "https" || scheme == "about") {
                    return false
                }
                // Handle Chrome intent:// URLs gracefully by extracting browser_fallback_url if present.
                if (scheme == "intent") {
                    val raw = uri.toString()
                    val fallbackMatch = Regex("""S\.browser_fallback_url=([^;]+)""").find(raw)
                    val fallbackUrl = fallbackMatch?.groupValues?.getOrNull(1)?.let { Uri.decode(it) }
                    if (!fallbackUrl.isNullOrBlank() && (fallbackUrl.startsWith("http://") || fallbackUrl.startsWith("https://"))) {
                        view?.loadUrl(fallbackUrl)
                    }
                    return true
                }
                return true
            }

            override fun onPageStarted(view: WebView?, url: String?, favicon: Bitmap?) {
                val nextUrl = url.orEmpty()
                if (nextUrl.isNotBlank() && nextUrl != tab.url) {
                    mediaStore.clearTab(tab.id)
                    tab.title = ""
                }
                tab.url = nextUrl
                tab.isLoading = true
                if (favicon != null) tab.favicon = favicon
                if (nextUrl.startsWith("http")) {
                    checkKnownPageAndRecord(tab, nextUrl)
                }
                if (activeTab()?.id == tab.id) {
                    callbacks.onTabStateChanged(tab)
                }
            }

            override fun onPageFinished(view: WebView?, url: String?) {
                tab.isLoading = false
                if (!url.isNullOrBlank()) {
                    tab.url = url
                    checkKnownPageAndRecord(tab, url)
                    if (!tab.isIncognito && url.startsWith("http")) {
                        dataStore.recordVisit(url, tab.title)
                    }
                }
                if (!docStartSupported) {
                    injectDetectorFallback(view)
                } else {
                    triggerRescan(tab)
                }
                if (activeTab()?.id == tab.id) {
                    callbacks.onTabStateChanged(tab)
                }
            }

            override fun doUpdateVisitedHistory(view: WebView?, url: String?, isReload: Boolean) {
                if (!url.isNullOrBlank() && url != tab.url) {
                    tab.url = url
                    checkKnownPageAndRecord(tab, url)
                    if (!tab.isIncognito && url.startsWith("http")) {
                        dataStore.recordVisit(url, tab.title)
                    }
                    if (!docStartSupported) {
                        injectDetectorFallback(view)
                    } else {
                        triggerRescan(tab)
                    }
                    if (activeTab()?.id == tab.id) {
                        callbacks.onTabStateChanged(tab)
                    }
                }
            }

            override fun onReceivedSslError(view: WebView?, handler: SslErrorHandler?, error: SslError?) {
                if (handler != null && error != null) {
                    callbacks.onSslError(handler, error)
                } else {
                    handler?.cancel()
                }
            }

            override fun shouldInterceptRequest(
                view: WebView?,
                request: WebResourceRequest?
            ): WebResourceResponse? {
                if (request != null) {
                    inspectChromiumRequest(tab, request)
                }
                return super.shouldInterceptRequest(view, request)
            }
        }
    }

    private fun injectDetectorFallback(view: WebView?) {
        if (view == null || detectorJs.isBlank()) return
        view.post {
            runCatching { view.evaluateJavascript(detectorJs, null) }
        }
    }

    private fun inspectChromiumRequest(tab: BrowserTab, request: WebResourceRequest) {
        val url = request.url?.toString() ?: return
        if (!url.startsWith("http://") && !url.startsWith("https://")) return
        val headers = request.requestHeaders ?: emptyMap()

        if (headers.isNotEmpty()) {
            mediaStore.recordHeaders(url, headers)
        }

        val match = STREAM_EXT_RE.find(url)
        val accept = headers["Accept"] ?: headers["accept"] ?: ""
        val kind = when {
            match != null -> when (match.groupValues[1].lowercase()) {
                "m3u8" -> "hls"
                "mpd" -> "dash"
                "mp3", "m4a", "aac", "ogg", "flac", "opus", "wav" -> "audio"
                else -> "video"
            }
            url.contains(".m3u8", ignoreCase = true) || accept.contains("mpegurl", ignoreCase = true) -> "hls"
            url.contains(".mpd", ignoreCase = true) || accept.contains("dash+xml", ignoreCase = true) -> "dash"
            else -> null
        }

        if (kind != null) {
            mediaStore.recordMedia(
                tabId = tab.id,
                mediaUrl = url,
                pageUrl = tab.url.ifBlank { url },
                title = tab.title.ifBlank { "Detected Stream" },
                kind = kind,
                mime = "",
                source = "request",
                capturedHeaders = headers
            )
        }
    }

    private fun checkKnownPageAndRecord(tab: BrowserTab, url: String) {
        val uri = runCatching { URI(url) }.getOrNull() ?: return
        val host = uri.host?.lowercase() ?: return
        val path = uri.path.orEmpty()
        val query = uri.query.orEmpty()

        val isYtWatch = (host.endsWith("youtube.com") && (path.startsWith("/watch") || path.startsWith("/shorts/") || path.startsWith("/live/") || path == "/playlist")) ||
            (host == "youtu.be" && path.length > 1)
        val isKnownMediaSite = isYtWatch || (
            KNOWN_SITES.any { host == it || host.endsWith(".$it") } &&
                (path.length > 1 || query.isNotBlank()) &&
                !host.startsWith("accounts.") && !host.startsWith("consent.")
            )
        if (isKnownMediaSite) {
            mediaStore.recordMedia(
                tabId = tab.id,
                mediaUrl = url,
                pageUrl = url,
                title = cleanPageTitle(tab.title, url).ifBlank { host },
                kind = "page",
                mime = "text/html",
                source = "page"
            )
        }
    }

    private fun cleanPageTitle(raw: String, url: String): String {
        var text = raw.replace(Regex("""\s+"""), " ").trim()
        if (text.isBlank()) return ""
        text = text.replace(Regex("""^\(\d+\)\s+"""), "")
        val host = runCatching { URI(url).host?.lowercase() }.getOrNull().orEmpty()
        if (host.contains("youtube.com") || host == "youtu.be") {
            text = text.replace(Regex("""\s+-\s+YouTube(?:\s+Music)?$""", RegexOption.IGNORE_CASE), "").trim()
        } else if (host.contains("vimeo.com")) {
            text = text.replace(Regex("""\s+on\s+Vimeo$""", RegexOption.IGNORE_CASE), "").trim()
        } else if (host.contains("twitch.tv")) {
            text = text.replace(Regex("""\s+-\s+Twitch$""", RegexOption.IGNORE_CASE), "").trim()
        }
        return text.take(512)
    }

    inner class JsBridge(private val tab: BrowserTab) {
        @JavascriptInterface
        fun onMediaDetected(json: String) {
            runCatching {
                val obj = JSONObject(json)
                val mediaUrl = obj.optString("media_url")
                val pageUrl = obj.optString("page_url", tab.url)
                val title = obj.optString("title", tab.title)
                val kind = obj.optString("kind", "video")
                val mime = obj.optString("mime", "")
                val source = obj.optString("source", "element")
                val headersObj = obj.optJSONObject("headers")
                val headers = mutableMapOf<String, String>()
                if (headersObj != null) {
                    val keys = headersObj.keys()
                    while (keys.hasNext()) {
                        val k = keys.next()
                        headers[k] = headersObj.optString(k)
                    }
                }
                mediaStore.recordMedia(
                    tabId = tab.id,
                    mediaUrl = mediaUrl,
                    pageUrl = pageUrl,
                    title = title,
                    kind = kind,
                    mime = mime,
                    source = source,
                    capturedHeaders = headers
                )
            }
        }

        @JavascriptInterface
        fun onAuthHeaders(json: String) {
            runCatching {
                val obj = JSONObject(json)
                val url = obj.optString("url")
                val headersObj = obj.optJSONObject("headers") ?: return
                val headers = mutableMapOf<String, String>()
                val keys = headersObj.keys()
                while (keys.hasNext()) {
                    val k = keys.next()
                    headers[k] = headersObj.optString(k)
                }
                mediaStore.recordHeaders(url, headers)
            }
        }

        @JavascriptInterface
        fun isPageOverlayEnabled(): Boolean {
            return callbacks.isInPageOverlayEnabled()
        }

        @JavascriptInterface
        fun isDesktopMode(): Boolean {
            return tab.desktopMode
        }

        @JavascriptInterface
        fun onVideoOverlayClicked(json: String) {
            runCatching {
                val obj = JSONObject(json)
                val mediaUrl = obj.optString("media_url")
                val pageUrl = obj.optString("page_url", tab.url)
                val title = obj.optString("title", tab.title)
                callbacks.onVideoOverlayClicked(tab, mediaUrl, pageUrl, title)
            }
        }
    }
}
