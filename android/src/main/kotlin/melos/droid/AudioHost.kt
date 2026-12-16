package melos.droid

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.media.AudioAttributes
import android.media.AudioFocusRequest
import android.media.AudioManager
import android.media.MediaMetadata
import android.media.session.MediaSession
import android.media.session.PlaybackState
import android.os.Build
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.launch
import melos.host.Log
import melos.player.Player
import melos.player.Status
import melos.player.VlcEngine
import java.util.concurrent.CopyOnWriteArraySet

// Системная интеграция звука на Android: AudioFocus (USAGE_MEDIA/CONTENT_TYPE_MUSIC),
// реакция на отключение наушников (BECOMING_NOISY), MediaSession и запуск PlaybackService.
object AudioHost {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val engines = CopyOnWriteArraySet<VlcEngine>()

    private lateinit var app: Context
    private lateinit var audioManager: AudioManager
    private var focusRequest: AudioFocusRequest? = null
    private var mediaSession: MediaSession? = null
    @Volatile private var initialized = false
    @Volatile private var hasFocus = false
    @Volatile private var resumeAfterTransientLoss = false
    @Volatile private var duckFactor = 1f

    val sessionToken: MediaSession.Token? get() = mediaSession?.sessionToken

    private val noisyReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
            if (intent?.action == AudioManager.ACTION_AUDIO_BECOMING_NOISY && Player.status.value == Status.PLAYING) {
                Log.i("AudioHost", "Наушники отключены — пауза")
                Player.toggle()
            }
        }
    }

    private val focusListener = AudioManager.OnAudioFocusChangeListener { change ->
        when (change) {
            AudioManager.AUDIOFOCUS_GAIN -> {
                hasFocus = true
                setDuck(1f)
                if (resumeAfterTransientLoss && Player.status.value == Status.PAUSED) {
                    resumeAfterTransientLoss = false
                    Player.toggle()
                }
            }
            AudioManager.AUDIOFOCUS_LOSS_TRANSIENT_CAN_DUCK -> {
                // Кратковременное уведомление — приглушаем до 30%, затем возвращаем ровно 100%
                setDuck(0.3f)
            }
            AudioManager.AUDIOFOCUS_LOSS_TRANSIENT -> {
                hasFocus = false
                if (Player.status.value == Status.PLAYING) {
                    resumeAfterTransientLoss = true
                    Player.toggle()
                }
            }
            AudioManager.AUDIOFOCUS_LOSS -> {
                hasFocus = false
                resumeAfterTransientLoss = false
                setDuck(1f)
                if (Player.status.value == Status.PLAYING) Player.toggle()
            }
        }
    }

    fun init(context: Context) {
        if (initialized) return
        initialized = true
        app = context.applicationContext
        audioManager = app.getSystemService(Context.AUDIO_SERVICE) as AudioManager

        val attrs = AudioAttributes.Builder()
            .setUsage(AudioAttributes.USAGE_MEDIA)
            .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
            .build()
        focusRequest = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
            .setAudioAttributes(attrs)
            .setAcceptsDelayedFocusGain(true)
            .setWillPauseWhenDucked(false)
            .setOnAudioFocusChangeListener(focusListener)
            .build()

        val filter = IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            app.registerReceiver(noisyReceiver, filter, Context.RECEIVER_NOT_EXPORTED)
        } else {
            @Suppress("DEPRECATION")
            app.registerReceiver(noisyReceiver, filter)
        }

        mediaSession = MediaSession(app, "MelosMediaSession").apply {
            setCallback(object : MediaSession.Callback() {
                override fun onPlay() { if (Player.status.value != Status.PLAYING) Player.toggle() }
                override fun onPause() { if (Player.status.value == Status.PLAYING) Player.toggle() }
                override fun onSkipToNext() { Player.next() }
                override fun onSkipToPrevious() { Player.prev() }
                override fun onStop() { Player.stop() }
                override fun onSeekTo(pos: Long) { Player.seek(pos) }
            })
            isActive = true
        }

        scope.launch {
            combine(Player.current, Player.status, Player.time, Player.length) { t, s, pos, len ->
                Triple(t, s, pos to len)
            }.collect { (track, status, timing) ->
                updateMediaSession(track?.fullTitle, track?.artists, track?.albumName, status, timing.first, timing.second)
                when (status) {
                    Status.OPENING, Status.BUFFERING, Status.PLAYING -> PlaybackService.sync(app, active = true)
                    Status.PAUSED -> if (track != null) PlaybackService.sync(app, active = true)
                    Status.IDLE, Status.ENDED, Status.ERROR -> {
                        if (track == null || status == Status.IDLE) {
                            abandonFocus()
                            PlaybackService.sync(app, active = false)
                        } else {
                            PlaybackService.sync(app, active = true)
                        }
                    }
                }
            }
        }
    }

    internal fun registerEngine(engine: VlcEngine) {
        engines += engine
        engine.setDuckFactor(duckFactor)
    }

    internal fun unregisterEngine(engine: VlcEngine) {
        engines -= engine
    }

    private fun setDuck(factor: Float) {
        duckFactor = factor
        engines.forEach { it.setDuckFactor(factor) }
    }

    fun requestFocusForPlayback(): Boolean {
        if (!initialized) return true
        val req = focusRequest ?: return true
        val res = audioManager.requestAudioFocus(req)
        hasFocus = (res == AudioManager.AUDIOFOCUS_REQUEST_GRANTED)
        if (hasFocus) setDuck(1f)
        return hasFocus
    }

    fun abandonFocus() {
        if (!initialized || !hasFocus) return
        focusRequest?.let { audioManager.abandonAudioFocusRequest(it) }
        hasFocus = false
        resumeAfterTransientLoss = false
    }

    private fun updateMediaSession(
        title: String?,
        artist: String?,
        album: String?,
        status: Status,
        posMs: Long,
        lenMs: Long,
    ) {
        val session = mediaSession ?: return
        if (title != null) {
            session.setMetadata(
                MediaMetadata.Builder()
                    .putString(MediaMetadata.METADATA_KEY_TITLE, title)
                    .putString(MediaMetadata.METADATA_KEY_ARTIST, artist.orEmpty())
                    .putString(MediaMetadata.METADATA_KEY_ALBUM, album.orEmpty())
                    .putLong(MediaMetadata.METADATA_KEY_DURATION, lenMs.coerceAtLeast(0L))
                    .build()
            )
        }
        val state = when (status) {
            Status.PLAYING -> PlaybackState.STATE_PLAYING
            Status.PAUSED -> PlaybackState.STATE_PAUSED
            Status.OPENING, Status.BUFFERING -> PlaybackState.STATE_BUFFERING
            Status.ERROR -> PlaybackState.STATE_ERROR
            Status.IDLE, Status.ENDED -> PlaybackState.STATE_STOPPED
        }
        val actions = PlaybackState.ACTION_PLAY or
            PlaybackState.ACTION_PAUSE or
            PlaybackState.ACTION_PLAY_PAUSE or
            PlaybackState.ACTION_SKIP_TO_NEXT or
            PlaybackState.ACTION_SKIP_TO_PREVIOUS or
            PlaybackState.ACTION_SEEK_TO or
            PlaybackState.ACTION_STOP
        session.setPlaybackState(
            PlaybackState.Builder()
                .setActions(actions)
                .setState(state, posMs.coerceAtLeast(0L), if (status == Status.PLAYING) 1f else 0f)
                .build()
        )
    }
}
