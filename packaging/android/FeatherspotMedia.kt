package io.github.kagarimimi2026.featherspot

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.media.MediaMetadata
import android.media.session.MediaSession
import android.media.session.PlaybackState
import android.os.Build

/**
 * Native Android [MediaSession] and [Notification.MediaStyle] bridge for featherspot.
 */
object FeatherspotMedia {
    private const val CHANNEL_ID = "featherspot_playback"
    private const val NOTIFICATION_ID = 1001
    private const val ACTION_PREV = "io.github.kagarimimi2026.featherspot.MEDIA_PREV"
    private const val ACTION_PLAY_PAUSE = "io.github.kagarimimi2026.featherspot.MEDIA_PLAY_PAUSE"
    private const val ACTION_NEXT = "io.github.kagarimimi2026.featherspot.MEDIA_NEXT"

    private const val EV_PLAY_PAUSE = 0
    private const val EV_NEXT = 1
    private const val EV_PREV = 2
    private const val EV_SEEK_TO = 3

    @Volatile
    private var appContext: Context? = null
    private var session: MediaSession? = null
    private var receiverRegistered = false
    private var lastPlaying = false

    private val actionReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
            when (intent?.action) {
                ACTION_PREV -> nativeOnMediaEvent(EV_PREV, 0L)
                ACTION_PLAY_PAUSE -> nativeOnMediaEvent(EV_PLAY_PAUSE, 0L)
                ACTION_NEXT -> nativeOnMediaEvent(EV_NEXT, 0L)
            }
        }
    }

    @JvmStatic
    fun init(context: Context) {
        appContext = context.applicationContext
    }

    @Synchronized
    private fun ensureSession(): MediaSession? {
        val ctx = appContext ?: return null
        session?.let { return it }

        val nm = ctx.getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager
        if (nm != null && Build.VERSION.SDK_INT >= 26) {
            val ch = NotificationChannel(
                CHANNEL_ID,
                "Playback",
                NotificationManager.IMPORTANCE_LOW
            ).apply {
                setShowBadge(false)
                setSound(null, null)
            }
            nm.createNotificationChannel(ch)
        }

        if (!receiverRegistered) {
            val filter = IntentFilter().apply {
                addAction(ACTION_PREV)
                addAction(ACTION_PLAY_PAUSE)
                addAction(ACTION_NEXT)
            }
            if (Build.VERSION.SDK_INT >= 33) {
                ctx.registerReceiver(actionReceiver, filter, Context.RECEIVER_NOT_EXPORTED)
            } else {
                @Suppress("DEPRECATION")
                ctx.registerReceiver(actionReceiver, filter)
            }
            receiverRegistered = true
        }

        val ms = MediaSession(ctx, "featherspot")
        ms.setCallback(object : MediaSession.Callback() {
            override fun onPlay() {
                if (!lastPlaying) nativeOnMediaEvent(EV_PLAY_PAUSE, 0L)
            }

            override fun onPause() {
                if (lastPlaying) nativeOnMediaEvent(EV_PLAY_PAUSE, 0L)
            }

            override fun onStop() {
                if (lastPlaying) nativeOnMediaEvent(EV_PLAY_PAUSE, 0L)
            }

            override fun onSkipToNext() {
                nativeOnMediaEvent(EV_NEXT, 0L)
            }

            override fun onSkipToPrevious() {
                nativeOnMediaEvent(EV_PREV, 0L)
            }

            override fun onSeekTo(pos: Long) {
                nativeOnMediaEvent(EV_SEEK_TO, pos.coerceAtLeast(0L))
            }
        })
        ms.isActive = true
        session = ms
        return ms
    }

    @JvmStatic
    @Synchronized
    fun update(
        title: String,
        artist: String,
        album: String,
        durationMs: Long,
        positionMs: Long,
        playing: Boolean,
        speed: Float
    ) {
        val ctx = appContext ?: return
        val ms = ensureSession() ?: return
        lastPlaying = playing

        val metaBuilder = MediaMetadata.Builder()
            .putString(MediaMetadata.METADATA_KEY_TITLE, title)
            .putString(MediaMetadata.METADATA_KEY_ARTIST, artist)
        if (album.isNotEmpty()) {
            metaBuilder.putString(MediaMetadata.METADATA_KEY_ALBUM, album)
        }
        if (durationMs > 0L) {
            metaBuilder.putLong(MediaMetadata.METADATA_KEY_DURATION, durationMs)
        }
        ms.setMetadata(metaBuilder.build())

        val actions = PlaybackState.ACTION_PLAY or
            PlaybackState.ACTION_PAUSE or
            PlaybackState.ACTION_PLAY_PAUSE or
            PlaybackState.ACTION_SKIP_TO_NEXT or
            PlaybackState.ACTION_SKIP_TO_PREVIOUS or
            PlaybackState.ACTION_SEEK_TO
        val stateCode = if (playing) PlaybackState.STATE_PLAYING else PlaybackState.STATE_PAUSED
        val pbState = PlaybackState.Builder()
            .setActions(actions)
            .setState(stateCode, positionMs.coerceAtLeast(0L), if (playing) speed else 0f)
            .build()
        ms.setPlaybackState(pbState)

        val nm = ctx.getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager ?: return
        val flags = PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        val launchIntent = Intent(ctx, FeatherspotActivity::class.java).apply {
            this.flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
        }
        val contentPi = PendingIntent.getActivity(ctx, 0, launchIntent, flags)
        val prevPi = PendingIntent.getBroadcast(ctx, 1, Intent(ACTION_PREV).setPackage(ctx.packageName), flags)
        val togglePi = PendingIntent.getBroadcast(ctx, 2, Intent(ACTION_PLAY_PAUSE).setPackage(ctx.packageName), flags)
        val nextPi = PendingIntent.getBroadcast(ctx, 3, Intent(ACTION_NEXT).setPackage(ctx.packageName), flags)

        val toggleIcon = if (playing) android.R.drawable.ic_media_pause else android.R.drawable.ic_media_play
        val toggleLabel = if (playing) "Pause" else "Play"

        @Suppress("DEPRECATION")
        val notif = Notification.Builder(ctx, CHANNEL_ID)
            .setSmallIcon(android.R.drawable.ic_media_play)
            .setContentTitle(title)
            .setContentText(artist)
            .setSubText(album.ifEmpty { null })
            .setContentIntent(contentPi)
            .setOngoing(playing)
            .setVisibility(Notification.VISIBILITY_PUBLIC)
            .addAction(android.R.drawable.ic_media_previous, "Previous", prevPi)
            .addAction(toggleIcon, toggleLabel, togglePi)
            .addAction(android.R.drawable.ic_media_next, "Next", nextPi)
            .setStyle(
                Notification.MediaStyle()
                    .setMediaSession(ms.sessionToken)
                    .setShowActionsInCompactView(0, 1, 2)
            )
            .build()
        try {
            nm.notify(NOTIFICATION_ID, notif)
        } catch (_: SecurityException) {
            // POST_NOTIFICATIONS not granted yet; MediaSession still stays active.
        }
    }

    @JvmStatic
    @Synchronized
    fun release() {
        val ctx = appContext
        session?.let {
            it.isActive = false
            it.release()
        }
        session = null
        if (ctx != null) {
            val nm = ctx.getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager
            nm?.cancel(NOTIFICATION_ID)
            if (receiverRegistered) {
                try {
                    ctx.unregisterReceiver(actionReceiver)
                } catch (_: Exception) {
                }
                receiverRegistered = false
            }
        }
    }

    @JvmStatic
    private external fun nativeOnMediaEvent(kind: Int, posMs: Long)
}
