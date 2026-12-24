package com.vidgrab.android.ui

import android.os.Bundle
import android.view.LayoutInflater
import android.view.View
import android.view.ViewGroup
import android.widget.ArrayAdapter
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ProgressBar
import android.widget.Spinner
import android.widget.TextView
import android.widget.Toast
import androidx.core.view.isVisible
import androidx.lifecycle.lifecycleScope
import com.google.android.material.bottomsheet.BottomSheetDialogFragment
import com.google.android.material.button.MaterialButton
import com.google.android.material.switchmaterial.SwitchMaterial
import com.vidgrab.android.MainActivity
import com.vidgrab.android.R
import com.vidgrab.android.VidGrabApp
import com.vidgrab.android.engine.AuthInput
import com.vidgrab.android.engine.ProbeFormat
import kotlinx.coroutines.launch

/**
 * Unified Format Inspector, Sticky Custom Title, Playlist Range & Volatile Auth/Bearer Drawer.
 * Used from Chromium's Detected Media sheet, Queue "Add URL / Paste cURL", and Android Share Intent.
 */
class FormatReviewSheet : BottomSheetDialogFragment() {
    companion object {
        private const val ARG_URL = "url"
        private const val ARG_TITLE = "title"
        private const val ARG_AUTO_PROBE = "auto_probe"
        private const val ARG_COOKIES = "cookies"
        private const val ARG_BEARER = "bearer"
        private const val ARG_REFERER = "referer"
        private const val ARG_ORIGIN = "origin"
        private const val ARG_UA = "ua"
        private const val ARG_HOSTS = "hosts"

        fun newInstance(
            url: String,
            suggestedTitle: String? = null,
            auth: AuthInput? = null,
            autoProbe: Boolean = true
        ): FormatReviewSheet {
            return FormatReviewSheet().apply {
                arguments = Bundle().apply {
                    putString(ARG_URL, url)
                    putString(ARG_TITLE, suggestedTitle.orEmpty())
                    putBoolean(ARG_AUTO_PROBE, autoProbe)
                    putString(ARG_COOKIES, auth?.cookiesHeader.orEmpty())
                    putString(ARG_BEARER, auth?.bearerToken.orEmpty())
                    putString(ARG_REFERER, auth?.referer.orEmpty())
                    putString(ARG_ORIGIN, auth?.origin.orEmpty())
                    putString(ARG_UA, auth?.userAgent.orEmpty())
                    putStringArrayList(ARG_HOSTS, ArrayList(auth?.allowedHosts.orEmpty()))
                }
            }
        }
    }

    private var discoveredFormats: List<ProbeFormat> = emptyList()

    override fun onCreateView(
        inflater: LayoutInflater,
        container: ViewGroup?,
        savedInstanceState: Bundle?
    ): View = inflater.inflate(R.layout.sheet_format_review, container, false)

    override fun onViewCreated(view: View, savedInstanceState: Bundle?) {
        super.onViewCreated(view, savedInstanceState)
        val app = requireActivity().application as VidGrabApp
        val repo = app.engineRepository

        val url = arguments?.getString(ARG_URL).orEmpty()
        val suggestedTitle = arguments?.getString(ARG_TITLE).orEmpty()
        val autoProbe = arguments?.getBoolean(ARG_AUTO_PROBE, true) ?: true

        val tvUrl = view.findViewById<TextView>(R.id.tv_review_url)
        val tvProbeStatus = view.findViewById<TextView>(R.id.tv_probe_status)
        val pbProbe = view.findViewById<ProgressBar>(R.id.pb_probe_loading)
        val etTitle = view.findViewById<EditText>(R.id.et_custom_title)
        val swStickyTitle = view.findViewById<SwitchMaterial>(R.id.sw_sticky_title)
        val spFormat = view.findViewById<Spinner>(R.id.sp_format_select)
        val swAudioOnly = view.findViewById<SwitchMaterial>(R.id.sw_audio_only)
        val spAudioFormat = view.findViewById<Spinner>(R.id.sp_audio_format)
        val rowAudioFormat = view.findViewById<View>(R.id.row_audio_format)
        val rowPlaylist = view.findViewById<View>(R.id.row_playlist_range)
        val etPlaylistRange = view.findViewById<EditText>(R.id.et_playlist_range)

        val btnToggleAuth = view.findViewById<MaterialButton>(R.id.btn_toggle_auth_drawer)
        val authDrawer = view.findViewById<LinearLayout>(R.id.ll_auth_drawer)
        val etBearer = view.findViewById<EditText>(R.id.et_auth_bearer)
        val etReferer = view.findViewById<EditText>(R.id.et_auth_referer)
        val etOrigin = view.findViewById<EditText>(R.id.et_auth_origin)
        val etExtraHeaders = view.findViewById<EditText>(R.id.et_auth_extra_headers)
        val tvCookiesSummary = view.findViewById<TextView>(R.id.tv_cookies_summary)

        val btnReprobe = view.findViewById<MaterialButton>(R.id.btn_review_probe)
        val btnStart = view.findViewById<MaterialButton>(R.id.btn_review_download)

        tvUrl.text = url
        val savedSticky = repo.stickyCustomTitle
        if (savedSticky.isNotBlank()) {
            etTitle.setText(savedSticky)
            swStickyTitle.isChecked = true
        } else if (suggestedTitle.isNotBlank()) {
            etTitle.setText(suggestedTitle)
        }

        val initialCookies = arguments?.getString(ARG_COOKIES).orEmpty()
        val initialBearer = arguments?.getString(ARG_BEARER).orEmpty()
        val initialReferer = arguments?.getString(ARG_REFERER).orEmpty()
        val initialOrigin = arguments?.getString(ARG_ORIGIN).orEmpty()
        val initialUa = arguments?.getString(ARG_UA).orEmpty().ifBlank { null }
        val initialHosts = arguments?.getStringArrayList(ARG_HOSTS)?.toList().orEmpty()

        etBearer.setText(initialBearer)
        etReferer.setText(initialReferer)
        etOrigin.setText(initialOrigin)
        tvCookiesSummary.text = if (initialCookies.isNotBlank()) {
            "Chromium cookies attached (volatile RAM only · ${initialCookies.split(';').size} cookie(s))"
        } else {
            "No browser cookies attached (volatile RAM only)"
        }

        val audioFormats = listOf("mp3", "m4a", "opus", "flac", "wav")
        spAudioFormat.adapter = ArrayAdapter(
            requireContext(),
            android.R.layout.simple_spinner_dropdown_item,
            audioFormats
        )

        fun setDefaultFormatOptions() {
            discoveredFormats = listOf(
                ProbeFormat("bestvideo+bestaudio/best", "Best Available (Auto)", "mp4", null, null, true, true),
                ProbeFormat("bestvideo[height<=1080]+bestaudio/best[height<=1080]/best", "Up to 1080p", "mp4", "1080p", null, true, true),
                ProbeFormat("bestvideo[height<=720]+bestaudio/best[height<=720]/best", "Up to 720p", "mp4", "720p", null, true, true),
                ProbeFormat("bestvideo[height<=480]+bestaudio/best[height<=480]/best", "Up to 480p", "mp4", "480p", null, true, true)
            )
            spFormat.adapter = ArrayAdapter(
                requireContext(),
                android.R.layout.simple_spinner_dropdown_item,
                discoveredFormats.map { it.label }
            )
        }
        setDefaultFormatOptions()

        swAudioOnly.setOnCheckedChangeListener { _, checked ->
            rowAudioFormat.isVisible = checked
            spFormat.isEnabled = !checked
        }

        btnToggleAuth.setOnClickListener {
            val next = !authDrawer.isVisible
            authDrawer.isVisible = next
            btnToggleAuth.text = if (next) "Hide Auth & Headers" else "Auth & Headers (Bearer / CDN)"
        }
        if (initialBearer.isNotBlank()) {
            authDrawer.isVisible = true
            btnToggleAuth.text = "Hide Auth & Headers"
        }

        fun collectAuthInput(): AuthInput {
            val extraMap = LinkedHashMap<String, String>()
            for (line in etExtraHeaders.text.toString().lines()) {
                val idx = line.indexOf(':')
                if (idx > 0) {
                    val k = line.substring(0, idx).trim()
                    val v = line.substring(idx + 1).trim()
                    if (k.isNotEmpty() && v.isNotEmpty()) extraMap[k] = v
                }
            }
            return AuthInput(
                cookiesHeader = initialCookies.ifBlank { null },
                bearerToken = etBearer.text.toString().trim().ifBlank { null },
                referer = etReferer.text.toString().trim().ifBlank { null },
                origin = etOrigin.text.toString().trim().ifBlank { null },
                userAgent = initialUa,
                extraHeaders = extraMap,
                allowedHosts = initialHosts
            )
        }

        fun runProbe() {
            pbProbe.isVisible = true
            btnReprobe.isEnabled = false
            tvProbeStatus.text = "Probing formats via Rust engine & yt-dlp…"
            viewLifecycleOwner.lifecycleScope.launch {
                val result = repo.probeMedia(url, collectAuthInput())
                pbProbe.isVisible = false
                btnReprobe.isEnabled = true
                result.onSuccess { probe ->
                    if (!swStickyTitle.isChecked && probe.title.isNotBlank()) {
                        etTitle.setText(probe.title)
                    }
                    val meta = buildList {
                        probe.uploader?.let { add(it) }
                        FormatUtils.formatDuration(probe.duration).takeIf { it.isNotBlank() }?.let { add(it) }
                        if (probe.isPlaylist) add("Playlist (${probe.entryCount} items)")
                    }.joinToString(" · ")
                    tvProbeStatus.text = if (meta.isNotBlank()) "Ready · $meta" else "Formats loaded (${probe.formats.size})"
                    rowPlaylist.isVisible = probe.isPlaylist

                    if (probe.formats.isNotEmpty()) {
                        val combined = mutableListOf(
                            ProbeFormat("bestvideo+bestaudio/best", "Best Available (Auto)", "mp4", null, null, true, true)
                        )
                        combined.addAll(probe.formats)
                        discoveredFormats = combined
                        spFormat.adapter = ArrayAdapter(
                            requireContext(),
                            android.R.layout.simple_spinner_dropdown_item,
                            combined.map { f ->
                                val sz = FormatUtils.formatBytes(f.filesize)
                                if (sz != "—") "${f.label} · $sz" else f.label
                            }
                        )
                    }
                }.onFailure { err ->
                    tvProbeStatus.text = "Probe note: ${err.message}"
                }
            }
        }

        btnReprobe.setOnClickListener { runProbe() }

        btnStart.setOnClickListener {
            btnStart.isEnabled = false
            val customTitle = etTitle.text.toString().trim()
            if (swStickyTitle.isChecked) {
                repo.stickyCustomTitle = customTitle
            } else if (repo.stickyCustomTitle.isNotBlank()) {
                repo.stickyCustomTitle = ""
            }

            val audioOnly = swAudioOnly.isChecked
            val audioFormat = spAudioFormat.selectedItem?.toString() ?: "mp3"
            val selectedFmt = discoveredFormats.getOrNull(spFormat.selectedItemPosition)?.formatId
                ?: "bestvideo+bestaudio/best"
            val playlistRange = etPlaylistRange.text.toString().trim().takeIf { it.isNotBlank() }

            viewLifecycleOwner.lifecycleScope.launch {
                val res = repo.enqueueDownload(
                    url = url,
                    title = customTitle.ifBlank { null },
                    formatId = if (audioOnly) null else selectedFmt,
                    audioOnly = audioOnly,
                    audioFormat = audioFormat,
                    playlistItems = playlistRange,
                    auth = collectAuthInput()
                )
                res.onSuccess {
                    val main = activity as? MainActivity
                    if (main != null && !main.isWorkspaceOpen()) {
                        main.notifyDownloadQueued(customTitle.ifBlank { suggestedTitle })
                    } else {
                        Toast.makeText(requireContext(), "Added to VidGrab download queue", Toast.LENGTH_SHORT).show()
                        main?.openTab(MainActivity.TAB_QUEUE)
                    }
                    dismiss()
                }.onFailure { err ->
                    btnStart.isEnabled = true
                    Toast.makeText(requireContext(), "Enqueue failed: ${err.message}", Toast.LENGTH_LONG).show()
                }
            }
        }

        if (autoProbe && url.startsWith("http")) {
            runProbe()
        } else {
            tvProbeStatus.text = "Ready to download directly or tap Inspect Formats"
        }
    }
}
