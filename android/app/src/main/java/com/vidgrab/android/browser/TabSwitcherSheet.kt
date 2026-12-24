package com.vidgrab.android.browser

import android.os.Bundle
import android.view.LayoutInflater
import android.view.View
import android.view.ViewGroup
import android.widget.ImageButton
import android.widget.ImageView
import android.widget.TextView
import androidx.core.view.isVisible
import androidx.recyclerview.widget.GridLayoutManager
import androidx.recyclerview.widget.RecyclerView
import com.google.android.material.bottomsheet.BottomSheetDialogFragment
import com.google.android.material.button.MaterialButton
import com.vidgrab.android.R
import java.net.URI

/**
 * Chrome-style 2-column visual Tab Switcher sheet with favicons, active highlight,
 * Incognito badges, + New Tab, + Incognito, per-tab Close, and Close All.
 */
class TabSwitcherSheet : BottomSheetDialogFragment() {
    interface Host {
        fun getBrowserTabs(): List<BrowserTab>
        fun getActiveBrowserTabId(): String?
        fun getMediaCountForTab(tabId: String): Int
        fun onSelectBrowserTab(index: Int)
        fun onCloseBrowserTab(index: Int)
        fun onCreateNewBrowserTab(incognito: Boolean)
        fun onCloseAllBrowserTabs()
    }

    private var host: Host? = null
    private lateinit var tvHeader: TextView
    private lateinit var recycler: RecyclerView

    fun attachHost(host: Host): TabSwitcherSheet {
        this.host = host
        return this
    }

    override fun onCreateView(
        inflater: LayoutInflater,
        container: ViewGroup?,
        savedInstanceState: Bundle?
    ): View = inflater.inflate(R.layout.sheet_tab_switcher, container, false)

    override fun onViewCreated(view: View, savedInstanceState: Bundle?) {
        super.onViewCreated(view, savedInstanceState)
        val h = host ?: run { dismiss(); return }

        tvHeader = view.findViewById(R.id.tv_tabs_header)
        recycler = view.findViewById(R.id.rv_tabs_grid)
        recycler.layoutManager = GridLayoutManager(requireContext(), 2)

        view.findViewById<MaterialButton>(R.id.btn_tabs_new).setOnClickListener {
            h.onCreateNewBrowserTab(incognito = false)
            dismiss()
        }
        view.findViewById<MaterialButton>(R.id.btn_tabs_incognito).setOnClickListener {
            h.onCreateNewBrowserTab(incognito = true)
            dismiss()
        }
        view.findViewById<MaterialButton>(R.id.btn_tabs_close_all).setOnClickListener {
            h.onCloseAllBrowserTabs()
            dismiss()
        }

        render(h)
    }

    private fun render(h: Host) {
        val tabs = h.getBrowserTabs()
        val activeId = h.getActiveBrowserTabId()
        tvHeader.text = "Tabs (${tabs.size})"
        recycler.adapter = TabCardAdapter(
            tabs = tabs,
            activeId = activeId,
            mediaCountProvider = { h.getMediaCountForTab(it) },
            onSelect = { idx ->
                h.onSelectBrowserTab(idx)
                dismiss()
            },
            onClose = { idx ->
                h.onCloseBrowserTab(idx)
                render(h)
            }
        )
    }

    private class TabCardAdapter(
        private val tabs: List<BrowserTab>,
        private val activeId: String?,
        private val mediaCountProvider: (String) -> Int,
        private val onSelect: (Int) -> Unit,
        private val onClose: (Int) -> Unit
    ) : RecyclerView.Adapter<TabCardAdapter.VH>() {

        class VH(v: View) : RecyclerView.ViewHolder(v) {
            val root: View = v.findViewById(R.id.ll_tab_card_root)
            val favicon: ImageView = v.findViewById(R.id.iv_tab_favicon)
            val title: TextView = v.findViewById(R.id.tv_tab_title)
            val host: TextView = v.findViewById(R.id.tv_tab_host)
            val flags: TextView = v.findViewById(R.id.tv_tab_flags)
            val close: ImageButton = v.findViewById(R.id.btn_tab_close)
        }

        override fun onCreateViewHolder(parent: ViewGroup, viewType: Int): VH {
            val v = LayoutInflater.from(parent.context).inflate(R.layout.item_tab_card, parent, false)
            return VH(v)
        }

        override fun getItemCount(): Int = tabs.size

        override fun onBindViewHolder(holder: VH, position: Int) {
            val tab = tabs[position]
            val isActive = tab.id == activeId
            holder.root.setBackgroundResource(
                if (isActive) R.drawable.bg_tab_card_active else R.drawable.bg_tab_card
            )

            if (tab.isIncognito) {
                holder.favicon.setImageResource(R.drawable.ic_incognito_24)
            } else if (tab.favicon != null) {
                holder.favicon.setImageBitmap(tab.favicon)
            } else {
                holder.favicon.setImageResource(R.drawable.ic_globe_24)
            }

            holder.title.text = tab.title.ifBlank { if (tab.isIncognito) "Incognito tab" else "New tab" }
            val hostLabel = if (tab.url.startsWith("http")) {
                runCatching { URI(tab.url).host }.getOrNull()?.removePrefix("www.") ?: tab.url
            } else {
                "Start page"
            }
            holder.host.text = hostLabel

            val mediaCount = mediaCountProvider(tab.id)
            val badges = buildList {
                if (tab.isIncognito) add("INCOGNITO")
                if (tab.desktopMode) add("DESKTOP")
                if (mediaCount > 0) add("$mediaCount MEDIA")
            }
            holder.flags.isVisible = badges.isNotEmpty()
            holder.flags.text = badges.joinToString(" · ")

            holder.root.setOnClickListener { onSelect(position) }
            holder.close.setOnClickListener { onClose(position) }
        }
    }
}
