package com.vidgrab.android.ui

import android.content.ClipboardManager
import android.content.Context
import android.os.Bundle
import android.view.LayoutInflater
import android.view.View
import android.view.ViewGroup
import android.widget.EditText
import android.widget.ProgressBar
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
import com.vidgrab.android.R
import com.vidgrab.android.VidGrabApp
import com.vidgrab.android.engine.AuthInput
import com.vidgrab.android.engine.DownloadJob
import com.vidgrab.android.engine.VidGrabEngineBridge
import kotlinx.coroutines.launch

/**
 * Operate-mode Download Queue + Quick Add URL / Paste cURL / Inspect Formats surface.
 */
class QueueFragment : Fragment() {
    private lateinit var app: VidGrabApp
    private lateinit var adapter: QueueAdapter

    override fun onCreateView(
        inflater: LayoutInflater,
        container: ViewGroup?,
        savedInstanceState: Bundle?
    ): View = inflater.inflate(R.layout.fragment_queue, container, false)

    override fun onViewCreated(view: View, savedInstanceState: Bundle?) {
        super.onViewCreated(view, savedInstanceState)
        app = requireActivity().application as VidGrabApp
        val repo = app.engineRepository

        val etInput = view.findViewById<EditText>(R.id.et_queue_url_input)
        val btnPaste = view.findViewById<MaterialButton>(R.id.btn_queue_paste)
        val btnInspect = view.findViewById<MaterialButton>(R.id.btn_queue_inspect)
        val btnDownload = view.findViewById<MaterialButton>(R.id.btn_queue_download)
        val tvSummary = view.findViewById<TextView>(R.id.tv_queue_summary)
        val tvEngineBanner = view.findViewById<TextView>(R.id.tv_queue_engine_banner)
        val tvEmpty = view.findViewById<TextView>(R.id.tv_queue_empty)
        val recycler = view.findViewById<RecyclerView>(R.id.rv_queue_jobs)

        adapter = QueueAdapter(
            onPauseResume = { job ->
                val action = if (job.status == "paused" || job.status == "waiting_for_auth") "resume" else "pause"
                viewLifecycleOwner.lifecycleScope.launch {
                    repo.performJobAction(job, action).onFailure {
                        Toast.makeText(requireContext(), it.message, Toast.LENGTH_SHORT).show()
                    }
                }
            },
            onCancel = { job ->
                viewLifecycleOwner.lifecycleScope.launch {
                    repo.performJobAction(job, "cancel").onFailure {
                        Toast.makeText(requireContext(), it.message, Toast.LENGTH_SHORT).show()
                    }
                }
            }
        )

        recycler.layoutManager = LinearLayoutManager(requireContext())
        recycler.itemAnimator = null
        recycler.adapter = adapter

        btnPaste.setOnClickListener {
            val cm = requireContext().getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
            val clip = cm.primaryClip?.getItemAt(0)?.coerceToText(requireContext())?.toString().orEmpty()
            if (clip.isNotBlank()) {
                etInput.setText(clip.trim())
            } else {
                Toast.makeText(requireContext(), "Clipboard is empty", Toast.LENGTH_SHORT).show()
            }
        }

        fun parseInputOrCurl(raw: String): Pair<String, AuthInput?>? {
            val trimmed = raw.trim()
            if (trimmed.isEmpty()) return null
            if (trimmed.startsWith("curl ", ignoreCase = true) || trimmed.startsWith("fetch(", ignoreCase = true)) {
                val parsed = VidGrabEngineBridge.parseCurl(trimmed)
                if (parsed != null) {
                    val url = parsed.optString("url")
                    val headersObj = parsed.optJSONObject("headers")
                    val extra = LinkedHashMap<String, String>()
                    var origin: String? = null
                    if (headersObj != null) {
                        val keys = headersObj.keys()
                        while (keys.hasNext()) {
                            val k = keys.next()
                            val v = headersObj.optString(k)
                            if (k.equals("origin", ignoreCase = true)) origin = v
                            else extra[k] = v
                        }
                    }
                    val auth = AuthInput(
                        bearerToken = parsed.optString("bearer_token").takeIf { it.isNotBlank() && it != "null" },
                        referer = parsed.optString("referer").takeIf { it.isNotBlank() && it != "null" },
                        origin = origin,
                        userAgent = parsed.optString("user_agent").takeIf { it.isNotBlank() && it != "null" },
                        extraHeaders = extra
                    )
                    return url to auth
                }
            }
            val firstLine = trimmed.lineSequence().map { it.trim() }.firstOrNull { it.startsWith("http://") || it.startsWith("https://") }
                ?: return null
            return firstLine to null
        }

        btnInspect.setOnClickListener {
            val raw = etInput.text.toString()
            val parsed = parseInputOrCurl(raw)
            if (parsed == null) {
                Toast.makeText(requireContext(), "Enter a valid HTTP/HTTPS URL or cURL command", Toast.LENGTH_SHORT).show()
                return@setOnClickListener
            }
            FormatReviewSheet.newInstance(parsed.first, auth = parsed.second, autoProbe = true)
                .show(parentFragmentManager, "format_review")
        }

        btnDownload.setOnClickListener {
            val raw = etInput.text.toString().trim()
            if (raw.isEmpty()) {
                Toast.makeText(requireContext(), "Paste a URL or cURL command first", Toast.LENGTH_SHORT).show()
                return@setOnClickListener
            }
            // Support multi-line batch URLs or single cURL command
            val isCurl = raw.startsWith("curl ", ignoreCase = true) || raw.startsWith("fetch(", ignoreCase = true)
            viewLifecycleOwner.lifecycleScope.launch {
                if (isCurl) {
                    val parsed = parseInputOrCurl(raw)
                    if (parsed == null) {
                        Toast.makeText(requireContext(), "Could not parse cURL/fetch command", Toast.LENGTH_SHORT).show()
                        return@launch
                    }
                    repo.enqueueDownload(parsed.first, auth = parsed.second)
                        .onSuccess {
                            etInput.setText("")
                            Toast.makeText(requireContext(), "Queued with extracted headers/Bearer", Toast.LENGTH_SHORT).show()
                        }
                        .onFailure { Toast.makeText(requireContext(), it.message, Toast.LENGTH_LONG).show() }
                } else {
                    val urls = raw.lineSequence()
                        .map { it.trim() }
                        .filter { it.startsWith("http://") || it.startsWith("https://") }
                        .distinct()
                        .toList()
                    if (urls.isEmpty()) {
                        Toast.makeText(requireContext(), "Enter at least one http:// or https:// URL", Toast.LENGTH_SHORT).show()
                        return@launch
                    }
                    var queued = 0
                    var lastErr: String? = null
                    for (u in urls) {
                        repo.enqueueDownload(u)
                            .onSuccess { queued++ }
                            .onFailure { lastErr = it.message }
                    }
                    if (queued > 0) {
                        etInput.setText("")
                        Toast.makeText(requireContext(), "Queued $queued download(s)", Toast.LENGTH_SHORT).show()
                    } else if (lastErr != null) {
                        Toast.makeText(requireContext(), lastErr, Toast.LENGTH_LONG).show()
                    }
                }
            }
        }

        viewLifecycleOwner.lifecycleScope.launch {
            viewLifecycleOwner.repeatOnLifecycle(Lifecycle.State.STARTED) {
                repo.state.collect { st ->
                    when {
                        st.initializing -> {
                            tvEngineBanner.isVisible = true
                            tvEngineBanner.text = "Initializing Pure-Rust engine, Python 3, yt-dlp, FFmpeg & QuickJS-ng…"
                        }
                        st.initError != null -> {
                            tvEngineBanner.isVisible = true
                            tvEngineBanner.text = "Engine error: ${st.initError}"
                        }
                        else -> {
                            tvEngineBanner.isVisible = false
                        }
                    }

                    val active = st.activeJobs
                    val totalSpeed = active.filter { it.status == "downloading" }.sumOf { it.speed }
                    tvSummary.text = if (active.isEmpty()) {
                        "Queue idle · Ready for Direct, HLS, DASH, YouTube & Bearer streams"
                    } else {
                        "${active.size} active · ${FormatUtils.formatSpeed(totalSpeed)}"
                    }
                    tvEmpty.isVisible = active.isEmpty()
                    recycler.isVisible = active.isNotEmpty()
                    adapter.submitList(active)
                }
            }
        }
    }

    private class QueueAdapter(
        private val onPauseResume: (DownloadJob) -> Unit,
        private val onCancel: (DownloadJob) -> Unit
    ) : ListAdapter<DownloadJob, QueueAdapter.VH>(DIFF) {

        companion object {
            val DIFF = object : DiffUtil.ItemCallback<DownloadJob>() {
                override fun areItemsTheSame(a: DownloadJob, b: DownloadJob) = a.id == b.id
                override fun areContentsTheSame(a: DownloadJob, b: DownloadJob) = a == b
            }
        }

        class VH(v: View) : RecyclerView.ViewHolder(v) {
            val title: TextView = v.findViewById(R.id.tv_job_title)
            val status: TextView = v.findViewById(R.id.tv_job_status)
            val metrics: TextView = v.findViewById(R.id.tv_job_metrics)
            val progress: ProgressBar = v.findViewById(R.id.pb_job_progress)
            val error: TextView = v.findViewById(R.id.tv_job_error)
            val btnPause: MaterialButton = v.findViewById(R.id.btn_job_pause)
            val btnCancel: MaterialButton = v.findViewById(R.id.btn_job_cancel)
        }

        override fun onCreateViewHolder(parent: ViewGroup, viewType: Int): VH {
            val v = LayoutInflater.from(parent.context).inflate(R.layout.item_queue_job, parent, false)
            return VH(v)
        }

        override fun onBindViewHolder(holder: VH, position: Int) {
            val job = getItem(position)
            holder.title.text = job.title
            holder.status.text = FormatUtils.statusLabel(job.status)

            val statusColor = when (job.status) {
                "downloading", "probing", "postprocessing" -> R.color.vg_accent
                "paused", "waiting_for_auth", "scheduled" -> R.color.vg_warning
                "failed" -> R.color.vg_error
                else -> R.color.vg_text_muted
            }
            holder.status.setTextColor(ContextCompat.getColor(holder.itemView.context, statusColor))

            val pct = job.progress.toInt().coerceIn(0, 100)
            holder.progress.isIndeterminate = job.status in setOf("probing", "postprocessing") || (job.status == "downloading" && pct == 0)
            holder.progress.progress = pct

            val parts = buildList {
                add("$pct%")
                if (job.speed > 0.0) add(FormatUtils.formatSpeed(job.speed))
                FormatUtils.formatBytes(job.fileSize).takeIf { it != "—" }?.let { add(it) }
                FormatUtils.formatEta(job.eta).takeIf { it.isNotBlank() }?.let { add("ETA $it") }
            }
            holder.metrics.text = parts.joinToString(" · ")

            holder.error.isVisible = !job.errorMessage.isNullOrBlank()
            holder.error.text = job.errorMessage.orEmpty()

            holder.btnPause.text = if (job.status == "paused" || job.status == "waiting_for_auth") "Resume" else "Pause"
            holder.btnPause.setOnClickListener { onPauseResume(job) }
            holder.btnCancel.setOnClickListener { onCancel(job) }
        }
    }
}
