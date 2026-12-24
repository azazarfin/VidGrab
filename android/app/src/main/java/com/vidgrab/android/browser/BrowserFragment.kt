package com.vidgrab.android.browser

import android.annotation.SuppressLint
import android.app.Activity
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.net.http.SslError
import android.os.Bundle
import android.text.Editable
import android.text.TextWatcher
import android.view.Gravity
import android.view.LayoutInflater
import android.view.MotionEvent
import android.view.View
import android.view.ViewConfiguration
import android.view.ViewGroup
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputMethodManager
import android.webkit.CookieManager
import android.webkit.JsPromptResult
import android.webkit.JsResult
import android.webkit.PermissionRequest
import android.webkit.SslErrorHandler
import android.webkit.ValueCallback
import android.webkit.WebChromeClient
import android.webkit.WebView
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.GridLayout
import android.widget.ImageButton
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ProgressBar
import android.widget.TextView
import android.widget.Toast
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.content.ContextCompat
import androidx.core.view.isVisible
import androidx.fragment.app.Fragment
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.repeatOnLifecycle
import androidx.swiperefreshlayout.widget.SwipeRefreshLayout
import com.google.android.material.button.MaterialButton
import com.google.android.material.dialog.MaterialAlertDialogBuilder
import com.vidgrab.android.MainActivity
import com.vidgrab.android.R
import com.vidgrab.android.VidGrabApp
import com.vidgrab.android.engine.AuthInput
import com.vidgrab.android.engine.DownloadJob
import com.vidgrab.android.ui.FormatReviewSheet
import kotlinx.coroutines.launch
import java.net.URI
import kotlin.math.abs

/**
 * Full-viewport Chrome Mobile browser fragment with authentic Chrome identity to websites,
 * pinned VidGrab Extension toolbar badge, draggable edge-snapping floating downloader overlay,
 * subtle in-page `<video>` corner save badge, Chrome 3-dot menu, visual Tab Switcher,
 * Omnibox autocomplete, Find in Page, Bookmarks/History, and Pull-to-Refresh.
 */
class BrowserFragment : Fragment(), BrowserCallbacks, TabSwitcherSheet.Host {
    private lateinit var app: VidGrabApp
    private lateinit var tabManager: ChromiumTabManager

    // Chrome Omnibox Toolbar
    private lateinit var llToolbar: LinearLayout
    private lateinit var btnHome: ImageButton
    private lateinit var llOmniboxPill: LinearLayout
    private lateinit var ivOmniboxIcon: ImageView
    private lateinit var etAddress: EditText
    private lateinit var btnOmniboxClear: ImageButton
    private lateinit var flExtToolbarBtn: FrameLayout
    private lateinit var ivExtToolbarIcon: ImageView
    private lateinit var tvExtToolbarBadge: TextView
    private lateinit var flTabsBtn: FrameLayout
    private lateinit var tvTabCount: TextView
    private lateinit var btnMenu: ImageButton
    private lateinit var pbLoad: ProgressBar

    // Find in Page Bar
    private lateinit var llFindBar: LinearLayout
    private lateinit var etFindQuery: EditText
    private lateinit var tvFindCount: TextView

    // Browser Stage & NTP
    private lateinit var flStage: FrameLayout
    private lateinit var swipeRefresh: SwipeRefreshLayout
    private lateinit var webContainer: FrameLayout
    private lateinit var homePanel: View
    private lateinit var llNtpIncognito: View
    private lateinit var llNtpBrand: View
    private lateinit var llNtpSearchPill: View
    private lateinit var tvNtpSearchHint: TextView
    private lateinit var glNtpShortcuts: GridLayout
    private lateinit var llNtpExtStrip: View
    private lateinit var tvNtpExtStatus: TextView

    // Omnibox Suggestions
    private lateinit var llSuggestions: View
    private lateinit var btnOmniPasteGo: MaterialButton
    private lateinit var btnOmniCopy: MaterialButton
    private lateinit var btnOmniShare: MaterialButton
    private lateinit var llSuggestionRows: LinearLayout

    // Floating Draggable Downloader Overlay
    private lateinit var llFloatingOverlay: LinearLayout
    private lateinit var tvOverlayLabel: TextView
    private lateinit var vOverlayAuthDot: View
    private lateinit var llFloatingDock: LinearLayout

    // Fullscreen Video
    private lateinit var fullscreenContainer: FrameLayout
    private var fullscreenView: View? = null
    private var fullscreenCallback: WebChromeClient.CustomViewCallback? = null

    // Live UI State
    private var latestMediaItems: List<DetectedMediaItem> = emptyList()
    private var latestActiveJobs: List<DownloadJob> = emptyList()
    private var overlayDocked: Boolean = false
    private var overlaySnappedRight: Boolean = true
    private var pendingFileCallback: ValueCallback<Array<Uri>>? = null
    private var suppressAddressWatcher = false

    private val fileChooserLauncher = registerForActivityResult(
        ActivityResultContracts.StartActivityForResult()
    ) { result ->
        val cb = pendingFileCallback
        pendingFileCallback = null
        if (cb == null) return@registerForActivityResult
        val uris = if (result.resultCode == Activity.RESULT_OK) {
            WebChromeClient.FileChooserParams.parseResult(result.resultCode, result.data)
        } else {
            null
        }
        cb.onReceiveValue(uris)
    }

    override fun onCreateView(
        inflater: LayoutInflater,
        container: ViewGroup?,
        savedInstanceState: Bundle?
    ): View = inflater.inflate(R.layout.fragment_browser, container, false)

    override fun onViewCreated(view: View, savedInstanceState: Bundle?) {
        super.onViewCreated(view, savedInstanceState)
        app = requireActivity().application as VidGrabApp

        bindViews(view)

        tabManager = ChromiumTabManager(
            context = requireContext(),
            mediaStore = app.detectedMediaStore,
            dataStore = app.browserDataStore,
            callbacks = this
        )
        val initialTab = tabManager.createTab(
            initialUrl = null,
            desktopMode = app.engineRepository.browserDesktopMode,
            incognito = false
        )
        mountActiveWebView(initialTab)

        setupToolbar()
        setupFindBar()
        setupNtp()
        setupPullToRefresh()
        setupFloatingOverlay()
        observeMediaAndEngine()
    }

    private fun bindViews(view: View) {
        llToolbar = view.findViewById(R.id.ll_chrome_toolbar)
        btnHome = view.findViewById(R.id.btn_browser_home)
        llOmniboxPill = view.findViewById(R.id.ll_omnibox_pill)
        ivOmniboxIcon = view.findViewById(R.id.iv_omnibox_icon)
        etAddress = view.findViewById(R.id.et_browser_url)
        btnOmniboxClear = view.findViewById(R.id.btn_omnibox_clear)
        flExtToolbarBtn = view.findViewById(R.id.fl_ext_toolbar_btn)
        ivExtToolbarIcon = view.findViewById(R.id.iv_ext_toolbar_icon)
        tvExtToolbarBadge = view.findViewById(R.id.tv_ext_toolbar_badge)
        flTabsBtn = view.findViewById(R.id.fl_browser_tabs_btn)
        tvTabCount = view.findViewById(R.id.btn_browser_tabs)
        btnMenu = view.findViewById(R.id.btn_browser_menu)
        pbLoad = view.findViewById(R.id.pb_browser_load)

        llFindBar = view.findViewById(R.id.ll_find_bar)
        etFindQuery = view.findViewById(R.id.et_find_query)
        tvFindCount = view.findViewById(R.id.tv_find_count)

        flStage = view.findViewById(R.id.fl_browser_stage)
        swipeRefresh = view.findViewById(R.id.srl_webview_refresh)
        webContainer = view.findViewById(R.id.browser_webview_container)
        homePanel = view.findViewById(R.id.browser_home_panel)
        llNtpIncognito = view.findViewById(R.id.ll_ntp_incognito_banner)
        llNtpBrand = view.findViewById(R.id.ll_ntp_brand)
        llNtpSearchPill = view.findViewById(R.id.ll_ntp_search_pill)
        tvNtpSearchHint = view.findViewById(R.id.tv_ntp_search_hint)
        glNtpShortcuts = view.findViewById(R.id.gl_ntp_shortcuts)
        llNtpExtStrip = view.findViewById(R.id.ll_ntp_ext_strip)
        tvNtpExtStatus = view.findViewById(R.id.tv_ntp_ext_status)

        llSuggestions = view.findViewById(R.id.ll_omnibox_suggestions)
        btnOmniPasteGo = view.findViewById(R.id.btn_omni_paste_go)
        btnOmniCopy = view.findViewById(R.id.btn_omni_copy)
        btnOmniShare = view.findViewById(R.id.btn_omni_share)
        llSuggestionRows = view.findViewById(R.id.ll_omnibox_suggestion_rows)

        llFloatingOverlay = view.findViewById(R.id.ll_floating_overlay)
        tvOverlayLabel = view.findViewById(R.id.tv_overlay_label)
        vOverlayAuthDot = view.findViewById(R.id.v_overlay_auth_dot)
        llFloatingDock = view.findViewById(R.id.ll_floating_dock)

        fullscreenContainer = view.findViewById(R.id.browser_fullscreen_container)
    }

    private fun setupToolbar() {
        btnHome.setOnClickListener {
            closeOmniboxFocus()
            showHome()
        }

        ivOmniboxIcon.setOnClickListener {
            val tab = tabManager.activeTab() ?: return@setOnClickListener
            if (tab.url.startsWith("http")) {
                showSiteInfoDialog(tab)
            } else {
                focusOmnibox()
            }
        }

        etAddress.setOnFocusChangeListener { _, hasFocus ->
            val tab = tabManager.activeTab()
            if (hasFocus) {
                suppressAddressWatcher = true
                etAddress.setText(tab?.url.orEmpty())
                etAddress.selectAll()
                suppressAddressWatcher = false
                btnOmniboxClear.isVisible = !etAddress.text.isNullOrEmpty()
                showOmniboxSuggestions(etAddress.text?.toString().orEmpty())
            } else {
                btnOmniboxClear.isVisible = false
                llSuggestions.isVisible = false
                if (tab != null) {
                    setUnfocusedOmniboxText(tab)
                }
            }
        }

        etAddress.addTextChangedListener(object : TextWatcher {
            override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) {}
            override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) {
                if (suppressAddressWatcher || !etAddress.hasFocus()) return
                val q = s?.toString().orEmpty()
                btnOmniboxClear.isVisible = q.isNotEmpty()
                showOmniboxSuggestions(q)
            }
            override fun afterTextChanged(s: Editable?) {}
        })

        etAddress.setOnEditorActionListener { v, actionId, _ ->
            if (actionId == EditorInfo.IME_ACTION_GO || actionId == EditorInfo.IME_ACTION_SEARCH || actionId == EditorInfo.IME_ACTION_DONE) {
                val input = v.text.toString().trim()
                if (input.isNotEmpty()) {
                    openUrlInBrowser(input)
                }
                closeOmniboxFocus()
                true
            } else {
                false
            }
        }

        btnOmniboxClear.setOnClickListener {
            etAddress.setText("")
            etAddress.requestFocus()
        }

        btnOmniPasteGo.setOnClickListener {
            val cm = requireContext().getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
            val clip = cm.primaryClip?.getItemAt(0)?.coerceToText(requireContext())?.toString()?.trim().orEmpty()
            if (clip.isNotBlank()) {
                openUrlInBrowser(clip)
                closeOmniboxFocus()
            } else {
                Toast.makeText(requireContext(), "Clipboard is empty", Toast.LENGTH_SHORT).show()
            }
        }

        btnOmniCopy.setOnClickListener {
            val url = tabManager.activeTab()?.url.orEmpty()
            if (url.isNotBlank()) {
                copyText("URL", url)
                Toast.makeText(requireContext(), "URL copied", Toast.LENGTH_SHORT).show()
            }
            closeOmniboxFocus()
        }

        btnOmniShare.setOnClickListener {
            shareActiveTab()
            closeOmniboxFocus()
        }

        // Pinned VidGrab Extension Toolbar Icon
        flExtToolbarBtn.setOnClickListener {
            openExtensionPopup()
        }
        flExtToolbarBtn.setOnLongClickListener {
            tabManager.activeTab()?.let { tab ->
                tabManager.triggerRescan(tab)
                Toast.makeText(requireContext(), "VidGrab rescanned page", Toast.LENGTH_SHORT).show()
            }
            true
        }

        flTabsBtn.setOnClickListener {
            closeOmniboxFocus()
            TabSwitcherSheet().attachHost(this)
                .show(parentFragmentManager, "chrome_tab_switcher")
        }

        btnMenu.setOnClickListener { anchor ->
            closeOmniboxFocus()
            showChromeMenu(anchor)
        }
    }

    private fun setupFindBar() {
        val btnPrev = requireView().findViewById<ImageButton>(R.id.btn_find_prev)
        val btnNext = requireView().findViewById<ImageButton>(R.id.btn_find_next)
        val btnClose = requireView().findViewById<ImageButton>(R.id.btn_find_close)

        etFindQuery.addTextChangedListener(object : TextWatcher {
            override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) {}
            override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) {
                val q = s?.toString().orEmpty()
                val wv = tabManager.activeTab()?.webView ?: return
                if (q.isEmpty()) {
                    wv.clearMatches()
                    tvFindCount.text = "0/0"
                } else {
                    wv.findAllAsync(q)
                }
            }
            override fun afterTextChanged(s: Editable?) {}
        })

        btnPrev.setOnClickListener { tabManager.activeTab()?.webView?.findNext(false) }
        btnNext.setOnClickListener { tabManager.activeTab()?.webView?.findNext(true) }
        btnClose.setOnClickListener { closeFindInPage() }
    }

    private fun openFindInPage() {
        val tab = tabManager.activeTab() ?: return
        if (!tab.url.startsWith("http")) return
        llFindBar.isVisible = true
        tvFindCount.text = "0/0"
        tab.webView.setFindListener { activeOrdinal, numberOfMatches, _ ->
            tvFindCount.text = if (numberOfMatches > 0) "${activeOrdinal + 1}/$numberOfMatches" else "0/0"
        }
        etFindQuery.requestFocus()
        showKeyboard(etFindQuery)
    }

    private fun closeFindInPage() {
        llFindBar.isVisible = false
        etFindQuery.setText("")
        tvFindCount.text = "0/0"
        tabManager.activeTab()?.webView?.clearMatches()
        hideKeyboard(etFindQuery)
    }

    private fun setupNtp() {
        llNtpSearchPill.setOnClickListener {
            focusOmnibox()
        }
        llNtpExtStrip.setOnClickListener {
            openExtensionPopup()
        }
        renderNtpShortcuts()
        updateNtpSearchHint()
    }

    private fun updateNtpSearchHint() {
        val engineName = when (app.engineRepository.searchEngine) {
            "duckduckgo" -> "DuckDuckGo"
            "bing" -> "Bing"
            else -> "Google"
        }
        tvNtpSearchHint.text = "Search $engineName or type URL"
    }

    private fun renderNtpShortcuts() {
        glNtpShortcuts.removeAllViews()
        val shortcuts = app.browserDataStore.getShortcuts()
        val inflater = LayoutInflater.from(requireContext())

        for (tile in shortcuts) {
            val item = inflater.inflate(R.layout.item_ntp_shortcut, glNtpShortcuts, false)
            val lp = GridLayout.LayoutParams().apply {
                width = 0
                height = ViewGroup.LayoutParams.WRAP_CONTENT
                columnSpec = GridLayout.spec(GridLayout.UNDEFINED, 1f)
            }
            item.layoutParams = lp
            item.findViewById<TextView>(R.id.tv_shortcut_badge).text = tile.badge
            item.findViewById<TextView>(R.id.tv_shortcut_label).text = tile.title
            item.setOnClickListener { openUrlInBrowser(tile.url) }
            item.setOnLongClickListener {
                MaterialAlertDialogBuilder(requireContext())
                    .setTitle("Remove shortcut?")
                    .setMessage("Remove \"${tile.title}\" from New Tab shortcuts?")
                    .setPositiveButton("Remove") { _, _ ->
                        app.browserDataStore.removeShortcut(tile.url)
                        renderNtpShortcuts()
                    }
                    .setNegativeButton("Cancel", null)
                    .show()
                true
            }
            glNtpShortcuts.addView(item)
        }

        // "+ Add" shortcut tile
        if (shortcuts.size < 12) {
            val addItem = inflater.inflate(R.layout.item_ntp_shortcut, glNtpShortcuts, false)
            addItem.layoutParams = GridLayout.LayoutParams().apply {
                width = 0
                height = ViewGroup.LayoutParams.WRAP_CONTENT
                columnSpec = GridLayout.spec(GridLayout.UNDEFINED, 1f)
            }
            addItem.findViewById<TextView>(R.id.tv_shortcut_badge).text = "+"
            addItem.findViewById<TextView>(R.id.tv_shortcut_label).text = "Add"
            addItem.setOnClickListener { showAddShortcutDialog() }
            glNtpShortcuts.addView(addItem)
        }
    }

    private fun showAddShortcutDialog() {
        val box = LinearLayout(requireContext()).apply {
            orientation = LinearLayout.VERTICAL
            val pad = (20 * resources.displayMetrics.density).toInt()
            setPadding(pad, pad / 2, pad, 0)
        }
        val etName = EditText(requireContext()).apply { hint = "Name (e.g. YouTube)" }
        val etUrl = EditText(requireContext()).apply { hint = "URL (e.g. https://m.youtube.com)" }
        box.addView(etName)
        box.addView(etUrl)

        MaterialAlertDialogBuilder(requireContext())
            .setTitle("Add shortcut")
            .setView(box)
            .setPositiveButton("Add") { _, _ ->
                val name = etName.text.toString().trim()
                val rawUrl = etUrl.text.toString().trim()
                if (name.isNotBlank() && rawUrl.isNotBlank()) {
                    val normalized = if (rawUrl.startsWith("http")) rawUrl else "https://$rawUrl"
                    app.browserDataStore.addShortcut(name, normalized)
                    renderNtpShortcuts()
                }
            }
            .setNegativeButton("Cancel", null)
            .show()
    }

    private fun setupPullToRefresh() {
        swipeRefresh.setColorSchemeColors(ContextCompat.getColor(requireContext(), R.color.chrome_blue))
        swipeRefresh.setProgressBackgroundColorSchemeColor(ContextCompat.getColor(requireContext(), R.color.chrome_menu_surface))
        swipeRefresh.setOnChildScrollUpCallback { _, _ ->
            tabManager.activeTab()?.webView?.canScrollVertically(-1) == true
        }
        swipeRefresh.setOnRefreshListener {
            val tab = tabManager.activeTab()
            if (tab != null && tab.url.startsWith("http")) {
                tab.webView.reload()
            } else {
                swipeRefresh.isRefreshing = false
            }
        }
    }

    @SuppressLint("ClickableViewAccessibility")
    private fun setupFloatingOverlay() {
        val touchSlop = ViewConfiguration.get(requireContext()).scaledTouchSlop
        val density = resources.displayMetrics.density
        val marginPx = (12 * density)

        var downRawX = 0f
        var downRawY = 0f
        var startTransX = 0f
        var startTransY = 0f
        var dragging = false

        llFloatingOverlay.setOnTouchListener { v, event ->
            when (event.actionMasked) {
                MotionEvent.ACTION_DOWN -> {
                    downRawX = event.rawX
                    downRawY = event.rawY
                    startTransX = v.translationX
                    startTransY = v.translationY
                    dragging = false
                    true
                }
                MotionEvent.ACTION_MOVE -> {
                    val dx = event.rawX - downRawX
                    val dy = event.rawY - downRawY
                    if (!dragging && (abs(dx) > touchSlop || abs(dy) > touchSlop)) {
                        dragging = true
                    }
                    if (dragging) {
                        v.translationX = startTransX + dx
                        val maxUp = -(flStage.height - v.height - (32 * density)).coerceAtLeast(0f)
                        v.translationY = (startTransY + dy).coerceIn(maxUp, 12 * density)
                    }
                    true
                }
                MotionEvent.ACTION_UP -> {
                    if (!dragging) {
                        v.performClick()
                        openExtensionPopup()
                    } else {
                        val dx = event.rawX - downRawX
                        val stageW = flStage.width.toFloat().coerceAtLeast(1f)
                        val centerX = v.x + v.width / 2f
                        // Swipe quickly toward the docked edge tucks into the slim edge handle.
                        val swipeOutRight = overlaySnappedRight && dx > 56 * density
                        val swipeOutLeft = !overlaySnappedRight && dx < -56 * density
                        if (swipeOutRight || swipeOutLeft) {
                            overlayDocked = true
                            syncDockSide()
                            updateExtensionIndicators()
                        } else {
                            overlaySnappedRight = centerX >= stageW / 2f
                            val targetTransX = if (overlaySnappedRight) {
                                0f
                            } else {
                                -(stageW - v.width - (marginPx * 2f))
                            }
                            v.animate().translationX(targetTransX).setDuration(180).start()
                            llFloatingDock.translationY = v.translationY
                        }
                    }
                    true
                }
                else -> false
            }
        }

        llFloatingDock.setOnClickListener {
            overlayDocked = false
            updateExtensionIndicators()
        }
    }

    private fun syncDockSide() {
        val lp = llFloatingDock.layoutParams as FrameLayout.LayoutParams
        lp.gravity = Gravity.BOTTOM or (if (overlaySnappedRight) Gravity.END else Gravity.START)
        llFloatingDock.layoutParams = lp
        llFloatingDock.translationY = llFloatingOverlay.translationY
    }

    private fun showOmniboxSuggestions(query: String) {
        val tab = tabManager.activeTab()
        val hasHttp = tab?.url?.startsWith("http") == true
        btnOmniCopy.isVisible = hasHttp
        btnOmniShare.isVisible = hasHttp
        llSuggestions.isVisible = true

        llSuggestionRows.removeAllViews()
        val inflater = LayoutInflater.from(requireContext())
        val trimmed = query.trim()

        if (trimmed.isNotEmpty()) {
            addSuggestionRow(
                inflater = inflater,
                iconRes = R.drawable.ic_search_24,
                title = trimmed,
                subtitle = if (trimmed.contains('.') && !trimmed.contains(' ')) "Go to $trimmed" else "Search ${app.engineRepository.searchEngine.replaceFirstChar { it.uppercase() }}"
            ) {
                openUrlInBrowser(trimmed)
                closeOmniboxFocus()
            }
        }

        val matches = app.browserDataStore.suggest(trimmed, limit = 6)
        for ((title, url) in matches) {
            addSuggestionRow(
                inflater = inflater,
                iconRes = if (app.browserDataStore.isBookmarked(url)) R.drawable.ic_star_filled_24 else R.drawable.ic_history_24,
                title = title,
                subtitle = url
            ) {
                openUrlInBrowser(url)
                closeOmniboxFocus()
            }
        }
    }

    private fun addSuggestionRow(
        inflater: LayoutInflater,
        iconRes: Int,
        title: String,
        subtitle: String,
        onClick: () -> Unit
    ) {
        val row = inflater.inflate(R.layout.item_library_row, llSuggestionRows, false)
        row.findViewById<ImageView>(R.id.iv_lib_icon).setImageResource(iconRes)
        row.findViewById<TextView>(R.id.tv_lib_title).text = title
        row.findViewById<TextView>(R.id.tv_lib_url).text = subtitle
        row.findViewById<View>(R.id.btn_lib_delete).isVisible = false
        val padH = (16 * resources.displayMetrics.density).toInt()
        row.setPadding(padH, row.paddingTop, padH, row.paddingBottom)
        row.setOnClickListener { onClick() }
        llSuggestionRows.addView(row)
    }

    private fun showChromeMenu(anchor: View) {
        val tab = tabManager.activeTab()
        val hasHttp = tab?.url?.startsWith("http") == true
        val state = ChromeMenuPopup.State(
            canGoBack = tab?.webView?.canGoBack() == true,
            canGoForward = tab?.webView?.canGoForward() == true,
            isBookmarked = hasHttp && app.browserDataStore.isBookmarked(tab!!.url),
            isLoading = tab?.isLoading == true,
            hasHttpUrl = hasHttp,
            desktopMode = tab?.desktopMode == true,
            activeDownloadsCount = latestActiveJobs.size
        )

        ChromeMenuPopup.show(requireContext(), anchor, state, object : ChromeMenuPopup.Listener {
            override fun onBack() {
                tab?.webView?.let { if (it.canGoBack()) it.goBack() }
            }

            override fun onForward() {
                tab?.webView?.let {
                    if (it.canGoForward()) {
                        homePanel.isVisible = false
                        swipeRefresh.isVisible = true
                        it.goForward()
                    }
                }
            }

            override fun onToggleBookmark() {
                val url = tab?.url.orEmpty()
                if (!url.startsWith("http")) return
                val added = app.browserDataStore.toggleBookmark(url, tab?.title.orEmpty())
                Toast.makeText(
                    requireContext(),
                    if (added) "Bookmarked" else "Bookmark removed",
                    Toast.LENGTH_SHORT
                ).show()
            }

            override fun onSiteInfo() {
                if (tab != null) showSiteInfoDialog(tab)
            }

            override fun onReloadOrStop() {
                if (tab == null) return
                if (tab.isLoading) tab.webView.stopLoading()
                else if (tab.url.startsWith("http")) tab.webView.reload()
            }

            override fun onNewTab() {
                onCreateNewBrowserTab(incognito = false)
            }

            override fun onNewIncognitoTab() {
                onCreateNewBrowserTab(incognito = true)
            }

            override fun onOpenDownloads() {
                (activity as? MainActivity)?.openTab(MainActivity.TAB_QUEUE)
            }

            override fun onOpenBookmarks() {
                BrowserLibrarySheet.newInstance(BrowserLibrarySheet.MODE_BOOKMARKS) { url, inNewTab ->
                    openUrlSmart(url, inNewTab)
                }.show(parentFragmentManager, "browser_library")
            }

            override fun onOpenHistory() {
                BrowserLibrarySheet.newInstance(BrowserLibrarySheet.MODE_HISTORY) { url, inNewTab ->
                    openUrlSmart(url, inNewTab)
                }.show(parentFragmentManager, "browser_library")
            }

            override fun onFindInPage() {
                openFindInPage()
            }

            override fun onToggleDesktopSite() {
                if (tab == null) return
                val enabled = tabManager.toggleDesktopMode(tab)
                app.engineRepository.browserDesktopMode = enabled
                Toast.makeText(
                    requireContext(),
                    if (enabled) "Desktop site enabled" else "Mobile site enabled",
                    Toast.LENGTH_SHORT
                ).show()
            }

            override fun onSharePage() {
                shareActiveTab()
            }

            override fun onOpenExtensionTools() {
                (activity as? MainActivity)?.openTab(MainActivity.TAB_TOOLS)
            }
        })
    }

    private fun showSiteInfoDialog(tab: BrowserTab) {
        val url = tab.url
        val isHttps = url.startsWith("https://", ignoreCase = true)
        val host = runCatching { URI(url).host }.getOrNull().orEmpty()
        val cookies = if (url.startsWith("http")) {
            runCatching { CookieManager.getInstance().getCookie(url) }.getOrNull().orEmpty()
        } else ""
        val cookieCount = if (cookies.isBlank()) 0 else cookies.split(';').count { it.contains('=') }
        val mode = if (tab.desktopMode) "Chrome Desktop (Linux x86_64)" else "Chrome Mobile (Android)"
        val mediaCount = app.detectedMediaStore.getItemsForTab(tab.id).size

        val msg = buildString {
            appendLine(if (isHttps) "Connection is secure (HTTPS)" else if (url.startsWith("http://")) "Connection is not secure (HTTP)" else "Browser Start Page")
            if (host.isNotBlank()) appendLine("Site: $host")
            appendLine("Browser identity: $mode")
            appendLine("Headers: Chrome Client Hints (Sec-CH-UA), no WebView marker, no X-Requested-With")
            appendLine("Cookies stored for site: $cookieCount")
            append("VidGrab Extension: $mediaCount stream(s) detected on tab")
        }

        val builder = MaterialAlertDialogBuilder(requireContext())
            .setTitle(host.ifBlank { "Browser Info" })
            .setMessage(msg)
            .setPositiveButton("Done", null)

        if (url.startsWith("http")) {
            builder.setNeutralButton("Clear site cookies") { _, _ ->
                CookieManager.getInstance().removeAllCookies(null)
                CookieManager.getInstance().flush()
                tab.webView.clearCache(true)
                Toast.makeText(requireContext(), "Cleared cookies & cache", Toast.LENGTH_SHORT).show()
            }
        }
        builder.show()
    }

    private fun openExtensionPopup() {
        val tab = tabManager.activeTab() ?: return
        val ua = tab.webView.settings.userAgentString
        DetectedMediaSheet.newInstance(
            tabId = tab.id,
            userAgent = ua,
            pageUrl = tab.url,
            pageTitle = tab.title,
            onRescanRequested = { tabManager.triggerRescan(tab) }
        ).show(parentFragmentManager, "detected_media")
    }

    fun openUrlInBrowser(url: String) {
        val tab = tabManager.activeTab() ?: return
        homePanel.isVisible = false
        swipeRefresh.isVisible = true
        tabManager.navigate(tab, url)
    }

    private fun openUrlSmart(url: String, inNewTab: Boolean) {
        if (inNewTab) {
            val tab = tabManager.createTab(
                initialUrl = url,
                desktopMode = app.engineRepository.browserDesktopMode,
                incognito = false
            )
            mountActiveWebView(tab)
        } else {
            openUrlInBrowser(url)
        }
    }

    fun onBrowserSettingsUpdated() {
        if (!isAdded) return
        updateNtpSearchHint()
        tabManager.refreshBrowserSettingsAcrossTabs()
        updateExtensionIndicators()
    }

    fun handleBackPressed(): Boolean {
        if (fullscreenView != null) {
            fullscreenCallback?.onCustomViewHidden()
            onExitFullscreen()
            return true
        }
        if (llFindBar.isVisible) {
            closeFindInPage()
            return true
        }
        if (llSuggestions.isVisible || etAddress.hasFocus()) {
            closeOmniboxFocus()
            return true
        }
        val tab = tabManager.activeTab()
        if (tab != null && swipeRefresh.isVisible && tab.webView.canGoBack()) {
            tab.webView.goBack()
            return true
        }
        if (swipeRefresh.isVisible) {
            showHome()
            return true
        }
        return false
    }

    private fun showHome() {
        closeFindInPage()
        swipeRefresh.isRefreshing = false
        homePanel.isVisible = true
        swipeRefresh.isVisible = false
        val tab = tabManager.activeTab()
        if (tab != null) {
            llNtpIncognito.isVisible = tab.isIncognito
            llNtpBrand.isVisible = !tab.isIncognito
            suppressAddressWatcher = true
            etAddress.setText("")
            suppressAddressWatcher = false
            ivOmniboxIcon.setImageResource(if (tab.isIncognito) R.drawable.ic_incognito_24 else R.drawable.ic_search_24)
        }
        updateExtensionIndicators()
    }

    private fun mountActiveWebView(tab: BrowserTab) {
        closeFindInPage()
        webContainer.removeAllViews()
        (tab.webView.parent as? ViewGroup)?.removeView(tab.webView)
        webContainer.addView(
            tab.webView,
            FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT
            )
        )
        wireLongPressContextMenu(tab)
        val hasUrl = tab.url.startsWith("http")
        homePanel.isVisible = !hasUrl
        swipeRefresh.isVisible = hasUrl
        llNtpIncognito.isVisible = tab.isIncognito
        llNtpBrand.isVisible = !tab.isIncognito
        syncToolbar(tab)
        updateExtensionIndicators()
    }

    private fun wireLongPressContextMenu(tab: BrowserTab) {
        tab.webView.setOnLongClickListener {
            val hit = tab.webView.hitTestResult
            val extra = hit.extra?.takeIf { it.startsWith("http://") || it.startsWith("https://") }
                ?: return@setOnLongClickListener false

            val options = when (hit.type) {
                WebView.HitTestResult.SRC_ANCHOR_TYPE,
                WebView.HitTestResult.SRC_IMAGE_ANCHOR_TYPE -> arrayOf(
                    "Open in new tab",
                    "Open in Incognito tab",
                    "Download link with VidGrab",
                    "Copy link address",
                    "Share link"
                )
                WebView.HitTestResult.IMAGE_TYPE -> arrayOf(
                    "Download with VidGrab",
                    "Open image in new tab",
                    "Copy media URL"
                )
                else -> return@setOnLongClickListener false
            }

            MaterialAlertDialogBuilder(requireContext())
                .setTitle(extra.take(64))
                .setItems(options) { _, which ->
                    when (options[which]) {
                        "Open in new tab", "Open image in new tab" -> {
                            val t = tabManager.createTab(extra, tab.desktopMode, tab.isIncognito)
                            mountActiveWebView(t)
                        }
                        "Open in Incognito tab" -> {
                            val t = tabManager.createTab(extra, tab.desktopMode, incognito = true)
                            mountActiveWebView(t)
                        }
                        "Download link with VidGrab", "Download with VidGrab" -> {
                            val cookies = runCatching { CookieManager.getInstance().getCookie(extra) }.getOrNull()
                            val auth = AuthInput(
                                cookiesHeader = cookies,
                                userAgent = tab.webView.settings.userAgentString,
                                referer = tab.url.takeIf { it.startsWith("http") }
                            )
                            FormatReviewSheet.newInstance(extra, tab.title, auth, autoProbe = true)
                                .show(parentFragmentManager, "ctx_format_review")
                        }
                        "Copy link address", "Copy media URL" -> {
                            copyText("URL", extra)
                            Toast.makeText(requireContext(), "Link copied", Toast.LENGTH_SHORT).show()
                        }
                        "Share link" -> shareUrl(extra, tab.title)
                    }
                }
                .show()
            true
        }
    }

    private fun setUnfocusedOmniboxText(tab: BrowserTab) {
        suppressAddressWatcher = true
        if (!tab.url.startsWith("http") || homePanel.isVisible) {
            etAddress.setText("")
        } else {
            val display = runCatching {
                val uri = URI(tab.url)
                val host = uri.host?.removePrefix("www.").orEmpty()
                if (host.isNotBlank()) host else tab.url
            }.getOrDefault(tab.url)
            etAddress.setText(display)
        }
        suppressAddressWatcher = false
    }

    private fun syncToolbar(tab: BrowserTab) {
        llToolbar.setBackgroundColor(
            ContextCompat.getColor(
                requireContext(),
                if (tab.isIncognito) R.color.chrome_toolbar_incognito else R.color.chrome_toolbar
            )
        )
        llOmniboxPill.setBackgroundResource(
            if (tab.isIncognito) R.drawable.bg_omnibox_incognito else R.drawable.bg_omnibox_pill
        )

        if (!etAddress.hasFocus()) {
            setUnfocusedOmniboxText(tab)
        }

        val iconRes = when {
            tab.isIncognito -> R.drawable.ic_incognito_24
            homePanel.isVisible || !tab.url.startsWith("http") -> R.drawable.ic_search_24
            tab.url.startsWith("https://", ignoreCase = true) -> R.drawable.ic_lock_24
            else -> R.drawable.ic_info_24
        }
        ivOmniboxIcon.setImageResource(iconRes)

        pbLoad.isVisible = tab.isLoading && swipeRefresh.isVisible
        pbLoad.progress = tab.progress
        if (!tab.isLoading && swipeRefresh.isRefreshing) {
            swipeRefresh.isRefreshing = false
        }

        val count = tabManager.getTabs().size
        tvTabCount.text = if (count > 99) ":D" else count.toString()
    }

    private fun updateExtensionIndicators() {
        if (!isAdded) return
        val mediaCount = latestMediaItems.size
        val activeJobs = latestActiveJobs
        val activeCount = activeJobs.size
        val hasAuth = latestMediaItems.any { it.hasAuthHeaders }
        val onWebpage = swipeRefresh.isVisible

        // 1. Pinned Chrome Toolbar Extension Icon & Micro-Badge
        when {
            activeCount > 0 -> {
                ivExtToolbarIcon.alpha = 1.0f
                tvExtToolbarBadge.isVisible = true
                tvExtToolbarBadge.text = "↓$activeCount"
                tvExtToolbarBadge.backgroundTintList =
                    ContextCompat.getColorStateList(requireContext(), R.color.vg_success)
            }
            mediaCount > 0 -> {
                ivExtToolbarIcon.alpha = 1.0f
                tvExtToolbarBadge.isVisible = true
                tvExtToolbarBadge.text = mediaCount.toString()
                tvExtToolbarBadge.backgroundTintList =
                    ContextCompat.getColorStateList(requireContext(), R.color.vg_accent)
            }
            else -> {
                ivExtToolbarIcon.alpha = 0.62f
                tvExtToolbarBadge.isVisible = false
            }
        }

        // 2. Draggable Floating Downloader Overlay Pill (simple, effective, unobtrusive)
        val shouldShowOverlay = app.engineRepository.floatingOverlayEnabled &&
            (activeCount > 0 || (onWebpage && mediaCount > 0))

        if (!shouldShowOverlay) {
            llFloatingOverlay.isVisible = false
            llFloatingDock.isVisible = false
            return
        }

        if (overlayDocked) {
            llFloatingOverlay.isVisible = false
            llFloatingDock.isVisible = true
            syncDockSide()
        } else {
            llFloatingDock.isVisible = false
            llFloatingOverlay.isVisible = true
            val primaryDl = activeJobs.firstOrNull { it.status == "downloading" || it.status == "postprocessing" }
                ?: activeJobs.firstOrNull()
            tvOverlayLabel.text = when {
                primaryDl != null -> {
                    val pct = primaryDl.progress.toInt().coerceIn(0, 100)
                    if (pct > 0) "$pct%" else "${activeCount} active"
                }
                mediaCount == 1 -> {
                    val k = latestMediaItems.first().kind.uppercase()
                    if (k == "PAGE") "1" else k
                }
                else -> "$mediaCount"
            }
            vOverlayAuthDot.isVisible = hasAuth
        }
    }

    private fun observeMediaAndEngine() {
        viewLifecycleOwner.lifecycleScope.launch {
            viewLifecycleOwner.repeatOnLifecycle(Lifecycle.State.STARTED) {
                launch {
                    app.detectedMediaStore.activeItems.collect { items ->
                        latestMediaItems = items
                        updateExtensionIndicators()
                    }
                }
                launch {
                    app.engineRepository.state.collect { state ->
                        latestActiveJobs = state.activeJobs
                        val active = state.activeJobs.size
                        val readyTools = state.tools.count { it.installed }
                        tvNtpExtStatus.text = when {
                            active > 0 -> "VidGrab Extension · $active download(s) running"
                            state.ready -> "VidGrab Extension ready · $readyTools tools · Downloads"
                            else -> "VidGrab Extension initializing…"
                        }
                        updateExtensionIndicators()
                    }
                }
            }
        }
    }

    // --- TabSwitcherSheet.Host ---
    override fun getBrowserTabs(): List<BrowserTab> = tabManager.getTabs()
    override fun getActiveBrowserTabId(): String? = tabManager.activeTab()?.id
    override fun getMediaCountForTab(tabId: String): Int = app.detectedMediaStore.getItemsForTab(tabId).size

    override fun onSelectBrowserTab(index: Int) {
        tabManager.selectTab(index)?.let { mountActiveWebView(it) }
    }

    override fun onCloseBrowserTab(index: Int) {
        tabManager.closeTab(index)?.let { mountActiveWebView(it) }
    }

    override fun onCreateNewBrowserTab(incognito: Boolean) {
        val tab = tabManager.createTab(
            initialUrl = null,
            desktopMode = app.engineRepository.browserDesktopMode,
            incognito = incognito
        )
        mountActiveWebView(tab)
    }

    override fun onCloseAllBrowserTabs() {
        val tab = tabManager.closeAllTabs(app.engineRepository.browserDesktopMode)
        mountActiveWebView(tab)
    }

    // --- BrowserCallbacks ---
    override fun onTabStateChanged(tab: BrowserTab) {
        if (!isAdded) return
        requireActivity().runOnUiThread {
            if (tabManager.activeTab()?.id == tab.id) {
                val hasHttp = tab.url.startsWith("http")
                if (hasHttp && homePanel.isVisible) {
                    homePanel.isVisible = false
                    swipeRefresh.isVisible = true
                }
                syncToolbar(tab)
                updateExtensionIndicators()
            }
        }
    }

    override fun onTabCreatedAndSelected(tab: BrowserTab) {
        if (!isAdded) return
        requireActivity().runOnUiThread {
            mountActiveWebView(tab)
        }
    }

    override fun onTabClosedAndSelected(nextTab: BrowserTab) {
        if (!isAdded) return
        requireActivity().runOnUiThread {
            mountActiveWebView(nextTab)
        }
    }

    override fun onDirectDownloadRequested(
        url: String,
        userAgent: String?,
        contentDisposition: String?,
        mimeType: String?
    ) {
        if (!isAdded) return
        requireActivity().runOnUiThread {
            val cookies = runCatching { CookieManager.getInstance().getCookie(url) }.getOrNull()
            val tab = tabManager.activeTab()
            val auth = AuthInput(
                cookiesHeader = cookies,
                userAgent = userAgent ?: tab?.webView?.settings?.userAgentString,
                referer = tab?.url?.takeIf { it.startsWith("http") }
            )
            FormatReviewSheet.newInstance(url, tab?.title, auth, autoProbe = true)
                .show(parentFragmentManager, "format_review")
        }
    }

    override fun onVideoOverlayClicked(tab: BrowserTab, mediaUrl: String, pageUrl: String, title: String) {
        if (!isAdded) return
        requireActivity().runOnUiThread {
            val ua = tab.webView.settings.userAgentString
            val items = app.detectedMediaStore.getItemsForTab(tab.id)
            val exact = items.firstOrNull { it.mediaUrl == mediaUrl }
                ?: items.firstOrNull { it.kind == "hls" || it.kind == "dash" }
                ?: items.firstOrNull { it.source == "page" }

            if (items.size > 1 && exact == null) {
                openExtensionPopup()
                return@runOnUiThread
            }

            if (exact != null) {
                val auth = app.detectedMediaStore.buildAuthInput(exact, ua)
                FormatReviewSheet.newInstance(exact.mediaUrl, exact.title, auth, autoProbe = true)
                    .show(parentFragmentManager, "overlay_format_review")
            } else {
                val targetUrl = mediaUrl.ifBlank { pageUrl }
                if (targetUrl.startsWith("http")) {
                    val cookies = runCatching { CookieManager.getInstance().getCookie(targetUrl) }.getOrNull()
                    val auth = AuthInput(
                        cookiesHeader = cookies,
                        userAgent = ua,
                        referer = pageUrl.takeIf { it.startsWith("http") }
                    )
                    FormatReviewSheet.newInstance(targetUrl, title, auth, autoProbe = true)
                        .show(parentFragmentManager, "overlay_format_review")
                } else {
                    openExtensionPopup()
                }
            }
        }
    }

    override fun onEnterFullscreen(view: View, callback: WebChromeClient.CustomViewCallback) {
        fullscreenView = view
        fullscreenCallback = callback
        fullscreenContainer.removeAllViews()
        fullscreenContainer.addView(view)
        fullscreenContainer.isVisible = true
    }

    override fun onExitFullscreen() {
        fullscreenContainer.removeAllViews()
        fullscreenContainer.isVisible = false
        fullscreenView = null
        fullscreenCallback = null
    }

    override fun onShowFileChooser(
        callback: ValueCallback<Array<Uri>>,
        params: WebChromeClient.FileChooserParams
    ): Boolean {
        pendingFileCallback?.onReceiveValue(null)
        pendingFileCallback = callback
        return runCatching {
            fileChooserLauncher.launch(params.createIntent())
            true
        }.getOrElse {
            pendingFileCallback = null
            false
        }
    }

    override fun onWebPermissionRequest(request: PermissionRequest) {
        if (!isAdded) {
            request.deny()
            return
        }
        requireActivity().runOnUiThread {
            val host = request.origin?.host ?: "This website"
            val names = request.resources.joinToString(", ") {
                it.substringAfterLast('.').replace('_', ' ').lowercase()
            }
            MaterialAlertDialogBuilder(requireContext())
                .setTitle("Allow $host?")
                .setMessage("This site is requesting access to: $names")
                .setPositiveButton("Allow") { _, _ -> request.grant(request.resources) }
                .setNegativeButton("Block") { _, _ -> request.deny() }
                .setOnCancelListener { request.deny() }
                .show()
        }
    }

    override fun onJsAlert(message: String, result: JsResult): Boolean {
        if (!isAdded) { result.cancel(); return true }
        MaterialAlertDialogBuilder(requireContext())
            .setMessage(message)
            .setPositiveButton("OK") { _, _ -> result.confirm() }
            .setOnCancelListener { result.cancel() }
            .show()
        return true
    }

    override fun onJsConfirm(message: String, result: JsResult): Boolean {
        if (!isAdded) { result.cancel(); return true }
        MaterialAlertDialogBuilder(requireContext())
            .setMessage(message)
            .setPositiveButton("OK") { _, _ -> result.confirm() }
            .setNegativeButton("Cancel") { _, _ -> result.cancel() }
            .setOnCancelListener { result.cancel() }
            .show()
        return true
    }

    override fun onJsPrompt(message: String, defaultValue: String?, result: JsPromptResult): Boolean {
        if (!isAdded) { result.cancel(); return true }
        val input = EditText(requireContext()).apply { setText(defaultValue.orEmpty()) }
        MaterialAlertDialogBuilder(requireContext())
            .setMessage(message)
            .setView(input)
            .setPositiveButton("OK") { _, _ -> result.confirm(input.text.toString()) }
            .setNegativeButton("Cancel") { _, _ -> result.cancel() }
            .setOnCancelListener { result.cancel() }
            .show()
        return true
    }

    override fun onSslError(handler: SslErrorHandler, error: SslError) {
        if (!isAdded) { handler.cancel(); return }
        requireActivity().runOnUiThread {
            val host = runCatching { URI(error.url).host }.getOrNull() ?: error.url.orEmpty()
            MaterialAlertDialogBuilder(requireContext())
                .setTitle("Your connection is not private")
                .setMessage("The security certificate for $host could not be verified.")
                .setPositiveButton("Back to safety") { _, _ -> handler.cancel() }
                .setNeutralButton("Proceed anyway") { _, _ -> handler.proceed() }
                .setOnCancelListener { handler.cancel() }
                .show()
        }
    }

    override fun getSearchEngine(): String = app.engineRepository.searchEngine
    override fun isInPageOverlayEnabled(): Boolean = app.engineRepository.inPageOverlayEnabled
    override fun isForceDarkWebPagesEnabled(): Boolean = app.engineRepository.forceDarkWebPages

    private fun focusOmnibox() {
        etAddress.requestFocus()
        showKeyboard(etAddress)
    }

    private fun closeOmniboxFocus() {
        llSuggestions.isVisible = false
        hideKeyboard(etAddress)
    }

    private fun shareActiveTab() {
        val tab = tabManager.activeTab() ?: return
        if (tab.url.startsWith("http")) {
            shareUrl(tab.url, tab.title)
        }
    }

    private fun shareUrl(url: String, title: String?) {
        val intent = Intent(Intent.ACTION_SEND).apply {
            type = "text/plain"
            putExtra(Intent.EXTRA_SUBJECT, title.orEmpty())
            putExtra(Intent.EXTRA_TEXT, url)
        }
        startActivity(Intent.createChooser(intent, "Share link"))
    }

    private fun copyText(label: String, text: String) {
        val cm = requireContext().getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
        cm.setPrimaryClip(ClipData.newPlainText(label, text))
    }

    private fun showKeyboard(view: View) {
        val imm = requireContext().getSystemService(Context.INPUT_METHOD_SERVICE) as? InputMethodManager
        imm?.showSoftInput(view, InputMethodManager.SHOW_IMPLICIT)
    }

    private fun hideKeyboard(view: View) {
        val imm = requireContext().getSystemService(Context.INPUT_METHOD_SERVICE) as? InputMethodManager
        imm?.hideSoftInputFromWindow(view.windowToken, 0)
        view.clearFocus()
    }

    override fun onDestroyView() {
        tabManager.destroyAll()
        super.onDestroyView()
    }
}
