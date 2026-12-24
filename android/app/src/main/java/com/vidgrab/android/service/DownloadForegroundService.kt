package com.vidgrab.android.service

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import android.os.PowerManager
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.content.ContextCompat
import com.vidgrab.android.MainActivity
import com.vidgrab.android.R
import com.vidgrab.android.VidGrabApp
import com.vidgrab.android.ui.FormatUtils
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch

/**
 * Keeps VidGrab's Pure-Rust download workers alive in the background with a live transfer
 * progress notification and partial wake lock while transfers are active.
 */
class DownloadForegroundService : Service() {
    companion object {
        private const val TAG = "DownloadFgService"
        const val CHANNEL_ID = "vidgrab_downloads_channel"
        const val NOTIFICATION_ID = 4102

        private const val ACTION_UPDATE = "com.vidgrab.android.action.UPDATE_PROGRESS"
        private const val ACTION_STOP = "com.vidgrab.android.action.STOP_SERVICE"
        private const val ACTION_PAUSE_ALL = "com.vidgrab.android.action.PAUSE_ALL"

        private const val EXTRA_ACTIVE_COUNT = "active_count"
        private const val EXTRA_TITLE = "title"
        private const val EXTRA_PROGRESS = "progress"
        private const val EXTRA_SPEED = "speed"
        private const val EXTRA_STATUS = "status"

        @Volatile
        private var isRunning = false

        fun ensureChannel(context: Context) {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                val nm = context.getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
                if (nm.getNotificationChannel(CHANNEL_ID) == null) {
                    val ch = NotificationChannel(
                        CHANNEL_ID,
                        "Active Downloads",
                        NotificationManager.IMPORTANCE_LOW
                    ).apply {
                        description = "Live transfer progress for VidGrab downloads"
                        setShowBadge(false)
                    }
                    nm.createNotificationChannel(ch)
                }
            }
        }

        fun update(
            context: Context,
            activeCount: Int,
            title: String,
            progress: Int,
            speedBytesPerSec: Double,
            status: String
        ) {
            val intent = Intent(context, DownloadForegroundService::class.java).apply {
                action = ACTION_UPDATE
                putExtra(EXTRA_ACTIVE_COUNT, activeCount)
                putExtra(EXTRA_TITLE, title)
                putExtra(EXTRA_PROGRESS, progress)
                putExtra(EXTRA_SPEED, speedBytesPerSec)
                putExtra(EXTRA_STATUS, status)
            }
            runCatching {
                if (isRunning) {
                    context.startService(intent)
                } else {
                    ContextCompat.startForegroundService(context, intent)
                }
            }.onFailure { err ->
                Log.w(TAG, "Unable to start/update foreground service: ${err.message}")
            }
        }

        fun stop(context: Context) {
            if (!isRunning) return
            val intent = Intent(context, DownloadForegroundService::class.java).apply {
                action = ACTION_STOP
            }
            runCatching { context.startService(intent) }
        }
    }

    private var wakeLock: PowerManager.WakeLock? = null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        ensureChannel(this)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_STOP -> {
                releaseWakeLock()
                isRunning = false
                stopForeground(STOP_FOREGROUND_REMOVE)
                stopSelf()
                return START_NOT_STICKY
            }
            ACTION_PAUSE_ALL -> {
                val app = application as? VidGrabApp
                CoroutineScope(Dispatchers.IO).launch {
                    app?.engineRepository?.pauseAllActive()
                }
                return START_NOT_STICKY
            }
            else -> {
                val activeCount = intent?.getIntExtra(EXTRA_ACTIVE_COUNT, 1) ?: 1
                val title = intent?.getStringExtra(EXTRA_TITLE) ?: "Downloading media…"
                val progress = intent?.getIntExtra(EXTRA_PROGRESS, 0) ?: 0
                val speed = intent?.getDoubleExtra(EXTRA_SPEED, 0.0) ?: 0.0
                val status = intent?.getStringExtra(EXTRA_STATUS) ?: "downloading"

                acquireWakeLock()
                val notification = buildNotification(activeCount, title, progress, speed, status)
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                    startForeground(
                        NOTIFICATION_ID,
                        notification,
                        ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC
                    )
                } else {
                    startForeground(NOTIFICATION_ID, notification)
                }
                isRunning = true
                return START_NOT_STICKY
            }
        }
    }

    override fun onDestroy() {
        releaseWakeLock()
        isRunning = false
        super.onDestroy()
    }

    private fun acquireWakeLock() {
        if (wakeLock?.isHeld == true) return
        runCatching {
            val pm = getSystemService(Context.POWER_SERVICE) as PowerManager
            wakeLock = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "VidGrab::DownloadWorker").apply {
                setReferenceCounted(false)
                acquire(60 * 60 * 1000L) // 1 hour safety cap
            }
        }
    }

    private fun releaseWakeLock() {
        runCatching {
            if (wakeLock?.isHeld == true) wakeLock?.release()
        }
        wakeLock = null
    }

    private fun buildNotification(
        activeCount: Int,
        title: String,
        progress: Int,
        speed: Double,
        status: String
    ): Notification {
        val openIntent = Intent(this, MainActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
            putExtra(MainActivity.EXTRA_OPEN_TAB, MainActivity.TAB_QUEUE)
        }
        val openPending = PendingIntent.getActivity(
            this,
            100,
            openIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        )

        val pauseIntent = Intent(this, DownloadForegroundService::class.java).apply {
            action = ACTION_PAUSE_ALL
        }
        val pausePending = PendingIntent.getService(
            this,
            101,
            pauseIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        )

        val speedText = if (speed > 0.0) " · ${FormatUtils.formatSpeed(speed)}" else ""
        val contentTitle = if (activeCount > 1) {
            "$title (+${activeCount - 1} active)"
        } else {
            title
        }
        val contentText = when (status) {
            "postprocessing" -> "Remuxing / post-processing…"
            "probing" -> "Probing media streams…"
            "queued" -> "Queued ($activeCount active)"
            else -> "$progress%$speedText"
        }

        val indeterminate = status in setOf("probing", "postprocessing", "queued") || progress <= 0
        return NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_download_24)
            .setContentTitle(contentTitle)
            .setContentText(contentText)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setProgress(100, progress, indeterminate)
            .setContentIntent(openPending)
            .addAction(R.drawable.ic_pause_24, "Pause all", pausePending)
            .build()
    }
}
