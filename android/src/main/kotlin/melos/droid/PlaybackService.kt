package melos.droid

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.net.wifi.WifiManager
import android.os.Build
import android.os.IBinder
import android.os.PowerManager
import melos.host.Log
import melos.player.Player
import melos.player.Status
import melos.player.VlcEngine

// Foreground-сервис воспроизведения: удерживает CPU и Wi-Fi при заблокированном экране,
// чтобы Android 15 / HyperOS не душил декодирование FLAC и не ронял звук в фоне.
class PlaybackService : Service() {

    companion object {
        private const val CHANNEL_ID = "melos_playback"
        private const val NOTIF_ID = 1001
        private const val ACTION_SYNC = "melos.action.SYNC"
        private const val ACTION_TOGGLE = "melos.action.TOGGLE"
        private const val ACTION_PREV = "melos.action.PREV"
        private const val ACTION_NEXT = "melos.action.NEXT"
        private const val ACTION_STOP = "melos.action.STOP"

        fun sync(context: Context, active: Boolean) {
            val intent = Intent(context, PlaybackService::class.java).apply {
                action = if (active) ACTION_SYNC else ACTION_STOP
            }
            runCatching {
                if (active) context.startForegroundService(intent)
                else context.stopService(intent)
            }.onFailure {
                Log.w("PlaybackService", "sync($active): ${it.message}")
            }
        }
    }

    private var wakeLock: PowerManager.WakeLock? = null
    private var wifiLock: WifiManager.WifiLock? = null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        ensureChannel()
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_TOGGLE -> Player.toggle()
            ACTION_PREV -> Player.prev()
            ACTION_NEXT -> Player.next()
            ACTION_STOP -> {
                releaseLocks()
                stopForeground(STOP_FOREGROUND_REMOVE)
                stopSelf()
                return START_NOT_STICKY
            }
        }
        val status = Player.status.value
        val playing = status == Status.PLAYING || status == Status.OPENING || status == Status.BUFFERING
        if (playing) acquireLocks() else releaseLocks()

        val notif = buildNotification(playing)
        runCatching {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                startForeground(NOTIF_ID, notif, ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK)
            } else {
                startForeground(NOTIF_ID, notif)
            }
        }.onFailure {
            Log.w("PlaybackService", "startForeground: ${it.message}")
        }
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        releaseLocks()
        super.onDestroy()
    }

    private fun acquireLocks() {
        if (wakeLock == null) {
            val pm = getSystemService(Context.POWER_SERVICE) as PowerManager
            wakeLock = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "Melos:Playback").apply {
                setReferenceCounted(false)
            }
        }
        if (wakeLock?.isHeld != true) runCatching { wakeLock?.acquire(4 * 60 * 60 * 1000L) }

        if (wifiLock == null) {
            val wm = applicationContext.getSystemService(Context.WIFI_SERVICE) as WifiManager
            val mode = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) WifiManager.WIFI_MODE_FULL_LOW_LATENCY
            else @Suppress("DEPRECATION") WifiManager.WIFI_MODE_FULL_HIGH_PERF
            wifiLock = wm.createWifiLock(mode, "Melos:Stream").apply { setReferenceCounted(false) }
        }
        if (wifiLock?.isHeld != true) runCatching { wifiLock?.acquire() }
    }

    private fun releaseLocks() {
        runCatching { if (wakeLock?.isHeld == true) wakeLock?.release() }
        runCatching { if (wifiLock?.isHeld == true) wifiLock?.release() }
    }

    private fun ensureChannel() {
        val nm = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        if (nm.getNotificationChannel(CHANNEL_ID) != null) return
        val ch = NotificationChannel(CHANNEL_ID, "Воспроизведение Melos", NotificationManager.IMPORTANCE_LOW).apply {
            setShowBadge(false)
            lockscreenVisibility = Notification.VISIBILITY_PUBLIC
        }
        nm.createNotificationChannel(ch)
    }

    private fun servicePending(action: String, code: Int): PendingIntent {
        val i = Intent(this, PlaybackService::class.java).setAction(action)
        return PendingIntent.getService(this, code, i, PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE)
    }

    private fun buildNotification(playing: Boolean): Notification {
        val track = Player.current.value
        val quality = VlcEngine.liveAudioInfo.value?.summary()
        val subtitle = listOfNotNull(track?.artists?.takeIf { it.isNotBlank() }, quality).joinToString(" · ")
        val openApp = PendingIntent.getActivity(
            this,
            0,
            Intent(this, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val style = Notification.MediaStyle()
            .setShowActionsInCompactView(0, 1, 2)
            .also { st -> AudioHost.sessionToken?.let { st.setMediaSession(it) } }
        return Notification.Builder(this, CHANNEL_ID)
            .setSmallIcon(android.R.drawable.ic_media_play)
            .setContentTitle(track?.fullTitle ?: "Melos")
            .setContentText(subtitle.ifBlank { "libVLC · AudioTrack" })
            .setContentIntent(openApp)
            .setOngoing(playing)
            .setVisibility(Notification.VISIBILITY_PUBLIC)
            .addAction(Notification.Action.Builder(android.R.drawable.ic_media_previous, "Назад", servicePending(ACTION_PREV, 1)).build())
            .addAction(
                Notification.Action.Builder(
                    if (playing) android.R.drawable.ic_media_pause else android.R.drawable.ic_media_play,
                    if (playing) "Пауза" else "Играть",
                    servicePending(ACTION_TOGGLE, 2),
                ).build()
            )
            .addAction(Notification.Action.Builder(android.R.drawable.ic_media_next, "Вперёд", servicePending(ACTION_NEXT, 3)).build())
            .setStyle(style)
            .build()
    }
}
