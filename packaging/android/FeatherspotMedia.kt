package io.github.kagarimimi2026.featherspot

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.media.MediaMetadata
import android.media.session.MediaSession
import android.media.session.PlaybackState
import android.os.Build
import android.os.Handler
import android.os.Looper
import java.net.HttpURLConnection
import java.net.URL
import java.util.concurrent.Executors

/**
 * Native Android [MediaSession] and [Notification.MediaStyle] bridge for featherspot,
 * including asynchronous album-art loading for the lock screen and Quick Settings media card.
 */
object FeatherspotMedia {
    internal const val CHANNEL_ID = "featherspot_playback"
    internal const val NOTIFICATION_ID = 1001
    private const val ACTION_PREV = "io.github.kagarimimi2026.featherspot.MEDIA_PREV"
    private const val ACTION_PLAY_PAUSE = "io.github.kagarimimi2026.featherspot.MEDIA_PLAY_PAUSE"
    private const val ACTION_NEXT = "io.github.kagarimimi2026.featherspot.MEDIA_NEXT"

    private const val EV_PLAY_PAUSE = 0
    private const val EV_NEXT = 1
    private const val EV_PREV = 2
    private const val EV_SEEK_TO = 3

    private data class Snapshot(
        val title: String,
        val artist: String,
        val album: String,
        val artUrl: String,
        val durationMs: Long,
        val positionMs: Long,
        val playing: Boolean,
        val speed: Float,
    )

    @Volatile
    private var appContext: Context? = null
    private var session: MediaSession? = null
    private var receiverRegistered = false
    @Volatile
    private var lastPlaying = false
    private var lastSnapshot: Snapshot? = null
    private var lastNotification: Notification? = null
    private var cachedArtUrl: String = ""
    private var cachedArt: Bitmap? = null
    private val artExecutor = Executors.newSingleThreadExecutor()

    internal fun isPlaying(): Boolean = lastPlaying

    @Synchronized
    internal fun currentNotification(ctx: Context): Notification {
        lastNotification?.let { return it }
        appContext = ctx.applicationContext
        val ms = ensureSession()
        val snap = lastSnapshot ?: Snapshot("featherspot", "Playing", "", "", 0L, 0L, true, 1f)
        return buildNotification(ctx, snap, cachedArt, ms?.sessionToken).also {
            lastNotification = it
        }
    }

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
        }, Handler(Looper.getMainLooper()))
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
        artUrl: String,
        durationMs: Long,
        positionMs: Long,
        playing: Boolean,
        speed: Float
    ) {
        val snap = Snapshot(title, artist, album, artUrl, durationMs, positionMs, playing, speed)
        lastSnapshot = snap
        lastPlaying = playing

        if (artUrl != cachedArtUrl) {
            cachedArtUrl = artUrl
            cachedArt = null
            if (artUrl.isNotEmpty()) {
                fetchArtworkAsync(artUrl)
            }
        }

        publish(snap, cachedArt)
    }

    private fun fetchArtworkAsync(url: String) {
        artExecutor.execute {
            val bmp = try {
                val conn = (URL(url).openConnection() as HttpURLConnection).apply {
                    connectTimeout = 8000
                    readTimeout = 8000
                    instanceFollowRedirects = true
                }
                try {
                    conn.inputStream.use { stream ->
                        BitmapFactory.decodeStream(stream)
                    }
                } finally {
                    conn.disconnect()
                }
            } catch (_: Exception) {
                null
            } ?: return@execute

            synchronized(this) {
                if (cachedArtUrl != url) return@synchronized
                cachedArt = bmp
                lastSnapshot?.let { publish(it, bmp) }
            }
        }
    }

    @Synchronized
    private fun publish(snap: Snapshot, art: Bitmap?) {
        val ctx = appContext ?: return
        val ms = ensureSession() ?: return

        val metaBuilder = MediaMetadata.Builder()
            .putString(MediaMetadata.METADATA_KEY_TITLE, snap.title)
            .putString(MediaMetadata.METADATA_KEY_ARTIST, snap.artist)
        if (snap.album.isNotEmpty()) {
            metaBuilder.putString(MediaMetadata.METADATA_KEY_ALBUM, snap.album)
        }
        if (snap.durationMs > 0L) {
            metaBuilder.putLong(MediaMetadata.METADATA_KEY_DURATION, snap.durationMs)
        }
        if (art != null) {
            metaBuilder.putBitmap(MediaMetadata.METADATA_KEY_ALBUM_ART, art)
            metaBuilder.putBitmap(MediaMetadata.METADATA_KEY_ART, art)
        }
        ms.setMetadata(metaBuilder.build())

        val actions = PlaybackState.ACTION_PLAY or
            PlaybackState.ACTION_PAUSE or
            PlaybackState.ACTION_PLAY_PAUSE or
            PlaybackState.ACTION_SKIP_TO_NEXT or
            PlaybackState.ACTION_SKIP_TO_PREVIOUS or
            PlaybackState.ACTION_SEEK_TO
        val stateCode = if (snap.playing) PlaybackState.STATE_PLAYING else PlaybackState.STATE_PAUSED
        val pbState = PlaybackState.Builder()
            .setActions(actions)
            .setState(stateCode, snap.positionMs.coerceAtLeast(0L), if (snap.playing) snap.speed else 0f)
            .build()
        ms.setPlaybackState(pbState)

        val notification = buildNotification(ctx, snap, art, ms.sessionToken)
        lastNotification = notification

        val nm = ctx.getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager
        if (snap.playing) {
            if (!FeatherspotPlaybackService.isRunning) {
                val started = FeatherspotPlaybackService.start(ctx)
                if (!started) {
                    notifySafe(nm, notification)
                }
            } else {
                notifySafe(nm, notification)
            }
        } else {
            notifySafe(nm, notification)
            FeatherspotPlaybackService.detach(ctx)
        }
    }

    private fun notifySafe(nm: NotificationManager?, notification: Notification) {
        if (nm == null) return
        try {
            nm.notify(NOTIFICATION_ID, notification)
        } catch (_: SecurityException) {
            // POST_NOTIFICATIONS not granted yet; MediaSession still stays active.
        }
    }

    private fun buildNotification(
        ctx: Context,
        snap: Snapshot,
        art: Bitmap?,
        token: MediaSession.Token?
    ): Notification {
        val flags = PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        val launchIntent = Intent(ctx, FeatherspotActivity::class.java).apply {
            this.flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
        }
        val contentPi = PendingIntent.getActivity(ctx, 0, launchIntent, flags)
        val prevPi = PendingIntent.getBroadcast(ctx, 1, Intent(ACTION_PREV).setPackage(ctx.packageName), flags)
        val togglePi = PendingIntent.getBroadcast(ctx, 2, Intent(ACTION_PLAY_PAUSE).setPackage(ctx.packageName), flags)
        val nextPi = PendingIntent.getBroadcast(ctx, 3, Intent(ACTION_NEXT).setPackage(ctx.packageName), flags)

        val toggleIcon = if (snap.playing) android.R.drawable.ic_media_pause else android.R.drawable.ic_media_play
        val toggleLabel = if (snap.playing) "Pause" else "Play"

        @Suppress("DEPRECATION")
        val builder = Notification.Builder(ctx, CHANNEL_ID)
            .setSmallIcon(android.R.drawable.ic_media_play)
            .setContentTitle(snap.title)
            .setContentText(snap.artist)
            .setSubText(snap.album.ifEmpty { null })
            .setContentIntent(contentPi)
            .setOngoing(snap.playing)
            .setVisibility(Notification.VISIBILITY_PUBLIC)
            .addAction(android.R.drawable.ic_media_previous, "Previous", prevPi)
            .addAction(toggleIcon, toggleLabel, togglePi)
            .addAction(android.R.drawable.ic_media_next, "Next", nextPi)
        if (token != null) {
            builder.setStyle(
                Notification.MediaStyle()
                    .setMediaSession(token)
                    .setShowActionsInCompactView(0, 1, 2)
            )
        }
        if (art != null) {
            builder.setLargeIcon(art)
        }
        return builder.build()
    }

    @JvmStatic
    @Synchronized
    fun release() {
        val ctx = appContext
        lastPlaying = false
        lastSnapshot = null
        lastNotification = null
        cachedArtUrl = ""
        cachedArt = null
        session?.let {
            it.isActive = false
            it.release()
        }
        session = null
        if (ctx != null) {
            FeatherspotPlaybackService.stop(ctx)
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
