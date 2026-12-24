package com.vidgrab.android.engine

import android.util.Log
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject
import java.util.UUID

/**
 * Callback interface invoked from native Rust Tokio threads whenever engine state changes.
 */
interface EngineEventListener {
    fun onEngineEvent(topic: String)
}

/**
 * Callback interface invoked from native Rust during SHA-256 tool downloads/updates.
 */
interface ToolProgressListener {
    fun onToolProgress(eventJson: String)
}

/**
 * JNI bridge to the embedded Pure-Rust `vidgrab-engine` (`libvidgrab_android.so`).
 */
object VidGrabEngineBridge {
    private const val TAG = "VidGrabEngineBridge"

    init {
        System.loadLibrary("vidgrab_android")
    }

    private val _events = MutableSharedFlow<String>(extraBufferCapacity = 64)
    val events: SharedFlow<String> = _events.asSharedFlow()

    @JvmStatic
    private external fun nativeInit(configJson: String, listener: EngineEventListener?): String

    @JvmStatic
    private external fun nativeDispatchV1(requestJson: String): String

    @JvmStatic
    private external fun nativeInspectTools(): String

    @JvmStatic
    private external fun nativeRefreshTools(): String

    @JvmStatic
    private external fun nativeInstallTool(toolId: String, callback: ToolProgressListener?): String

    @JvmStatic
    private external fun nativeRemoveTool(toolId: String): String

    @JvmStatic
    private external fun nativeParseCurl(snippet: String): String

    @JvmStatic
    private external fun nativeShutdown()

    private val internalListener = object : EngineEventListener {
        override fun onEngineEvent(topic: String) {
            _events.tryEmit(topic)
        }
    }

    suspend fun init(config: JSONObject): JSONObject = withContext(Dispatchers.IO) {
        val raw = nativeInit(config.toString(), internalListener)
        runCatching { JSONObject(raw) }.getOrElse {
            Log.e(TAG, "Failed parsing init response: $raw", it)
            JSONObject().put("ok", false).put("error", it.message ?: "Invalid engine response")
        }
    }

    suspend fun dispatchV1(
        operation: String,
        params: JSONObject = JSONObject(),
        idempotencyKey: String? = null
    ): JSONObject = withContext(Dispatchers.IO) {
        val req = JSONObject()
            .put("protocol_version", 1)
            .put("request_id", "and-${UUID.randomUUID()}")
            .put("operation", operation)
            .put("params", params)
        if (!idempotencyKey.isNullOrBlank()) {
            req.put("idempotency_key", idempotencyKey)
        }
        val raw = nativeDispatchV1(req.toString())
        runCatching { JSONObject(raw) }.getOrElse {
            Log.e(TAG, "Invalid v1 response for $operation: $raw", it)
            JSONObject()
                .put("ok", false)
                .put(
                    "error",
                    JSONObject()
                        .put("code", "INTERNAL_ERROR")
                        .put("message", it.message ?: "Invalid JSON response from engine")
                )
        }
    }

    suspend fun inspectTools(): JSONObject = withContext(Dispatchers.IO) {
        runCatching { JSONObject(nativeInspectTools()) }.getOrElse {
            JSONObject().put("ok", false).put("error", it.message ?: "Inspect failed")
        }
    }

    suspend fun refreshTools(): JSONObject = withContext(Dispatchers.IO) {
        runCatching { JSONObject(nativeRefreshTools()) }.getOrElse {
            JSONObject().put("ok", false).put("error", it.message ?: "Refresh failed")
        }
    }

    suspend fun installTool(
        toolId: String,
        onProgress: (JSONObject) -> Unit
    ): JSONObject = withContext(Dispatchers.IO) {
        val cb = object : ToolProgressListener {
            override fun onToolProgress(eventJson: String) {
                runCatching { JSONObject(eventJson) }.onSuccess(onProgress)
            }
        }
        val raw = nativeInstallTool(toolId, cb)
        runCatching { JSONObject(raw) }.getOrElse {
            JSONObject().put("ok", false).put("error", it.message ?: "Install failed")
        }
    }

    suspend fun removeTool(toolId: String): JSONObject = withContext(Dispatchers.IO) {
        runCatching { JSONObject(nativeRemoveTool(toolId)) }.getOrElse {
            JSONObject().put("ok", false).put("error", it.message ?: "Remove failed")
        }
    }

    fun parseCurl(snippet: String): JSONObject? {
        if (snippet.isBlank()) return null
        val obj = runCatching { JSONObject(nativeParseCurl(snippet)) }.getOrNull() ?: return null
        return if (obj.optBoolean("ok", false)) obj else null
    }

    fun shutdown() {
        runCatching { nativeShutdown() }
    }

    fun jsonArrayOfStrings(items: List<String>): JSONArray {
        val arr = JSONArray()
        for (item in items) arr.put(item)
        return arr
    }
}
