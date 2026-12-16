package melos.player

import android.net.Uri
import android.system.Os
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import melos.droid.AudioHost
import melos.droid.Droid
import melos.host.Log
import org.videolan.libvlc.LibVLC
import org.videolan.libvlc.Media
import org.videolan.libvlc.MediaPlayer
import org.videolan.libvlc.interfaces.IMedia
import java.io.File
import java.net.URI
import kotlin.math.pow
import kotlin.math.roundToInt

enum class Status { IDLE, OPENING, BUFFERING, PLAYING, PAUSED, ENDED, ERROR }

/** Параметры реального аудиопотока, открытого в libVLC на Android. */
data class AudioStreamInfo(
    val codec: String,
    val sampleRateHz: Int,
    val channels: Int,
    val bitrateKbps: Int,
    val aout: String,
    val vlcVolume: Int,
    val eqActive: Boolean,
) {
    fun summary(): String = buildList {
        if (codec.isNotBlank()) add(codec)
        if (sampleRateHz > 0) {
            val khz = if (sampleRateHz % 1000 == 0) "${sampleRateHz / 1000}" else "%.1f".format(sampleRateHz / 1000.0)
            add("$khz кГц")
        }
        if (bitrateKbps > 0 && codec != "FLAC") add("$bitrateKbps кбит/с")
        add(aout)
        if (eqActive) add("EQ")
        add("$vlcVolume%")
    }.joinToString(" · ")

    fun compactSummary(): String = buildList {
        if (codec.isNotBlank()) add(codec)
        if (sampleRateHz > 0) {
            val khz = if (sampleRateHz % 1000 == 0) "${sampleRateHz / 1000}" else "%.1f".format(sampleRateHz / 1000.0)
            add("$khz кГц")
        }
        if (bitrateKbps > 0 && codec != "FLAC") add("$bitrateKbps кбит/с")
        if (eqActive) add("EQ")
        add("$vlcVolume%")
    }.joinToString(" · ")
}

// Движок на libVLC (Android): прямой вывод в AudioTrack с 28-битным SoXR-ресемплером (quality=4),
// unity-громкостью 100% (0 дБ, без скрытого ReplayGain и scaletempo) и родным 10-полосным эквалайзером libVLC (1:1 с Mac).
class VlcEngine(tap: Boolean, silent: Boolean = false) {

    companion object {
        val found: Boolean = true
        // Профиль эквалайзера, перенесённый с Mac Melos (10 полос VLC: 60..16000 Гц, preamp в шкале VLC где 12 = 0 дБ)
        const val MAC_EQ_PREAMP: Float = 6.0f
        val MAC_EQ_AMPS: List<Float> = listOf(7f, 6f, 0f, -1f, 2f, 8f, 4f, 4f, 5f, 3f)

        fun rediscover(): Boolean = found

        private val _liveAudioInfo = MutableStateFlow<AudioStreamInfo?>(null)
        val liveAudioInfo = _liveAudioInfo.asStateFlow()

        init {
            // libVLC сериализует полосы эквалайзера через snprintf("%f"), а парсит с точкой — фиксируем C-локаль
            runCatching { Os.setenv("LC_NUMERIC", "C", true) }
        }

        /** Эквалайзер libVLC за [PlayerEqualizer] — Player.kt не знает про платформу. */
        private class VlcEq(val native: MediaPlayer.Equalizer) : PlayerEqualizer {
            override fun bandCount() = MediaPlayer.Equalizer.getBandCount()
            override fun setPreamp(v: Float) { native.setPreAmp(v) }
            override fun setAmps(a: FloatArray) {
                val n = MediaPlayer.Equalizer.getBandCount()
                for (b in 0 until n) native.setAmp(b, a.getOrElse(b) { 0f })
            }
            override fun amps(): FloatArray = FloatArray(MediaPlayer.Equalizer.getBandCount()) { native.getAmp(it) }
            override fun preamp(): Float = native.getPreAmp()
        }

        object EqFactory {
            fun newEqualizer(): PlayerEqualizer = VlcEq(MediaPlayer.Equalizer.create())
            fun newEqualizer(name: String): PlayerEqualizer? {
                if (name.equals("Mac", ignoreCase = true)) {
                    return VlcEq(MediaPlayer.Equalizer.create()).apply {
                        setPreamp(MAC_EQ_PREAMP)
                        setAmps(MAC_EQ_AMPS.toFloatArray())
                    }
                }
                val count = runCatching { MediaPlayer.Equalizer.getPresetCount() }.getOrDefault(0)
                for (i in 0 until count) {
                    if (MediaPlayer.Equalizer.getPresetName(i).equals(name, ignoreCase = true)) {
                        return VlcEq(MediaPlayer.Equalizer.createFromPreset(i))
                    }
                }
                return null
            }
            fun presets(): List<String> = runCatching {
                val count = MediaPlayer.Equalizer.getPresetCount()
                listOf("Mac") + (0 until count).mapNotNull { MediaPlayer.Equalizer.getPresetName(it) }
            }.getOrDefault(listOf("Mac"))
            fun bands(): List<Float> = runCatching {
                val count = MediaPlayer.Equalizer.getBandCount()
                FloatArray(count) { MediaPlayer.Equalizer.getBandFrequency(it) }.toList()
            }.getOrDefault(listOf(60f, 170f, 310f, 600f, 1000f, 3000f, 6000f, 12000f, 14000f, 16000f))
        }

        val factory: EqSupport get() = EqSupport
        object EqSupport { fun equalizer(): EqFactory = EqFactory }
        fun preset(name: String): PlayerEqualizer? = EqFactory.newEqualizer(name)
        val presets: List<String> get() = EqFactory.presets()
        val bands: List<Float> get() = EqFactory.bands()
        fun version(): String = runCatching { LibVLC.version() }.getOrDefault("?")

        internal fun prettyCodec(raw: String?): String {
            val c = raw?.trim()?.lowercase().orEmpty()
            return when {
                "flac" in c -> "FLAC"
                "alac" in c -> "ALAC"
                "mp4a" in c || "aac" in c -> "AAC"
                "opus" in c -> "Opus"
                "vorb" in c -> "Vorbis"
                "mpga" in c || "mp3" in c || "mpeg audio" in c -> "MP3"
                "pcm" in c || c == "s16l" || c == "s24l" || c == "f32l" -> "PCM"
                c.isNotBlank() -> c.uppercase()
                else -> ""
            }
        }
    }

    // LibVLC мутирует переданный список опций — обязан быть ArrayList.
    // Не вешаем внешний DynamicsProcessing на сессию libVLC: audiotrack.c создаёт свой, а чужой ломает AudioTrack_New (0 фреймов).
    private val lib: LibVLC = LibVLC(
        Droid.app,
        arrayListOf(
            "--aout=audiotrack",
            "--audio-replay-gain-mode=none",
            "--no-audio-replay-gain-peak-protection",
            "--no-audio-time-stretch",
            "--audio-resampler=soxr",
            "--soxr-resampler-quality=4",
            "--no-video",
            "--no-spu",
            "--no-osd",
            "--no-stats",
            "--no-lua",
            "--no-video-title-show",
            "--http-reconnect",
            "--network-caching=2000",
        ),
    )
    val player: MediaPlayer = MediaPlayer(lib)

    private val _status = MutableStateFlow(Status.IDLE); val status = _status.asStateFlow()
    private val _time = MutableStateFlow(0L); val time = _time.asStateFlow()
    private val _length = MutableStateFlow(0L); val length = _length.asStateFlow()
    private val _meta = MutableStateFlow<String?>(null); val nowPlaying = _meta.asStateFlow()

    @Volatile var onFinished: () -> Unit = {}
    @Volatile var onError: () -> Unit = {}

    /** Прямой вывод AudioTrack: не вызываем десктопный фолбэк Player.kt, а кроссфейд ведём через [fadeK]. */
    val tapping: Boolean get() = true
    val bufferedMs: Long get() = 0
    val pcmEq = PcmEqualizer(44100, 2)
    @Volatile var feedAnalyzer: Boolean = true

    @Volatile private var baseVolume: Int = if (silent) 0 else 100
    @Volatile private var duckFactor: Float = 1f
    @Volatile private var activeEq: MediaPlayer.Equalizer? = null
    @Volatile private var released: Boolean = false

    /** Кроссфейд 0..1 поверх громкости: компенсируем кубическую шкалу VLC корнем 3-й степени. */
    @Volatile
    var fadeK: Float = 1f
        set(value) {
            val clamped = value.coerceIn(0f, 1f)
            if (field != clamped) {
                field = clamped
                applyVolumeNow()
            }
        }

    init {
        AudioHost.registerEngine(this)
        runCatching { player.setAudioOutput("audiotrack") }
        player.setEventListener { event ->
            when (event.type) {
                MediaPlayer.Event.Opening -> {
                    _status.value = Status.OPENING
                    _meta.value = null
                    applyVolumeNow()
                }
                MediaPlayer.Event.Buffering -> {
                    if (event.buffering < 100f && _status.value !in setOf(Status.PLAYING, Status.PAUSED)) {
                        _status.value = Status.BUFFERING
                    }
                }
                MediaPlayer.Event.Playing -> {
                    _status.value = Status.PLAYING
                    // Android libVLC может сбросить volume при пересоздании AudioTrack — гарантированно держим 100%
                    applyVolumeNow()
                    publishAudioInfo()
                }
                MediaPlayer.Event.ESAdded -> {
                    applyVolumeNow()
                    publishAudioInfo()
                }
                MediaPlayer.Event.Paused -> _status.value = Status.PAUSED
                MediaPlayer.Event.Stopped -> {
                    if (_status.value != Status.ENDED && _status.value != Status.ERROR) _status.value = Status.IDLE
                }
                MediaPlayer.Event.EndReached -> {
                    _status.value = Status.ENDED
                    onFinished()
                }
                MediaPlayer.Event.EncounteredError -> {
                    _status.value = Status.ERROR
                    onError()
                }
                MediaPlayer.Event.TimeChanged -> _time.value = event.timeChanged
                MediaPlayer.Event.LengthChanged -> if (event.lengthChanged > 0) _length.value = event.lengthChanged
            }
        }
    }

    internal fun setDuckFactor(factor: Float) {
        duckFactor = factor.coerceIn(0.15f, 1f)
        applyVolumeNow()
    }

    private fun targetVlcVolume(): Int {
        val base = baseVolume.coerceIn(0, 150)
        val k = (fadeK * duckFactor).coerceIn(0f, 1f)
        if (k >= 0.999f) return base
        // Компенсация кубической кривой libVLC при кроссфейде или ducking
        return (base * k.toDouble().pow(1.0 / 3.0)).roundToInt().coerceIn(0, 150)
    }

    private fun applyVolumeNow() {
        if (released) return
        val v = targetVlcVolume()
        runCatching {
            if (player.volume != v) player.volume = v
        }
    }

    private fun publishAudioInfo() {
        if (released || !feedAnalyzer) return
        runCatching {
            val media = player.media ?: return
            var codec = ""
            var rate = 0
            var ch = 0
            var kbps = 0
            try {
                val count = media.trackCount
                for (i in 0 until count) {
                    val tr = media.getTrack(i)
                    if (tr is IMedia.AudioTrack) {
                        codec = prettyCodec(tr.codec ?: tr.originalCodec)
                        rate = tr.rate
                        ch = tr.channels
                        kbps = if (tr.bitrate > 0) tr.bitrate / 1000 else 0
                        break
                    }
                }
            } finally {
                media.release()
            }
            val actualVol = player.volume.takeIf { it >= 0 } ?: targetVlcVolume()
            val info = AudioStreamInfo(
                codec = codec,
                sampleRateHz = rate,
                channels = ch,
                bitrateKbps = kbps,
                aout = "AudioTrack",
                vlcVolume = actualVol,
                eqActive = activeEq != null,
            )
            if (_liveAudioInfo.value != info) {
                _liveAudioInfo.value = info
                val msg = "Поток: ${info.summary()} (ch=$ch, eq=${info.eqActive})"
                Log.i("VlcAudio", msg)
                android.util.Log.i("VlcAudio", msg)
            }
        }
    }

    fun play(mrl: String, startMs: Long = 0) {
        if (released) return
        _time.value = startMs
        _length.value = 0
        AudioHost.requestFocusForPlayback()
        // Локальные file:// открываем путём, сетевые http/https — только через Uri (String заворачивается в file://)
        val media = if (mrl.startsWith("file://")) {
            val path = runCatching { File(URI(mrl)).path }.getOrElse { mrl.removePrefix("file://") }
            Media(lib, path)
        } else {
            Media(lib, Uri.parse(mrl))
        }.apply {
            setHWDecoderEnabled(false, false)
            addOption(":audio-replay-gain-mode=none")
            addOption(":no-audio-replay-gain-peak-protection")
            addOption(":no-audio-time-stretch")
            addOption(":http-reconnect")
            addOption(":network-caching=2000")
            addOption(":http-user-agent=Mozilla/5.0 Melos")
            if (startMs > 0) addOption(":start-time=${startMs / 1000.0}")
        }
        try {
            player.media = media
        } finally {
            // MediaPlayer удерживает свою нативную ссылку на media — освобождаем Java-обёртку
            media.release()
        }
        // Родной 10-полосный эквалайзер libVLC (идентичен Mac) применяем один раз до старта
        runCatching { player.setEqualizer(activeEq) }
        player.play()
        applyVolumeNow()
    }

    fun pause() {
        if (released) return
        player.pause()
    }

    fun resume() {
        if (released) return
        AudioHost.requestFocusForPlayback()
        player.play()
        applyVolumeNow()
    }

    fun stop() {
        if (released) return
        player.stop()
        if (feedAnalyzer) _liveAudioInfo.value = null
    }

    fun seek(ms: Long) {
        if (released) return
        _time.value = ms
        player.time = ms
    }

    fun setVolume(v: Int) {
        baseVolume = v.coerceIn(0, 150)
        applyVolumeNow()
    }

    fun setEqualizer(eq: PlayerEqualizer?) {
        activeEq = (eq as? VlcEq)?.native
        if (!released) {
            runCatching { player.setEqualizer(activeEq) }
            publishAudioInfo()
        }
    }

    fun release() {
        if (released) return
        released = true
        AudioHost.unregisterEngine(this)
        if (feedAnalyzer) _liveAudioInfo.value = null
        runCatching { player.setEventListener(null) }
        runCatching { player.stop() }
        runCatching { player.release() }
        runCatching { lib.release() }
    }
}
