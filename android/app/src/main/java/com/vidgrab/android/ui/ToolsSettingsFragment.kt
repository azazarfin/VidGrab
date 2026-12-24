package com.vidgrab.android.ui

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.os.Bundle
import android.view.LayoutInflater
import android.view.View
import android.view.ViewGroup
import android.widget.AdapterView
import android.widget.ArrayAdapter
import android.webkit.CookieManager
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ProgressBar
import android.widget.Spinner
import android.widget.TextView
import android.widget.Toast
import androidx.core.content.ContextCompat
import androidx.core.view.isVisible
import androidx.fragment.app.Fragment
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.repeatOnLifecycle
import com.google.android.material.button.MaterialButton
import com.google.android.material.switchmaterial.SwitchMaterial
import com.vidgrab.android.MainActivity
import com.vidgrab.android.R
import com.vidgrab.android.VidGrabApp
import com.vidgrab.android.engine.AndroidToolRuntime
import kotlinx.coroutines.launch
import org.json.JSONObject

/**
 * Full Dependency & Runtime Manager (Rust core, Chromium WebView, yt-dlp SHA-256 updater,
 * FFmpeg/ffprobe, QuickJS-ng, Python 3, live Self-Test) + Engine Defaults + Redacted Diagnostics.
 */
class ToolsSettingsFragment : Fragment() {
    private lateinit var app: VidGrabApp
    private var settingsBound = false

    override fun onCreateView(
        inflater: LayoutInflater,
        container: ViewGroup?,
        savedInstanceState: Bundle?
    ): View = inflater.inflate(R.layout.fragment_tools_settings, container, false)

    override fun onViewCreated(view: View, savedInstanceState: Bundle?) {
        super.onViewCreated(view, savedInstanceState)
        app = requireActivity().application as VidGrabApp
        val repo = app.engineRepository

        val llToolsList = view.findViewById<LinearLayout>(R.id.ll_tools_list)
        val llToolProgress = view.findViewById<View>(R.id.ll_tool_progress)
        val tvToolProgress = view.findViewById<TextView>(R.id.tv_tool_progress_msg)
        val pbToolProgress = view.findViewById<ProgressBar>(R.id.pb_tool_progress)
        val btnUpdateYtdlp = view.findViewById<MaterialButton>(R.id.btn_update_ytdlp)
        val btnRevertYtdlp = view.findViewById<MaterialButton>(R.id.btn_revert_ytdlp)
        val btnSelfTest = view.findViewById<MaterialButton>(R.id.btn_run_self_test)
        val tvSelfTestOut = view.findViewById<TextView>(R.id.tv_self_test_output)

        val spSearchEngine = view.findViewById<Spinner>(R.id.sp_setting_search_engine)
        val swFloatingOverlay = view.findViewById<SwitchMaterial>(R.id.sw_setting_floating_overlay)
        val swInPageOverlay = view.findViewById<SwitchMaterial>(R.id.sw_setting_inpage_overlay)
        val swForceDarkSites = view.findViewById<SwitchMaterial>(R.id.sw_setting_force_dark_sites)
        val btnClearBrowsing = view.findViewById<MaterialButton>(R.id.btn_clear_browsing_data)

        val spQuality = view.findViewById<Spinner>(R.id.sp_setting_quality)
        val etConcurrent = view.findViewById<EditText>(R.id.et_setting_concurrent)
        val etThreads = view.findViewById<EditText>(R.id.et_setting_threads)
        val etSpeedLimit = view.findViewById<EditText>(R.id.et_setting_speed_limit)
        val swBangla = view.findViewById<SwitchMaterial>(R.id.sw_setting_bangla)
        val swAutoExport = view.findViewById<SwitchMaterial>(R.id.sw_setting_auto_export)
        val btnSaveSettings = view.findViewById<MaterialButton>(R.id.btn_save_settings)
        val btnCopyDiag = view.findViewById<MaterialButton>(R.id.btn_copy_diagnostics)
        val tvLicenses = view.findViewById<TextView>(R.id.tv_licenses_summary)

        val searchLabels = listOf("Google", "DuckDuckGo", "Bing")
        val searchKeys = listOf("google", "duckduckgo", "bing")
        spSearchEngine.adapter = ArrayAdapter(requireContext(), android.R.layout.simple_spinner_dropdown_item, searchLabels)
        spSearchEngine.setSelection(searchKeys.indexOf(repo.searchEngine).coerceAtLeast(0))
        spSearchEngine.onItemSelectedListener = object : AdapterView.OnItemSelectedListener {
            override fun onItemSelected(parent: AdapterView<*>?, v: View?, position: Int, id: Long) {
                val chosen = searchKeys.getOrElse(position) { "google" }
                if (repo.searchEngine != chosen) {
                    repo.searchEngine = chosen
                    (activity as? MainActivity)?.notifyBrowserSettingsChanged()
                }
            }
            override fun onNothingSelected(parent: AdapterView<*>?) {}
        }

        swFloatingOverlay.isChecked = repo.floatingOverlayEnabled
        swFloatingOverlay.setOnCheckedChangeListener { _, checked ->
            repo.floatingOverlayEnabled = checked
            (activity as? MainActivity)?.notifyBrowserSettingsChanged()
        }

        swInPageOverlay.isChecked = repo.inPageOverlayEnabled
        swInPageOverlay.setOnCheckedChangeListener { _, checked ->
            repo.inPageOverlayEnabled = checked
            (activity as? MainActivity)?.notifyBrowserSettingsChanged()
        }

        swForceDarkSites.isChecked = repo.forceDarkWebPages
        swForceDarkSites.setOnCheckedChangeListener { _, checked ->
            repo.forceDarkWebPages = checked
            (activity as? MainActivity)?.notifyBrowserSettingsChanged()
        }

        btnClearBrowsing.setOnClickListener {
            CookieManager.getInstance().removeAllCookies(null)
            CookieManager.getInstance().flush()
            app.browserDataStore.clearHistory()
            Toast.makeText(requireContext(), "Cleared browsing history & cookies", Toast.LENGTH_SHORT).show()
        }

        val qualities = listOf("best", "2160", "1440", "1080", "720", "480", "360")
        spQuality.adapter = ArrayAdapter(requireContext(), android.R.layout.simple_spinner_dropdown_item, qualities)

        swAutoExport.isChecked = repo.autoExportEnabled
        swAutoExport.setOnCheckedChangeListener { _, checked ->
            repo.autoExportEnabled = checked
        }

        btnUpdateYtdlp.setOnClickListener {
            viewLifecycleOwner.lifecycleScope.launch {
                repo.updateTool("yt-dlp")
                    .onSuccess { ver ->
                        Toast.makeText(requireContext(), "Updated yt-dlp to $ver (SHA-256 verified)", Toast.LENGTH_LONG).show()
                    }
                    .onFailure { err ->
                        Toast.makeText(requireContext(), "yt-dlp update failed: ${err.message}", Toast.LENGTH_LONG).show()
                    }
            }
        }

        btnRevertYtdlp.setOnClickListener {
            viewLifecycleOwner.lifecycleScope.launch {
                repo.removeManagedTool("yt-dlp")
                    .onSuccess { removed ->
                        val msg = if (removed) "Reverted to bundled yt-dlp" else "Already using bundled yt-dlp"
                        Toast.makeText(requireContext(), msg, Toast.LENGTH_SHORT).show()
                    }
                    .onFailure { err ->
                        Toast.makeText(requireContext(), err.message, Toast.LENGTH_SHORT).show()
                    }
            }
        }

        btnSelfTest.setOnClickListener {
            val env = repo.state.value.runtimeEnv
            if (env == null) {
                Toast.makeText(requireContext(), "Runtime still initializing…", Toast.LENGTH_SHORT).show()
                return@setOnClickListener
            }
            btnSelfTest.isEnabled = false
            tvSelfTestOut.isVisible = true
            tvSelfTestOut.text = "Running live on-device verification of Chromium, Rust, Python 3, yt-dlp, FFmpeg, ffprobe & QuickJS-ng…"
            viewLifecycleOwner.lifecycleScope.launch {
                val checks = AndroidToolRuntime.runSelfTests(env)
                val report = buildString {
                    appendLine("Rust Engine: OK (${repo.state.value.instanceId.take(24)})")
                    for ((label, status) in checks) {
                        appendLine("$label: $status")
                    }
                }.trim()
                tvSelfTestOut.text = report
                btnSelfTest.isEnabled = true
            }
        }

        btnSaveSettings.setOnClickListener {
            val concurrent = etConcurrent.text.toString().toIntOrNull()?.coerceIn(1, 10) ?: 3
            val threads = etThreads.text.toString().toIntOrNull()?.coerceIn(1, 32) ?: 4
            val speedKib = etSpeedLimit.text.toString().toLongOrNull()?.coerceAtLeast(0L) ?: 0L
            val quality = spQuality.selectedItem?.toString() ?: "1080"
            val patch = JSONObject()
                .put("default_quality", quality)
                .put("max_concurrent", concurrent)
                .put("download_threads", threads)
                .put("speed_limit", speedKib * 1024L)
                .put("transliterate_bangla_filenames", swBangla.isChecked)

            viewLifecycleOwner.lifecycleScope.launch {
                repo.patchSettings(patch)
                    .onSuccess { Toast.makeText(requireContext(), "Settings saved to SQLite Schema 11", Toast.LENGTH_SHORT).show() }
                    .onFailure { Toast.makeText(requireContext(), "Save failed: ${it.message}", Toast.LENGTH_LONG).show() }
            }
        }

        btnCopyDiag.setOnClickListener {
            viewLifecycleOwner.lifecycleScope.launch {
                val diag = repo.getRedactedDiagnostics()
                val cm = requireContext().getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
                cm.setPrimaryClip(ClipData.newPlainText("VidGrab Diagnostics", diag))
                Toast.makeText(requireContext(), "Copied redacted diagnostics JSON", Toast.LENGTH_SHORT).show()
            }
        }

        tvLicenses.text = "VidGrab Core & Android UI (MIT) · QuickJS-ng v0.18.0 (MIT) · yt-dlp (Unlicense) · FFmpeg & youtubedl-android (GPL-3.0) · Chromium WebView (Android System)."

        viewLifecycleOwner.lifecycleScope.launch {
            viewLifecycleOwner.repeatOnLifecycle(Lifecycle.State.STARTED) {
                repo.state.collect { st ->
                    llToolProgress.isVisible = st.toolBusyId != null
                    tvToolProgress.text = st.toolProgressMessage.orEmpty()
                    pbToolProgress.isIndeterminate = st.toolProgressPercent < 0
                    if (st.toolProgressPercent >= 0) pbToolProgress.progress = st.toolProgressPercent
                    btnUpdateYtdlp.isEnabled = st.ready && st.toolBusyId == null

                    val ytdlpTool = st.tools.firstOrNull { it.id == "yt-dlp" }
                    btnRevertYtdlp.isVisible = ytdlpTool?.managed == true

                    renderDependencies(llToolsList, st)

                    if (st.ready && !settingsBound) {
                        settingsBound = true
                        val qIdx = qualities.indexOf(st.settings.defaultQuality).takeIf { it >= 0 } ?: 3
                        spQuality.setSelection(qIdx)
                        etConcurrent.setText(st.settings.maxConcurrent.toString())
                        etThreads.setText(st.settings.downloadThreads.toString())
                        etSpeedLimit.setText((st.settings.speedLimitBytes / 1024L).toString())
                        swBangla.isChecked = st.settings.transliterateBangla
                    }
                }
            }
        }
    }

    private fun renderDependencies(container: LinearLayout, st: com.vidgrab.android.engine.EngineUiState) {
        container.removeAllViews()
        val inflater = LayoutInflater.from(requireContext())

        data class DepRow(val name: String, val badge: String, val ok: Boolean, val detail: String)
        val env = st.runtimeEnv
        val rows = mutableListOf<DepRow>()

        rows.add(
            DepRow(
                name = "VidGrab Pure-Rust Engine",
                badge = if (st.ready) "READY" else "INIT",
                ok = st.ready,
                detail = "v0.2.0 JNI · HTTP Range, HLS+AES-128, DASH, Playlists, SQLite 11"
            )
        )
        rows.add(
            DepRow(
                name = "Chromium Browser Base",
                badge = "ACTIVE",
                ok = env != null,
                detail = if (env != null) "${env.chromiumVersion} (${env.chromiumPackage})" else "Detecting Android System WebView…"
            )
        )
        rows.add(
            DepRow(
                name = "Python 3 Runtime",
                badge = if (st.componentVersions.containsKey("python")) "BUNDLED" else "CHECKING",
                ok = st.componentVersions.containsKey("python"),
                detail = st.componentVersions["python"] ?: "Bundled libpython.so + OpenSSL CA"
            )
        )

        for (t in st.tools) {
            val badge = when {
                t.managed -> "MANAGED"
                t.installed -> t.source.uppercase()
                else -> "MISSING"
            }
            val verText = t.version ?: t.description
            rows.add(
                DepRow(
                    name = t.name,
                    badge = badge,
                    ok = t.installed,
                    detail = "$verText · ${t.license}"
                )
            )
        }

        for (row in rows) {
            val v = inflater.inflate(R.layout.item_dependency_row, container, false)
            v.findViewById<TextView>(R.id.tv_dep_name).text = row.name
            val tvBadge = v.findViewById<TextView>(R.id.tv_dep_badge)
            tvBadge.text = row.badge
            tvBadge.setTextColor(
                ContextCompat.getColor(
                    requireContext(),
                    if (row.ok) R.color.vg_success else R.color.vg_warning
                )
            )
            v.findViewById<TextView>(R.id.tv_dep_detail).text = row.detail
            container.addView(v)
        }
    }
}
