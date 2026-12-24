package com.vidgrab.android.engine

import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.media.MediaScannerConnection
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.provider.MediaStore
import android.util.Log
import android.webkit.MimeTypeMap
import androidx.core.content.FileProvider
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream

/**
 * Publishes completed downloads from VidGrab's private workspace into Android's public
 * `Downloads/VidGrab/` folder via MediaStore (API 29+) or `Environment.DIRECTORY_DOWNLOADS` (API 24-28),
 * and creates safe Open / Share intents.
 */
object MediaExporter {
    private const val TAG = "MediaExporter"
    private const val PREFS_NAME = "vidgrab_exported_files"

    fun getExportedUri(context: Context, jobId: String): String? {
        return context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            .getString("uri_$jobId", null)
    }

    fun getExportedDisplayPath(context: Context, jobId: String): String? {
        return context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            .getString("path_$jobId", null)
    }

    suspend fun exportIfNeeded(
        context: Context,
        jobId: String,
        sourcePath: String
    ): Pair<Uri?, String?> = withContext(Dispatchers.IO) {
        val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val existing = prefs.getString("uri_$jobId", null)
        if (!existing.isNullOrBlank()) {
            return@withContext Uri.parse(existing) to prefs.getString("path_$jobId", null)
        }

        val src = File(sourcePath)
        if (!src.isFile || src.length() <= 0L) {
            return@withContext null to null
        }

        val ext = src.extension.lowercase()
        val mime = MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext) ?: when (ext) {
            "mp4", "m4v" -> "video/mp4"
            "mkv" -> "video/x-matroska"
            "webm" -> "video/webm"
            "ts" -> "video/mp2t"
            "mp3" -> "audio/mpeg"
            "m4a" -> "audio/mp4"
            "opus", "ogg" -> "audio/ogg"
            "flac" -> "audio/flac"
            else -> "application/octet-stream"
        }

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            val resolver = context.contentResolver
            val values = ContentValues().apply {
                put(MediaStore.Downloads.DISPLAY_NAME, src.name)
                put(MediaStore.Downloads.MIME_TYPE, mime)
                put(MediaStore.Downloads.RELATIVE_PATH, "${Environment.DIRECTORY_DOWNLOADS}/VidGrab")
                put(MediaStore.Downloads.IS_PENDING, 1)
            }
            val uri = runCatching {
                resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values)
            }.getOrNull()

            if (uri != null) {
                val ok = runCatching {
                    resolver.openOutputStream(uri)?.use { out ->
                        FileInputStream(src).use { input ->
                            input.copyTo(out, bufferSize = 64 * 1024)
                        }
                    } ?: error("Null MediaStore output stream")
                    val done = ContentValues().apply {
                        put(MediaStore.Downloads.IS_PENDING, 0)
                    }
                    resolver.update(uri, done, null, null)
                    true
                }.onFailure { err ->
                    Log.e(TAG, "Failed exporting ${src.name} to MediaStore", err)
                    runCatching { resolver.delete(uri, null, null) }
                }.getOrDefault(false)

                if (ok) {
                    val displayPath = "Downloads/VidGrab/${src.name}"
                    prefs.edit()
                        .putString("uri_$jobId", uri.toString())
                        .putString("path_$jobId", displayPath)
                        .apply()
                    return@withContext uri to displayPath
                }
            }
            null to null
        } else {
            @Suppress("DEPRECATION")
            val pubDir = File(
                Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS),
                "VidGrab"
            ).apply { mkdirs() }
            var dest = File(pubDir, src.name)
            var counter = 1
            while (dest.exists()) {
                dest = File(pubDir, "${src.nameWithoutExtension} ($counter).${src.extension}")
                counter++
            }
            val ok = runCatching {
                FileInputStream(src).use { input ->
                    FileOutputStream(dest).use { out ->
                        input.copyTo(out, bufferSize = 64 * 1024)
                    }
                }
                MediaScannerConnection.scanFile(context, arrayOf(dest.absolutePath), arrayOf(mime), null)
                true
            }.getOrDefault(false)
            if (ok) {
                val uri = FileProvider.getUriForFile(context, "${context.packageName}.fileprovider", dest)
                val displayPath = "Downloads/VidGrab/${dest.name}"
                prefs.edit()
                    .putString("uri_$jobId", uri.toString())
                    .putString("path_$jobId", displayPath)
                    .apply()
                uri to displayPath
            } else {
                null to null
            }
        }
    }

    fun buildOpenIntent(context: Context, jobId: String, filePath: String?): Intent? {
        val uri = resolveShareableUri(context, jobId, filePath) ?: return null
        val mime = guessMime(filePath)
        return Intent(Intent.ACTION_VIEW).apply {
            setDataAndType(uri, mime)
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
        }
    }

    fun buildShareIntent(context: Context, jobId: String, filePath: String?, title: String): Intent? {
        val uri = resolveShareableUri(context, jobId, filePath) ?: return null
        val mime = guessMime(filePath)
        val send = Intent(Intent.ACTION_SEND).apply {
            type = mime
            putExtra(Intent.EXTRA_STREAM, uri)
            putExtra(Intent.EXTRA_SUBJECT, title)
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        }
        return Intent.createChooser(send, "Share $title").apply {
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
    }

    private fun resolveShareableUri(context: Context, jobId: String, filePath: String?): Uri? {
        val exported = getExportedUri(context, jobId)
        if (!exported.isNullOrBlank()) {
            return Uri.parse(exported)
        }
        if (!filePath.isNullOrBlank()) {
            val file = File(filePath)
            if (file.isFile) {
                return runCatching {
                    FileProvider.getUriForFile(context, "${context.packageName}.fileprovider", file)
                }.getOrNull()
            }
        }
        return null
    }

    private fun guessMime(filePath: String?): String {
        val ext = filePath?.substringAfterLast('.', "")?.lowercase().orEmpty()
        return MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext) ?: when (ext) {
            "mp4", "m4v" -> "video/mp4"
            "mkv" -> "video/x-matroska"
            "webm" -> "video/webm"
            "mp3" -> "audio/mpeg"
            "m4a" -> "audio/mp4"
            "opus" -> "audio/ogg"
            else -> "*/*"
        }
    }
}
