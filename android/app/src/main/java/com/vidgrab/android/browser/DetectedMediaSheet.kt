package com.vidgrab.android.browser

import android.os.Bundle
import android.view.LayoutInflater
import android.view.View
import android.view.ViewGroup
import android.webkit.CookieManager
import android.widget.ImageButton
import android.widget.ProgressBar
import android.widget.TextView
import android.widget.Toast
import androidx.core.view.isVisible
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.repeatOnLifecycle
import androidx.recyclerview.widget.LinearLayoutManager
import androidx.recyclerview.widget.RecyclerView
import com.google.android.material.bottomsheet.BottomSheetDialogFragment
import com.google.android.material.button.MaterialButton
import com.vidgrab.android.MainActivity
import com.vidgrab.android.R
import com.vidgrab.android.VidGrabApp
import com.vidgrab.android.engine.AuthInput
import com.vidgrab.android.ui.FormatReviewSheet
import com.vidgrab.android.ui.FormatUtils
import kotlinx.coroutines.launch
import java.net.URI

/**
 * Chrome-Extension-style VidGrab Popup Sheet:
 *  - Live reactive list of media streams sniffed on the current tab (HLS/DASH/MP4/YouTube/Bearer).
 *  - Live active downloads mini-strip.
 *  - 1-tap Probe Current Page, Rescan, Downloads Queue, History & Extension Tools shortcuts.
 */
class DetectedMediaSheet : BottomSheetDialogFragment() {
    companion object {
        private const val ARG_TAB_ID = "tab_id"
        private const val ARG_USER_AGENT = "user_agent"
        private const val ARG_PAGE_URL = "page_url"
        private const val ARG_PAGE_TITLE = "page_title"

        fun newInstance(
            tabId: String,
            userAgent: String?,
            pageUrl: String? = null,
            pageTitle: String? = null,
            onRescanRequested: (() -> Unit)? = null
        ): DetectedMediaSheet {
            return DetectedMediaSheet().apply {
                arguments = Bundle().apply {
                    putString(ARG_TAB_ID, tabId)
                    putString(ARG_USER_AGENT, userAgent)
                    putString(ARG_PAGE_URL, pageUrl.orEmpty())
                    putString(ARG_PAGE_TITLE, pageTitle.orEmpty())
                }
                rescanCallback = onRescanRequested
            }
        }
    }

    private var rescanCallback: (() -> Unit)? = null

    override fun onCreateView(
        inflater: LayoutInflater,
        container: ViewGroup?,
        savedInstanceState: Bundle?
    ): View = inflater.inflate(R.layout.sheet_detected_media, container, false)

    override fun onViewCreated(view: View, savedInstanceState: Bundle?) {
        super.onViewCreated(view, savedInstanceState)
        val app = requireActivity().application as VidGrabApp
        val tabId = arguments?.getString(ARG_TAB_ID).orEmpty()
        val userAgent = arguments?.getString(ARG_USER_AGENT)
        val pageUrl = arguments?.getString(ARG_PAGE_URL).orEmpty()
        val pageTitle = arguments?.getString(ARG_PAGE_TITLE).orEmpty()

        val subtitle = view.findViewById<TextView>(R.id.tv_detected_subtitle)
        val emptyView = view.findViewById<TextView>(R.id.tv_detected_empty)
        val recycler = view.findViewById<RecyclerView>(R.id.rv_detected_items)
        val btnRescan = view.findViewById<ImageButton>(R.id.btn_ext_rescan)
        val btnTools = view.findViewById<ImageButton>(R.id.btn_ext_tools)
        val btnProbePage = view.findViewById<MaterialButton>(R.id.btn_ext_probe_page)

        val activeStrip = view.findViewById<View>(R.id.ll_ext_active_strip)
        val tvActiveTitle = view.findViewById<TextView>(R.id.tv_ext_active_title)
        val pbActive = view.findViewById<ProgressBar>(R.id.pb_ext_active)
        val btnViewActive = view.findViewById<MaterialButton>(R.id.btn_ext_view_active)

        val btnOpenDownloads = view.findViewById<MaterialButton>(R.id.btn_ext_open_downloads)
        val btnOpenHistory = view.findViewById<MaterialButton>(R.id.btn_ext_open_history)
        val btnOpenSettings = view.findViewById<MaterialButton>(R.id.btn_ext_open_settings)

        recycler.layoutManager = LinearLayoutManager(requireContext())

        fun bindDetectedList(items: List<DetectedMediaItem>) {
            subtitle.text = if (items.isEmpty()) {
                if (pageUrl.startsWith("http")) "Watching ${runCatching { URI(pageUrl).host }.getOrNull() ?: "tab"} for streams"
                else "Browse any site to sniff video & audio streams"
            } else {
                val authNote = if (items.any { it.hasAuthHeaders }) " · Auth headers captured" else " · Cookies auto-attached"
                "${items.size} stream(s) on this tab$authNote"
            }

            emptyView.isVisible = items.isEmpty()
            recycler.isVisible = items.isNotEmpty()
            btnProbePage.isVisible = pageUrl.startsWith("http") && items.none { it.mediaUrl == pageUrl }

            recycler.adapter = DetectedAdapter(
                items = items,
                onInspect = { item ->
                    val auth = app.detectedMediaStore.buildAuthInput(item, userAgent)
                    dismiss()
                    FormatReviewSheet.newInstance(
                        url = item.mediaUrl,
                        suggestedTitle = item.title,
                        auth = auth,
                        autoProbe = true
                    ).show(parentFragmentManager, "format_review")
                },
                onQuickDownload = { item ->
                    val auth = app.detectedMediaStore.buildAuthInput(item, userAgent)
                    dismiss()
                    FormatReviewSheet.newInstance(
                        url = item.mediaUrl,
                        suggestedTitle = item.title,
                        auth = auth,
                        autoProbe = false
                    ).show(parentFragmentManager, "format_review")
                }
            )
        }

        bindDetectedList(app.detectedMediaStore.getItemsForTab(tabId))

        btnRescan.setOnClickListener {
            rescanCallback?.invoke()
            Toast.makeText(requireContext(), "Rescanning page for streams…", Toast.LENGTH_SHORT).show()
        }

        btnProbePage.setOnClickListener {
            if (!pageUrl.startsWith("http")) return@setOnClickListener
            val cookies = runCatching { CookieManager.getInstance().getCookie(pageUrl) }.getOrNull()
            val auth = AuthInput(
                cookiesHeader = cookies,
                userAgent = userAgent,
                referer = pageUrl
            )
            dismiss()
            FormatReviewSheet.newInstance(pageUrl, pageTitle, auth, autoProbe = true)
                .show(parentFragmentManager, "format_review")
        }

        val openWorkspaceTab: (String) -> Unit = { tabKey ->
            dismiss()
            (activity as? MainActivity)?.openTab(tabKey)
        }
        btnTools.setOnClickListener { openWorkspaceTab(MainActivity.TAB_TOOLS) }
        btnViewActive.setOnClickListener { openWorkspaceTab(MainActivity.TAB_QUEUE) }
        btnOpenDownloads.setOnClickListener { openWorkspaceTab(MainActivity.TAB_QUEUE) }
        btnOpenHistory.setOnClickListener { openWorkspaceTab(MainActivity.TAB_HISTORY) }
        btnOpenSettings.setOnClickListener { openWorkspaceTab(MainActivity.TAB_TOOLS) }

        viewLifecycleOwner.lifecycleScope.launch {
            viewLifecycleOwner.repeatOnLifecycle(Lifecycle.State.STARTED) {
                launch {
                    app.detectedMediaStore.activeItems.collect {
                        bindDetectedList(app.detectedMediaStore.getItemsForTab(tabId))
                    }
                }
                launch {
                    app.engineRepository.state.collect { st ->
                        val active = st.activeJobs
                        btnOpenDownloads.text = if (active.isNotEmpty()) "Downloads (${active.size})" else "Downloads"
                        activeStrip.isVisible = active.isNotEmpty()
                        if (active.isNotEmpty()) {
                            val primary = active.firstOrNull { it.status == "downloading" || it.status == "postprocessing" } ?: active.first()
                            val pct = primary.progress.toInt().coerceIn(0, 100)
                            val speed = if (primary.speed > 0.0) " · ${FormatUtils.formatSpeed(primary.speed)}" else ""
                            tvActiveTitle.text = "${primary.title} ($pct%$speed)"
                            pbActive.isIndeterminate = primary.status in setOf("probing", "postprocessing") || pct == 0
                            pbActive.progress = pct
                        }
                    }
                }
            }
        }
    }

    private class DetectedAdapter(
        private val items: List<DetectedMediaItem>,
        private val onInspect: (DetectedMediaItem) -> Unit,
        private val onQuickDownload: (DetectedMediaItem) -> Unit
    ) : RecyclerView.Adapter<DetectedAdapter.VH>() {

        class VH(v: View) : RecyclerView.ViewHolder(v) {
            val badgeKind: TextView = v.findViewById(R.id.tv_kind_badge)
            val badgeAuth: TextView = v.findViewById(R.id.tv_auth_badge)
            val title: TextView = v.findViewById(R.id.tv_item_title)
            val host: TextView = v.findViewById(R.id.tv_item_host)
            val btnInspect: MaterialButton = v.findViewById(R.id.btn_item_inspect)
            val btnDownload: MaterialButton = v.findViewById(R.id.btn_item_download)
        }

        override fun onCreateViewHolder(parent: ViewGroup, viewType: Int): VH {
            val v = LayoutInflater.from(parent.context)
                .inflate(R.layout.item_detected_media, parent, false)
            return VH(v)
        }

        override fun getItemCount(): Int = items.size

        override fun onBindViewHolder(holder: VH, position: Int) {
            val item = items[position]
            holder.badgeKind.text = item.kind.uppercase()
            holder.badgeAuth.isVisible = item.hasAuthHeaders
            holder.title.text = item.title
            val hostStr = runCatching { URI(item.mediaUrl).host }.getOrNull().orEmpty()
            holder.host.text = if (hostStr.isNotBlank()) "$hostStr · ${item.mediaUrl.take(72)}" else item.mediaUrl.take(80)
            holder.btnInspect.setOnClickListener { onInspect(item) }
            holder.btnDownload.setOnClickListener { onQuickDownload(item) }
        }
    }
}
