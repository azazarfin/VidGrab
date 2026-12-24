package com.vidgrab.android.ui

import java.util.Locale
import kotlin.math.roundToInt

object FormatUtils {
    fun formatBytes(bytes: Long?): String {
        if (bytes == null || bytes <= 0L) return "—"
        val kb = 1024.0
        val mb = kb * 1024.0
        val gb = mb * 1024.0
        return when {
            bytes >= gb -> String.format(Locale.US, "%.2f GB", bytes / gb)
            bytes >= mb -> String.format(Locale.US, "%.1f MB", bytes / mb)
            bytes >= kb -> String.format(Locale.US, "%.1f KB", bytes / kb)
            else -> "$bytes B"
        }
    }

    fun formatSpeed(bytesPerSec: Double): String {
        if (bytesPerSec <= 0.0) return "—"
        val kb = 1024.0
        val mb = kb * 1024.0
        return when {
            bytesPerSec >= mb -> String.format(Locale.US, "%.1f MB/s", bytesPerSec / mb)
            bytesPerSec >= kb -> String.format(Locale.US, "%.0f KB/s", bytesPerSec / kb)
            else -> String.format(Locale.US, "%.0f B/s", bytesPerSec)
        }
    }

    fun formatEta(seconds: Double?): String {
        if (seconds == null || seconds <= 0.0 || seconds.isNaN() || seconds.isInfinite()) return ""
        val total = seconds.roundToInt()
        val h = total / 3600
        val m = (total % 3600) / 60
        val s = total % 60
        return when {
            h > 0 -> String.format(Locale.US, "%dh %02dm", h, m)
            m > 0 -> String.format(Locale.US, "%dm %02ds", m, s)
            else -> "${s}s"
        }
    }

    fun formatDuration(seconds: Double?): String {
        if (seconds == null || seconds <= 0.0 || seconds.isNaN()) return ""
        val total = seconds.roundToInt()
        val h = total / 3600
        val m = (total % 3600) / 60
        val s = total % 60
        return if (h > 0) {
            String.format(Locale.US, "%d:%02d:%02d", h, m, s)
        } else {
            String.format(Locale.US, "%d:%02d", m, s)
        }
    }

    fun statusLabel(status: String): String = when (status) {
        "queued" -> "Queued"
        "probing" -> "Probing"
        "downloading" -> "Downloading"
        "postprocessing" -> "Remuxing"
        "waiting_for_children" -> "Playlist"
        "waiting_for_auth" -> "Auth Required"
        "paused", "pausing" -> "Paused"
        "scheduled" -> "Scheduled"
        "complete" -> "Complete"
        "failed" -> "Failed"
        "cancelled" -> "Canceled"
        else -> status.replaceFirstChar { it.uppercase() }
    }
}
