package io.github.kagarimimi2026.featherspot

import android.app.Notification
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import android.os.PowerManager
import android.util.Log

/**
 * Foreground `mediaPlayback` service that keeps featherspot's audio engine alive
 * while the app is backgrounded or the screen is turned off.
 */
class FeatherspotPlaybackService : Service() {
    private var wakeLock: PowerManager.WakeLock? = null
    private var inForeground = false

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        instance = this
        val pm = getSystemService(Context.POWER_SERVICE) as? PowerManager
        wakeLock = pm?.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "featherspot:playback")?.apply {
            setReferenceCounted(false)
        }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val action = intent?.action ?: ACTION_START
        when (action) {
            ACTION_DETACH -> {
                if (!inForeground) {
                    promoteForeground(FeatherspotMedia.currentNotification(this))
                }
                releaseWakeLock()
                inForeground = false
                stopForeground(STOP_FOREGROUND_DETACH)
                stopSelf()
                return START_NOT_STICKY
            }
            ACTION_STOP -> {
                if (!inForeground) {
                    promoteForeground(FeatherspotMedia.currentNotification(this))
                }
                releaseWakeLock()
                inForeground = false
                stopForeground(STOP_FOREGROUND_REMOVE)
                stopSelf()
                return START_NOT_STICKY
            }
            else -> {
                val notification = FeatherspotMedia.currentNotification(this)
                promoteForeground(notification)
                acquireWakeLock()
                return START_NOT_STICKY
            }
        }
    }

    override fun onTaskRemoved(rootIntent: Intent?) {
        if (!FeatherspotMedia.isPlaying()) {
            releaseWakeLock()
            stopForeground(STOP_FOREGROUND_REMOVE)
            stopSelf()
        }
        super.onTaskRemoved(rootIntent)
    }

    override fun onDestroy() {
        releaseWakeLock()
        if (instance === this) {
            instance = null
        }
        super.onDestroy()
    }

    private fun promoteForeground(notification: Notification) {
        if (Build.VERSION.SDK_INT >= 29) {
            startForeground(
                FeatherspotMedia.NOTIFICATION_ID,
                notification,
                ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK
            )
        } else {
            @Suppress("DEPRECATION")
            startForeground(FeatherspotMedia.NOTIFICATION_ID, notification)
        }
        inForeground = true
    }

    private fun acquireWakeLock() {
        try {
            wakeLock?.let { wl ->
                if (!wl.isHeld) {
                    wl.acquire()
                }
            }
        } catch (_: SecurityException) {
        }
    }

    private fun releaseWakeLock() {
        try {
            wakeLock?.let { wl ->
                if (wl.isHeld) {
                    wl.release()
                }
            }
        } catch (_: RuntimeException) {
        }
    }

    companion object {
        private const val TAG = "FeatherspotFGS"
        private const val ACTION_START = "io.github.kagarimimi2026.featherspot.FGS_START"
        private const val ACTION_DETACH = "io.github.kagarimimi2026.featherspot.FGS_DETACH"
        private const val ACTION_STOP = "io.github.kagarimimi2026.featherspot.FGS_STOP"

        @Volatile
        private var instance: FeatherspotPlaybackService? = null

        val isRunning: Boolean
            get() = instance != null

        fun start(context: Context): Boolean {
            val intent = Intent(context, FeatherspotPlaybackService::class.java).setAction(ACTION_START)
            return try {
                if (Build.VERSION.SDK_INT >= 26) {
                    context.startForegroundService(intent)
                } else {
                    context.startService(intent)
                }
                Log.i(TAG, "Requested foreground playback service start")
                true
            } catch (e: IllegalStateException) {
                Log.w(TAG, "Could not start foreground service: ${e.message}")
                false
            } catch (e: SecurityException) {
                Log.w(TAG, "SecurityException starting foreground service: ${e.message}")
                false
            }
        }

        fun detach(context: Context) {
            if (!isRunning) return
            val intent = Intent(context, FeatherspotPlaybackService::class.java).setAction(ACTION_DETACH)
            try {
                context.startService(intent)
            } catch (_: IllegalStateException) {
                instance?.let {
                    it.releaseWakeLock()
                    it.stopForeground(STOP_FOREGROUND_DETACH)
                    it.stopSelf()
                }
            }
        }

        fun stop(context: Context) {
            if (!isRunning) return
            val intent = Intent(context, FeatherspotPlaybackService::class.java).setAction(ACTION_STOP)
            try {
                context.startService(intent)
            } catch (_: IllegalStateException) {
                instance?.let {
                    it.releaseWakeLock()
                    it.stopForeground(STOP_FOREGROUND_REMOVE)
                    it.stopSelf()
                }
            }
        }
    }
}
