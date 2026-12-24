package com.vidgrab.android.ui

import android.os.Bundle
import android.text.Editable
import android.text.TextWatcher
import android.view.LayoutInflater
import android.view.View
import android.view.ViewGroup
import android.widget.EditText
import android.widget.TextView
import android.widget.Toast
import androidx.core.content.ContextCompat
import androidx.core.view.isVisible
import androidx.fragment.app.Fragment
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.repeatOnLifecycle
import androidx.recyclerview.widget.DiffUtil
import androidx.recyclerview.widget.LinearLayoutManager
import androidx.recyclerview.widget.ListAdapter
import androidx.recyclerview.widget.RecyclerView
import com.google.android.material.button.MaterialButton
import com.google.android.material.chip.ChipGroup
import com.google.android.material.dialog.MaterialAlertDialogBuilder
import com.vidgrab.android.R
import com.vidgrab.android.VidGrabApp
import com.vidgrab.android.engine.DownloadJob
import com.vidgrab.android.engine.MediaExporter
import kotlinx.coroutines.launch

/**
 * Searchable, filterable download history with Open / Play, Share, Retry, non-destructive Delete,
 * and Clear History confirmation dialog (downloaded files on disk are always preserved).
 */
class HistoryFragment : Fragment() {
    private lateinit var app: VidGrabApp
    private lateinit var adapter: HistoryAdapter
    private var allHistory: List<DownloadJob> = emptyList()
    private var query: String = ""
    private var statusFilter: String = "all"

    override fun onCreateView(
        inflater: LayoutInflater,
        container: ViewGroup?,
        savedInstanceState: Bundle?
    ): View = inflater.inflate(R.layout.fragment_history, container, false)

    override fun onViewCreated(view: View, savedInstanceState: Bundle?) {
        super.onViewCreated(view, savedInstanceState)
        app = requireActivity().application as VidGrabApp
        val repo = app.engineRepository

        val etSearch = view.findViewById<EditText>(R.id.et_history_search)
        val chipGroup = view.findViewById<ChipGroup>(R.id.cg_history_filter)
        val btnClear = view.findViewById<MaterialButton>(R.id.btn_history_clear)
        val tvEmpty = view.findViewById<TextView>(R.id.tv_history_empty)
        val recycler = view.findViewById<RecyclerView>(R.id.rv_history_jobs)

        adapter = HistoryAdapter(
            onOpen = { job ->
                val intent = MediaExporter.buildOpenIntent(requireContext(), job.id, job.filePath)
                if (intent != null) {
                    runCatching { startActivity(intent) }.onFailure {
                        Toast.makeText(requireContext(), "No media player found for this file", Toast.LENGTH_SHORT).show()
                    }
                } else {
                    Toast.makeText(requireContext(), "File not available on device", Toast.LENGTH_SHORT).show()
                }
            },
            onShare = { job ->
                val intent = MediaExporter.buildShareIntent(requireContext(), job.id, job.filePath, job.title)
                if (intent != null) {
                    startActivity(intent)
                } else {
                    Toast.makeText(requireContext(), "File not available to share", Toast.LENGTH_SHORT).show()
                }
            },
            onRetry = { job ->
                viewLifecycleOwner.lifecycleScope.launch {
                    val action = if (job.status == "failed" || job.status == "cancelled") "retry" else ""
                    if (action.isNotEmpty()) {
                        repo.performJobAction(job, action).onFailure {
                            Toast.makeText(requireContext(), it.message, Toast.LENGTH_SHORT).show()
                        }
                    } else {
                        repo.enqueueDownload(job.url, title = job.title)
                            .onSuccess { Toast.makeText(requireContext(), "Re-queued download", Toast.LENGTH_SHORT).show() }
                            .onFailure { Toast.makeText(requireContext(), it.message, Toast.LENGTH_SHORT).show() }
                    }
                }
            },
            onDelete = { job ->
                viewLifecycleOwner.lifecycleScope.launch {
                    repo.performJobAction(job, "delete_history").onFailure {
                        Toast.makeText(requireContext(), it.message, Toast.LENGTH_SHORT).show()
                    }
                }
            }
        )

        recycler.layoutManager = LinearLayoutManager(requireContext())
        recycler.adapter = adapter

        fun applyFilter() {
            val filtered = allHistory.filter { job ->
                val matchesStatus = when (statusFilter) {
                    "complete" -> job.status == "complete"
                    "failed" -> job.status == "failed"
                    "cancelled" -> job.status == "cancelled"
                    else -> true
                }
                val matchesQuery = query.isBlank() ||
                    job.title.contains(query, ignoreCase = true) ||
                    job.url.contains(query, ignoreCase = true)
                matchesStatus && matchesQuery
            }
            tvEmpty.isVisible = filtered.isEmpty()
            recycler.isVisible = filtered.isNotEmpty()
            adapter.submitList(filtered)
        }

        etSearch.addTextChangedListener(object : TextWatcher {
            override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) {}
            override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) {
                query = s?.toString().orEmpty()
                applyFilter()
            }
            override fun afterTextChanged(s: Editable?) {}
        })

        chipGroup.setOnCheckedStateChangeListener { _, checkedIds ->
            statusFilter = when (checkedIds.firstOrNull()) {
                R.id.chip_hist_complete -> "complete"
                R.id.chip_hist_failed -> "failed"
                R.id.chip_hist_cancelled -> "cancelled"
                else -> "all"
            }
            applyFilter()
        }

        btnClear.setOnClickListener {
            MaterialAlertDialogBuilder(requireContext())
                .setTitle("Clear download history?")
                .setMessage("Removes finished, failed, and canceled entries from VidGrab. Saved media files in Downloads/VidGrab are kept untouched.")
                .setPositiveButton("Clear History") { _, _ ->
                    viewLifecycleOwner.lifecycleScope.launch {
                        repo.clearHistory()
                            .onSuccess { Toast.makeText(requireContext(), "History cleared", Toast.LENGTH_SHORT).show() }
                            .onFailure { Toast.makeText(requireContext(), it.message, Toast.LENGTH_SHORT).show() }
                    }
                }
                .setNegativeButton("Cancel", null)
                .show()
        }

        viewLifecycleOwner.lifecycleScope.launch {
            viewLifecycleOwner.repeatOnLifecycle(Lifecycle.State.STARTED) {
                repo.state.collect { st ->
                    allHistory = st.historyJobs
                    btnClear.isEnabled = allHistory.isNotEmpty()
                    applyFilter()
                }
            }
        }
    }

    private class HistoryAdapter(
        private val onOpen: (DownloadJob) -> Unit,
        private val onShare: (DownloadJob) -> Unit,
        private val onRetry: (DownloadJob) -> Unit,
        private val onDelete: (DownloadJob) -> Unit
    ) : ListAdapter<DownloadJob, HistoryAdapter.VH>(DIFF) {

        companion object {
            val DIFF = object : DiffUtil.ItemCallback<DownloadJob>() {
                override fun areItemsTheSame(a: DownloadJob, b: DownloadJob) = a.id == b.id
                override fun areContentsTheSame(a: DownloadJob, b: DownloadJob) = a == b
            }
        }

        class VH(v: View) : RecyclerView.ViewHolder(v) {
            val title: TextView = v.findViewById(R.id.tv_hist_title)
            val status: TextView = v.findViewById(R.id.tv_hist_status)
            val meta: TextView = v.findViewById(R.id.tv_hist_meta)
            val btnOpen: MaterialButton = v.findViewById(R.id.btn_hist_open)
            val btnShare: MaterialButton = v.findViewById(R.id.btn_hist_share)
            val btnRetry: MaterialButton = v.findViewById(R.id.btn_hist_retry)
            val btnDelete: MaterialButton = v.findViewById(R.id.btn_hist_delete)
        }

        override fun onCreateViewHolder(parent: ViewGroup, viewType: Int): VH {
            val v = LayoutInflater.from(parent.context).inflate(R.layout.item_history_job, parent, false)
            return VH(v)
        }

        override fun onBindViewHolder(holder: VH, position: Int) {
            val job = getItem(position)
            holder.title.text = job.title
            holder.status.text = FormatUtils.statusLabel(job.status)
            val colorRes = when (job.status) {
                "complete" -> R.color.vg_success
                "failed" -> R.color.vg_error
                else -> R.color.vg_text_muted
            }
            holder.status.setTextColor(ContextCompat.getColor(holder.itemView.context, colorRes))

            val metaLine = buildList {
                FormatUtils.formatBytes(job.fileSize).takeIf { it != "—" }?.let { add(it) }
                if (!job.exportedPath.isNullOrBlank()) add(job.exportedPath)
                else if (!job.errorMessage.isNullOrBlank()) add(job.errorMessage)
                else if (!job.filePath.isNullOrBlank()) add(job.filePath.substringAfterLast('/'))
            }.joinToString(" · ")
            holder.meta.text = metaLine.ifBlank { job.url.take(64) }

            val isDone = job.status == "complete" && (!job.filePath.isNullOrBlank() || !job.exportedPath.isNullOrBlank())
            holder.btnOpen.isVisible = isDone
            holder.btnShare.isVisible = isDone
            holder.btnRetry.text = if (job.status == "complete") "Again" else "Retry"

            holder.btnOpen.setOnClickListener { onOpen(job) }
            holder.btnShare.setOnClickListener { onShare(job) }
            holder.btnRetry.setOnClickListener { onRetry(job) }
            holder.btnDelete.setOnClickListener { onDelete(job) }
        }
    }
}
