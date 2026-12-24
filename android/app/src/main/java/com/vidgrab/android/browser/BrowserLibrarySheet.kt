package com.vidgrab.android.browser

import android.os.Bundle
import android.text.Editable
import android.text.TextWatcher
import android.view.LayoutInflater
import android.view.View
import android.view.ViewGroup
import android.widget.EditText
import android.widget.ImageButton
import android.widget.ImageView
import android.widget.TextView
import android.widget.Toast
import androidx.core.view.isVisible
import androidx.recyclerview.widget.LinearLayoutManager
import androidx.recyclerview.widget.RecyclerView
import com.google.android.material.bottomsheet.BottomSheetDialogFragment
import com.google.android.material.button.MaterialButton
import com.google.android.material.tabs.TabLayout
import com.vidgrab.android.R
import com.vidgrab.android.VidGrabApp

/**
 * Chrome-style Bookmarks & Browsing History bottom sheet with instant search,
 * open-in-current-tab / open-in-new-tab, and clear history.
 */
class BrowserLibrarySheet : BottomSheetDialogFragment() {
    companion object {
        private const val ARG_MODE = "mode"
        const val MODE_BOOKMARKS = "bookmarks"
        const val MODE_HISTORY = "history"

        fun newInstance(mode: String, onOpenUrl: (String, Boolean) -> Unit): BrowserLibrarySheet {
            return BrowserLibrarySheet().apply {
                arguments = Bundle().apply { putString(ARG_MODE, mode) }
                openUrlCallback = onOpenUrl
            }
        }
    }

    private var openUrlCallback: ((String, Boolean) -> Unit)? = null
    private var currentMode: String = MODE_BOOKMARKS
    private var query: String = ""

    private lateinit var tvTitle: TextView
    private lateinit var btnClear: MaterialButton
    private lateinit var tvEmpty: TextView
    private lateinit var recycler: RecyclerView

    override fun onCreateView(
        inflater: LayoutInflater,
        container: ViewGroup?,
        savedInstanceState: Bundle?
    ): View = inflater.inflate(R.layout.sheet_browser_library, container, false)

    override fun onViewCreated(view: View, savedInstanceState: Bundle?) {
        super.onViewCreated(view, savedInstanceState)
        val app = requireActivity().application as VidGrabApp
        val store = app.browserDataStore
        currentMode = arguments?.getString(ARG_MODE) ?: MODE_BOOKMARKS

        tvTitle = view.findViewById(R.id.tv_library_title)
        btnClear = view.findViewById(R.id.btn_library_clear)
        tvEmpty = view.findViewById(R.id.tv_library_empty)
        recycler = view.findViewById(R.id.rv_library_list)
        val tabLayout = view.findViewById<TabLayout>(R.id.tl_library_mode)
        val etSearch = view.findViewById<EditText>(R.id.et_library_search)

        recycler.layoutManager = LinearLayoutManager(requireContext())

        tabLayout.addTab(tabLayout.newTab().setText("Bookmarks"))
        tabLayout.addTab(tabLayout.newTab().setText("History"))
        tabLayout.getTabAt(if (currentMode == MODE_HISTORY) 1 else 0)?.select()

        fun refresh() {
            val isHistory = currentMode == MODE_HISTORY
            tvTitle.text = if (isHistory) "Browsing history" else "Bookmarks"
            btnClear.isVisible = isHistory

            val rows: List<Pair<String, String>> = if (isHistory) {
                store.getHistory().map { it.title to it.url }
            } else {
                store.getBookmarks().map { it.title to it.url }
            }.filter { (title, url) ->
                query.isBlank() || title.contains(query, ignoreCase = true) || url.contains(query, ignoreCase = true)
            }

            tvEmpty.isVisible = rows.isEmpty()
            tvEmpty.text = if (isHistory) "No browsing history yet." else "No bookmarks saved yet. Tap the star in Chrome menu to save any page."
            recycler.isVisible = rows.isNotEmpty()
            recycler.adapter = LibraryAdapter(
                items = rows,
                isHistory = isHistory,
                onClick = { url ->
                    openUrlCallback?.invoke(url, false)
                    dismiss()
                },
                onLongClick = { url ->
                    openUrlCallback?.invoke(url, true)
                    Toast.makeText(requireContext(), "Opened in new tab", Toast.LENGTH_SHORT).show()
                    dismiss()
                },
                onDelete = { url ->
                    if (isHistory) store.removeHistoryEntry(url) else store.removeBookmark(url)
                    refresh()
                }
            )
        }

        tabLayout.addOnTabSelectedListener(object : TabLayout.OnTabSelectedListener {
            override fun onTabSelected(tab: TabLayout.Tab) {
                currentMode = if (tab.position == 1) MODE_HISTORY else MODE_BOOKMARKS
                refresh()
            }
            override fun onTabUnselected(tab: TabLayout.Tab) {}
            override fun onTabReselected(tab: TabLayout.Tab) {}
        })

        etSearch.addTextChangedListener(object : TextWatcher {
            override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) {}
            override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) {
                query = s?.toString().orEmpty()
                refresh()
            }
            override fun afterTextChanged(s: Editable?) {}
        })

        btnClear.setOnClickListener {
            store.clearHistory()
            Toast.makeText(requireContext(), "Browsing history cleared", Toast.LENGTH_SHORT).show()
            refresh()
        }

        refresh()
    }

    private class LibraryAdapter(
        private val items: List<Pair<String, String>>,
        private val isHistory: Boolean,
        private val onClick: (String) -> Unit,
        private val onLongClick: (String) -> Unit,
        private val onDelete: (String) -> Unit
    ) : RecyclerView.Adapter<LibraryAdapter.VH>() {

        class VH(v: View) : RecyclerView.ViewHolder(v) {
            val icon: ImageView = v.findViewById(R.id.iv_lib_icon)
            val title: TextView = v.findViewById(R.id.tv_lib_title)
            val url: TextView = v.findViewById(R.id.tv_lib_url)
            val delete: ImageButton = v.findViewById(R.id.btn_lib_delete)
        }

        override fun onCreateViewHolder(parent: ViewGroup, viewType: Int): VH {
            val v = LayoutInflater.from(parent.context).inflate(R.layout.item_library_row, parent, false)
            return VH(v)
        }

        override fun getItemCount(): Int = items.size

        override fun onBindViewHolder(holder: VH, position: Int) {
            val (title, url) = items[position]
            holder.icon.setImageResource(if (isHistory) R.drawable.ic_history_24 else R.drawable.ic_bookmark_24)
            holder.title.text = title
            holder.url.text = url
            holder.itemView.setOnClickListener { onClick(url) }
            holder.itemView.setOnLongClickListener { onLongClick(url); true }
            holder.delete.setOnClickListener { onDelete(url) }
        }
    }
}
