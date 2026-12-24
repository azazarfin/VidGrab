package com.vidgrab.android

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.view.View
import android.widget.ImageButton
import android.widget.TextView
import androidx.activity.OnBackPressedCallback
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AppCompatActivity
import androidx.core.content.ContextCompat
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.isVisible
import androidx.fragment.app.Fragment
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.repeatOnLifecycle
import com.google.android.material.snackbar.Snackbar
import com.google.android.material.tabs.TabLayout
import com.vidgrab.android.browser.BrowserFragment
import com.vidgrab.android.ui.FormatReviewSheet
import com.vidgrab.android.ui.HistoryFragment
import com.vidgrab.android.ui.QueueFragment
import com.vidgrab.android.ui.ToolsSettingsFragment
import kotlinx.coroutines.launch

/**
 * Browser-first Chrome-style shell hosting full-viewport live Chromium tabs, with a slide-over
 * VidGrab Downloads & Extension Tools workspace (Active Queue, History, Dependencies & Settings).
 */
class MainActivity : AppCompatActivity() {
    companion object {
        const val EXTRA_OPEN_TAB = "open_tab"
        const val EXTRA_OPEN_BROWSER_URL = "open_browser_url"
        const val TAB_BROWSER = "browser"
        const val TAB_QUEUE = "queue"
        const val TAB_HISTORY = "history"
        const val TAB_TOOLS = "tools"
    }

    private lateinit var rootContainer: View
    private lateinit var workspaceContainer: View
    private lateinit var workspaceTabs: TabLayout
    private lateinit var workspaceTitle: TextView

    private lateinit var browserFragment: BrowserFragment
    private lateinit var queueFragment: QueueFragment
    private lateinit var historyFragment: HistoryFragment
    private lateinit var toolsFragment: ToolsSettingsFragment
    private var activeWorkspaceFragment: Fragment? = null
    private var suppressTabCallback = false

    private val notifPermLauncher = registerForActivityResult(
        ActivityResultContracts.RequestPermission()
    ) { /* Notification permission is optional; downloads continue either way. */ }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContentView(R.layout.activity_main)

        WindowCompat.getInsetsController(window, window.decorView).apply {
            isAppearanceLightStatusBars = false
            isAppearanceLightNavigationBars = false
        }

        rootContainer = findViewById(R.id.root_main_container)
        workspaceContainer = findViewById(R.id.downloader_workspace_container)
        workspaceTabs = findViewById(R.id.workspace_tabs)
        workspaceTitle = findViewById(R.id.tv_workspace_title)

        ViewCompat.setOnApplyWindowInsetsListener(rootContainer) { view, insets ->
            val sysBars = insets.getInsets(WindowInsetsCompat.Type.systemBars())
            val ime = insets.getInsets(WindowInsetsCompat.Type.ime())
            val bottomPad = maxOf(sysBars.bottom, ime.bottom)
            view.setPadding(sysBars.left, sysBars.top, sysBars.right, bottomPad)
            WindowInsetsCompat.CONSUMED
        }

        setupFragments(savedInstanceState)
        setupWorkspaceHeader()
        setupBackNavigation()
        observeActiveBadges()
        requestNotificationPermissionIfNeeded()

        handleIncomingIntent(intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        handleIncomingIntent(intent)
    }

    private fun setupFragments(savedInstanceState: Bundle?) {
        val fm = supportFragmentManager
        if (savedInstanceState == null) {
            browserFragment = BrowserFragment()
            queueFragment = QueueFragment()
            historyFragment = HistoryFragment()
            toolsFragment = ToolsSettingsFragment()

            fm.beginTransaction()
                .add(R.id.browser_host_container, browserFragment, TAB_BROWSER)
                .add(R.id.workspace_fragment_container, toolsFragment, TAB_TOOLS).hide(toolsFragment)
                .add(R.id.workspace_fragment_container, historyFragment, TAB_HISTORY).hide(historyFragment)
                .add(R.id.workspace_fragment_container, queueFragment, TAB_QUEUE)
                .commit()
            activeWorkspaceFragment = queueFragment
        } else {
            browserFragment = fm.findFragmentByTag(TAB_BROWSER) as? BrowserFragment ?: BrowserFragment()
            queueFragment = fm.findFragmentByTag(TAB_QUEUE) as? QueueFragment ?: QueueFragment()
            historyFragment = fm.findFragmentByTag(TAB_HISTORY) as? HistoryFragment ?: HistoryFragment()
            toolsFragment = fm.findFragmentByTag(TAB_TOOLS) as? ToolsSettingsFragment ?: ToolsSettingsFragment()
            activeWorkspaceFragment = listOf(queueFragment, historyFragment, toolsFragment)
                .firstOrNull { !it.isHidden } ?: queueFragment
        }
    }

    private fun setupWorkspaceHeader() {
        findViewById<ImageButton>(R.id.btn_workspace_back).setOnClickListener {
            closeWorkspaceToBrowser()
        }

        workspaceTabs.addTab(workspaceTabs.newTab().setText("Active"))
        workspaceTabs.addTab(workspaceTabs.newTab().setText("History"))
        workspaceTabs.addTab(workspaceTabs.newTab().setText("Tools & Settings"))

        workspaceTabs.addOnTabSelectedListener(object : TabLayout.OnTabSelectedListener {
            override fun onTabSelected(tab: TabLayout.Tab) {
                if (suppressTabCallback) return
                when (tab.position) {
                    0 -> showWorkspaceFragment(queueFragment, "VidGrab Downloads")
                    1 -> showWorkspaceFragment(historyFragment, "Download History")
                    2 -> showWorkspaceFragment(toolsFragment, "Extension & Tools")
                }
            }

            override fun onTabUnselected(tab: TabLayout.Tab) {}
            override fun onTabReselected(tab: TabLayout.Tab) {}
        })
    }

    fun isWorkspaceOpen(): Boolean = workspaceContainer.isVisible

    fun closeWorkspaceToBrowser() {
        workspaceContainer.isVisible = false
        if (browserFragment.isAdded) {
            browserFragment.onBrowserSettingsUpdated()
        }
    }

    fun openTab(tabKey: String) {
        if (tabKey == TAB_BROWSER) {
            closeWorkspaceToBrowser()
            return
        }
        workspaceContainer.isVisible = true
        val (pos, frag, title) = when (tabKey) {
            TAB_HISTORY -> Triple(1, historyFragment, "Download History")
            TAB_TOOLS -> Triple(2, toolsFragment, "Extension & Tools")
            else -> Triple(0, queueFragment, "VidGrab Downloads")
        }
        suppressTabCallback = true
        workspaceTabs.getTabAt(pos)?.select()
        suppressTabCallback = false
        showWorkspaceFragment(frag, title)
    }

    fun notifyDownloadQueued(title: String?) {
        if (isWorkspaceOpen()) return
        val label = if (!title.isNullOrBlank()) "Downloading ${title.take(32)}" else "Download started"
        Snackbar.make(rootContainer, label, Snackbar.LENGTH_LONG)
            .setBackgroundTint(ContextCompat.getColor(this, R.color.chrome_menu_surface))
            .setTextColor(ContextCompat.getColor(this, R.color.chrome_text_primary))
            .setActionTextColor(ContextCompat.getColor(this, R.color.chrome_blue))
            .setAction("View") { openTab(TAB_QUEUE) }
            .show()
    }

    fun notifyBrowserSettingsChanged() {
        if (browserFragment.isAdded) {
            browserFragment.onBrowserSettingsUpdated()
        }
    }

    private fun showWorkspaceFragment(target: Fragment, title: String) {
        workspaceTitle.text = title
        if (activeWorkspaceFragment === target) return
        val tx = supportFragmentManager.beginTransaction()
        activeWorkspaceFragment?.let { tx.hide(it) }
        tx.show(target).commit()
        activeWorkspaceFragment = target
    }

    private fun setupBackNavigation() {
        onBackPressedDispatcher.addCallback(this, object : OnBackPressedCallback(true) {
            override fun handleOnBackPressed() {
                if (workspaceContainer.isVisible) {
                    closeWorkspaceToBrowser()
                    return
                }
                if (browserFragment.isAdded && browserFragment.handleBackPressed()) {
                    return
                }
                isEnabled = false
                onBackPressedDispatcher.onBackPressed()
            }
        })
    }

    private fun observeActiveBadges() {
        val app = application as VidGrabApp
        lifecycleScope.launch {
            repeatOnLifecycle(Lifecycle.State.STARTED) {
                app.engineRepository.state.collect { st ->
                    val activeCount = st.activeJobs.size
                    workspaceTabs.getTabAt(0)?.text = if (activeCount > 0) "Active ($activeCount)" else "Active"
                }
            }
        }
    }

    private fun handleIncomingIntent(intent: Intent?) {
        if (intent == null) return
        val openTabExtra = intent.getStringExtra(EXTRA_OPEN_TAB)
        if (!openTabExtra.isNullOrBlank()) {
            openTab(openTabExtra)
        }
        val openBrowserUrl = intent.getStringExtra(EXTRA_OPEN_BROWSER_URL)
        if (!openBrowserUrl.isNullOrBlank() && openBrowserUrl.startsWith("http")) {
            closeWorkspaceToBrowser()
            window.decorView.post {
                if (browserFragment.isAdded) {
                    browserFragment.openUrlInBrowser(openBrowserUrl)
                }
            }
        }
        if (intent.action == Intent.ACTION_VIEW) {
            val viewUrl = intent.dataString
            if (!viewUrl.isNullOrBlank() && (viewUrl.startsWith("http://") || viewUrl.startsWith("https://"))) {
                closeWorkspaceToBrowser()
                window.decorView.post {
                    if (browserFragment.isAdded) {
                        browserFragment.openUrlInBrowser(viewUrl)
                    }
                }
            }
        }
        if (intent.action == Intent.ACTION_SEND && intent.type == "text/plain") {
            val sharedText = intent.getStringExtra(Intent.EXTRA_TEXT).orEmpty()
            val urlMatch = Regex("""https?://[^\s<>"']+""").find(sharedText)?.value
            if (!urlMatch.isNullOrBlank()) {
                openTab(TAB_QUEUE)
                FormatReviewSheet.newInstance(urlMatch, autoProbe = true)
                    .show(supportFragmentManager, "shared_format_review")
            }
        }
    }

    private fun requestNotificationPermissionIfNeeded() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            if (ContextCompat.checkSelfPermission(this, Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
                notifPermLauncher.launch(Manifest.permission.POST_NOTIFICATIONS)
            }
        }
    }
}
