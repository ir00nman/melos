package melos.player

import melos.core.Paths
import melos.core.json
import melos.host.Log
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.serialization.Serializable
import uk.co.caprica.vlcj.player.base.MediaPlayer
import uk.co.caprica.vlcj.player.base.MediaPlayerEventAdapter
import java.io.File
import java.io.RandomAccessFile
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.exp
import kotlin.math.ln
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt
import kotlin.math.sin
import kotlin.math.sqrt

const val SPEC_BANDS = 24
const val SPEC_MS = 4 * 256 * 1000f / 22050f              // ~46 мс

// Карта трека: заранее разобранная песня, по которой строятся анимации (доли ровно в такт, дропы заранее известны).
@Serializable
data class TrackMap(
    val durationMs: Long,
    val bpm: Float,
    val beats: List<Long>,              // моменты долей, мс
    val strength: List<Float>,          // сила доли 0..1 (по басу)
    val downbeat: List<Boolean>,        // сильная доля такта
    val energy: List<Float>,            // энергия 0..1 с шагом 100 мс
    val drops: List<Long>,              // моменты дропов, мс
    val dropEnds: List<Long>,           // где кончается «дроповая» секция
    val builds: List<Long>,             // где начинается нарастание перед каждым дропом
    val spectrum: String = "",          // полосы спектра: кадры по SPEC_MS, в каждом SPEC_BANDS байт 0..255 (Base64)
    val levels: String = "",            // громкость кадра 0..255 (Base64), тот же шаг
    val sections: List<Long> = emptyList(),      // начала частей песни (куплет, припев, проигрыш…), мс; первая — 0
    val sectionEnergy: List<Float> = emptyList(), // средняя энергия каждой части 0..1
    val dropStrength: List<Float> = emptyList(),  // сила каждого дропа 0..1 (по DropDetector); пусто — старые карты
    val features: String = "",          // полосы в дБ для анализа (не сжаты, без обрезки): байт 0..255 = −30…+54 дБ; кадры как у spectrum (Base64)
    // реальные удары барабанов из оффлайн-разбора (не сетка долей): время мс и сила 0..1; пусто — старые карты
    val kicks: List<Long> = emptyList(), val kickPower: List<Float> = emptyList(),
    val snares: List<Long> = emptyList(), val snarePower: List<Float> = emptyList(),
    val hats: List<Long> = emptyList(), val hatPower: List<Float> = emptyList(),
) {
    @kotlinx.serialization.Transient private val featBytes: ByteArray by lazy { java.util.Base64.getDecoder().decode(features) }
    @kotlinx.serialization.Transient private val specBytes: ByteArray by lazy { java.util.Base64.getDecoder().decode(spectrum) }
    @kotlinx.serialization.Transient private val levelBytes: ByteArray by lazy { java.util.Base64.getDecoder().decode(levels) }
    val hasSpectrum get() = spectrum.isNotEmpty()

    /** Пересчёт дропов с учётом синхронного текста (карта, спектр и доли те же; PCM не нужен). null — без текста. */
    fun withLyrics(lines: List<LyricLine>?): TrackMap {
        if (features.isEmpty() || beats.isEmpty()) return this
        val bars = beats.indices.filter { downbeat[it] }.map { beats[it] }
        val det = DropDetector.detect(bars, featBytes, lines, beats)
        return copy(drops = det.drops, dropEnds = det.dropEnds, builds = det.builds, dropStrength = det.strength)
    }

    /** Полосы спектра в момент ms (линейная интерполяция между кадрами) — в out[0 until SPEC_BANDS]. */
    fun spectrumAt(ms: Long, out: FloatArray) {
        val frames = specBytes.size / SPEC_BANDS
        if (frames == 0) { out.fill(0f); return }
        val f = (ms.toFloat() / SPEC_MS).coerceIn(0f, frames - 1f)
        val i0 = f.toInt(); val i1 = minOf(i0 + 1, frames - 1); val t = f - i0
        for (b in 0 until minOf(out.size, SPEC_BANDS)) {
            val a = (specBytes[i0 * SPEC_BANDS + b].toInt() and 0xff) / 255f
            val c = (specBytes[i1 * SPEC_BANDS + b].toInt() and 0xff) / 255f
            out[b] = a + (c - a) * t
        }
    }

    fun levelAt(ms: Long): Float {
        if (levelBytes.isEmpty()) return 0f
        val i = (ms / SPEC_MS).toInt().coerceIn(0, levelBytes.size - 1)
        return (levelBytes[i].toInt() and 0xff) / 255f
    }

    fun energyAt(ms: Long): Float = energy.getOrNull((ms / 100).toInt().coerceIn(0, max(0, energy.size - 1))) ?: 0f

    /** 0..1 — напряжение нарастания: от начала подводки к дропу растёт до 1 ровно к дропу. */
    fun tensionAt(ms: Long): Float {
        for (k in drops.indices) {
            val b = builds[k]; val d = drops[k]
            if (ms in b until d) { val u = (ms - b).toFloat() / max(1L, d - b); return u * u }
        }
        return 0f
    }

    /** Номер части песни в момент ms (−1 — частей нет). */
    fun sectionAt(ms: Long): Int {
        if (sections.isEmpty()) return -1
        var lo = 0; var hi = sections.size - 1
        while (lo < hi) { val mid = (lo + hi + 1) / 2; if (sections[mid] <= ms) lo = mid else hi = mid - 1 }
        return lo
    }

    /** Где начинается следующая часть (или null — это последняя). */
    fun nextSection(ms: Long): Long? = sections.getOrNull(sectionAt(ms) + 1)

    /** Длина такта около ms, мс (по сильным долям; без них — 4 доли по темпу). */
    fun barMs(ms: Long): Long {
        var lo = 0; var hi = beats.size
        while (lo < hi) { val mid = (lo + hi) / 2; if (beats[mid] <= ms) lo = mid + 1 else hi = mid }
        var a = -1; var i = lo - 1; while (i >= 0) { if (downbeat[i]) { a = i; break }; i-- }
        var b = -1; i = lo; while (i < beats.size) { if (downbeat[i]) { b = i; break }; i++ }
        return if (a >= 0 && b > a) beats[b] - beats[a] else if (bpm > 0) (240_000 / bpm).toLong() else 2000L
    }

    /** 0..1 — насколько сейчас «дроп»: внутри дроповой секции — её энергия. */
    fun dropAt(ms: Long): Float {
        for (k in drops.indices) if (ms in drops[k] until dropEnds[k]) return (0.6f + 0.4f * energyAt(ms)).coerceIn(0f, 1f)
        return 0f
    }
}

object TrackAnalysis {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val _map = MutableStateFlow<Pair<String, TrackMap>?>(null)
    val current = _map.asStateFlow()
    private var job: Job? = null
    private val cacheDir get() = File(Paths.cache, "analysis").apply { mkdirs() }

    private const val SR = 22050
    private const val SPEC_HOPS = 4                       // спектр в карту — каждые 4 хопа (~46 мс)
    private const val N = 1024
    private const val HOP = 256
    private val HOP_MS = HOP * 1000.0 / SR
    private val specLo = IntArray(SPEC_BANDS) { b -> max(1, (N / 2 * Math.pow(2.0, (b.toDouble() / SPEC_BANDS) * 8.4 - 8.4)).toInt()) }
    private val specHi = IntArray(SPEC_BANDS) { b -> min(N / 2, max(specLo[b] + 1, (N / 2 * Math.pow(2.0, ((b + 1.0) / SPEC_BANDS) * 8.4 - 8.4)).toInt())) }

    fun mapFor(mediaId: String?): TrackMap? = _map.value?.takeIf { it.first == mediaId }?.second

    @Volatile private var lyricsFor: Pair<String, List<LyricLine>>? = null
    @Volatile private var pendingId: String? = null
    private val mapLock = Any()
    private fun withPendingLyrics(mediaId: String, map: TrackMap): TrackMap =
        lyricsFor?.takeIf { it.first == mediaId }?.let { map.withLyrics(it.second) } ?: map

    private fun publish(mediaId: String, raw: TrackMap) {
        val lines = synchronized(mapLock) { lyricsFor?.takeIf { it.first == mediaId }?.second }
        val finalMap = if (lines != null) raw.withLyrics(lines) else raw
        synchronized(mapLock) {
            // если за время пересчёта с текстом успели прийти новые строки — пересчитаем ещё раз
            _map.value = mediaId to finalMap
        }
    }

    /** Синхронный текст трека: вызвать, когда текст загружен (до или после разбора — порядок не важен). Дропы пересчитываются в фоне. */
    fun applyLyrics(mediaId: String, lines: List<LyricLine>) {
        val cur = synchronized(mapLock) {
            lyricsFor = mediaId to lines
            _map.value?.takeIf { it.first == mediaId }?.second
        } ?: return
        scope.launch {
            val updated = cur.withLyrics(lines)
            synchronized(mapLock) {
                if (_map.value?.first == mediaId && lyricsFor?.first == mediaId) _map.value = mediaId to updated
            }
        }
    }
    fun applyLyricsLrc(mediaId: String, lrc: String) = applyLyrics(mediaId, Lyrics.parseLrc(lrc))

    /** Разобрать трек (из кэша или заново) — вызывается, когда поток уже открыт для воспроизведения. */
    fun request(mediaId: String, mrl: String) {
        if (_map.value?.first == mediaId || (pendingId == mediaId && job?.isActive == true)) return
        pendingId = mediaId
        job?.cancel()
        job = scope.launch {
            val cache = File(cacheDir, "${melos.core.PageCache.sha(mediaId)}.v9.json")
            val cached = runCatching { json.decodeFromString(TrackMap.serializer(), cache.readText()) }.getOrNull()
            if (cached != null) { publish(mediaId, cached); return@launch }
            val t0 = System.currentTimeMillis()
            val ctx = currentCoroutineContext()
            val map = decodeAndAnalyze(mrl) { ctx.ensureActive() } ?: run { Log.w("Analysis", "decode failed"); return@launch }
            Log.i("Analysis", "map ready in ${System.currentTimeMillis() - t0} ms: bpm=${"%.1f".format(map.bpm)} beats=${map.beats.size} drops=${map.drops.map { it / 1000 }} " +
                "sections=${map.sections.zip(map.sectionEnergy).map { (t, e) -> "${t / 1000}s/${"%.2f".format(e)}" }}")
            publish(mediaId, map)
            runCatching {
                melos.core.atomicWriteText(cache, json.encodeToString(TrackMap.serializer(), map))
                val files = cacheDir.listFiles { f -> f.isFile && f.name.endsWith(".json") }
                if (files != null && files.size > 250) files.sortedBy { it.lastModified() }.dropLast(200).forEach { it.delete() }
            }
        }
    }

    private suspend fun decodeAndAnalyze(mrl: String, checkCancel: () -> Unit): TrackMap? {
        val out = File.createTempFile("melos-analysis", ".wav", Paths.cache)
        val player: MediaPlayer = VlcEngine.nativeFactory.mediaPlayers().newMediaPlayer()
        val done = kotlinx.coroutines.CompletableDeferred<Boolean>()
        player.events().addMediaPlayerEventListener(object : MediaPlayerEventAdapter() {
            override fun finished(mp: MediaPlayer) { done.complete(true) }
            override fun error(mp: MediaPlayer) { done.complete(false) }
        })
        try {
            // VLC sout ломается от пробелов и запятых в пути без кавычек; прямые слэши работают на всех ОС
            val dst = out.absolutePath.replace('\\', '/').replace("'", "\\'")
            val sout = ":sout=#transcode{vcodec=none,acodec=s16l,channels=1,samplerate=$SR}:std{access=file,mux=wav,dst='$dst'}"
            player.media().play(mrl, sout, ":no-sout-video", ":sout-keep", ":http-user-agent=Mozilla/5.0 Melos")
            val ok = withTimeoutOrNull(180_000) { done.await() } ?: false
            delay(150)
            if (!ok) return null
            return analyzeWav(out, checkCancel)
        } finally {
            runCatching { player.controls().stop() }
            runCatching { player.release() }
            out.delete()
        }
    }

    /** Потоковый разбор WAV без загрузки 40 МБ ShortArray в кучу: читаем окнами по 256 сэмплов из 64-КБ буфера. */
    private fun analyzeWav(f: File, checkCancel: () -> Unit): TrackMap? {
        RandomAccessFile(f, "r").use { raf ->
            val fileLen = raf.length()
            if (fileLen < 20) return null
            val hdr = ByteArray(8)
            val hbb = ByteBuffer.wrap(hdr).order(ByteOrder.LITTLE_ENDIAN)
            var p = 12L
            while (p + 8L <= fileLen) {
                raf.seek(p)
                raf.readFully(hdr)
                val id = String(hdr, 0, 4)
                val size = hbb.getInt(4).toLong() and 0xFFFFFFFFL
                if (id == "data") {
                    val avail = (fileLen - p - 8L).coerceAtLeast(0L)
                    // потолок 15 мин анализа (как раньше), но читается потоком через 64-КБ буфер
                    val dataBytes = min(if (size > 0L) min(size, avail) else avail, 40_000_000L)
                    val totalSamples = (dataBytes / 2L).toInt()
                    val buf = ByteArray(65536)
                    var bufPos = 0
                    var bufLen = 0
                    var bytesLeft = dataBytes
                    fun nextShort(): Short {
                        if (bufPos + 2 > bufLen) {
                            val rem = bufLen - bufPos
                            if (rem == 1) buf[0] = buf[bufPos]
                            bufPos = 0; bufLen = rem
                            val want = min((buf.size - rem).toLong(), bytesLeft).toInt()
                            val got = if (want > 0) raf.read(buf, rem, want) else -1
                            if (got > 0) { bufLen += got; bytesLeft -= got }
                            if (bufLen < 2) return 0
                        }
                        val lo = buf[bufPos++].toInt() and 0xFF
                        val hi = buf[bufPos++].toInt()
                        return ((hi shl 8) or lo).toShort()
                    }
                    val ring = FloatArray(N)
                    var filled = false
                    return analyzeStream(totalSamples, checkCancel) { fIdx, outFrame ->
                        if (!filled) {
                            for (i in 0 until N) ring[i] = nextShort() / 32768f
                            filled = true
                        } else {
                            System.arraycopy(ring, HOP, ring, 0, N - HOP)
                            for (i in N - HOP until N) ring[i] = nextShort() / 32768f
                        }
                        System.arraycopy(ring, 0, outFrame, 0, N)
                    }
                }
                val step = 8L + size + (size and 1L)
                if (step < 8L) break
                p += step
            }
        }
        return null
    }

    fun analyze(pcm: ShortArray, checkCancel: (() -> Unit)? = null): TrackMap =
        analyzeStream(pcm.size, checkCancel) { f, outFrame ->
            val o = f * HOP
            for (i in 0 until N) outFrame[i] = pcm[o + i] / 32768f
        }

    private fun analyzeStream(totalSamples: Int, checkCancel: (() -> Unit)?, readFrame: (frameIdx: Int, outFrame: FloatArray) -> Unit): TrackMap {
        if (totalSamples < N) return TrackMap(
            durationMs = totalSamples * 1000L / SR, bpm = 120f,
            beats = emptyList(), strength = emptyList(), downbeat = emptyList(),
            energy = emptyList(), drops = emptyList(), dropEnds = emptyList(), builds = emptyList(),
        )
        val frames = max(1, (totalSamples - N) / HOP)
        val window = FloatArray(N) { (0.5 - 0.5 * cos(2 * PI * it / (N - 1))).toFloat() }
        val frameBuf = FloatArray(N)
        val re = FloatArray(N); val im = FloatArray(N)
        val prev = FloatArray(N / 2)
        val magBuf = FloatArray(N / 2)
        val spec = java.io.ByteArrayOutputStream(); val lvl = java.io.ByteArrayOutputStream()
        val feat = java.io.ByteArrayOutputStream()     // те же полосы в дБ: spec сжат и обрезан на 255 (любой реальный бас в потолке), для детектора дропов нужен без обрезки
        val onset = FloatArray(frames)            // поток по всему спектру
        val low = FloatArray(frames)              // поток по низу (~40–170 Гц)
        val midFlux = FloatArray(frames)          // поток по середине (~260 Гц–2,4 кГц): малый барабан
        val hiFlux = FloatArray(frames)           // поток по верху (> ~5 кГц): хэт, тарелки
        val sig = FloatArray(frames * SIG_N)      // «подпись» звука в кадре: тембр по поддиапазонам бочки, малого и хэта
        val rms = FloatArray(frames)
        val lowBins = 2..8
        for (f in 0 until frames) {
            if ((f and 511) == 0) checkCancel?.invoke()
            readFrame(f, frameBuf)
            var e = 0f
            for (i in 0 until N) { val v = frameBuf[i]; e += v * v; re[i] = v * window[i]; im[i] = 0f }
            rms[f] = sqrt(e / N)
            fft(re, im)
            var flux = 0f; var lf = 0f; var mf = 0f; var hf = 0f
            val keep = f % SPEC_HOPS == 0
            val sg = f * SIG_N
            for (k in 1 until N / 2) {
                val mag = sqrt(re[k] * re[k] + im[k] * im[k])
                if (keep) magBuf[k] = mag
                val m = ln(1f + 100f * mag)
                val d = m - prev[k]
                if (d > 0) { flux += d; if (k in lowBins) lf += d; if (k in 12..110) mf += d; if (k >= 230) hf += d }
                prev[k] = m
                val si = sigMap[k]; if (si >= 0) sig[sg + si] += m
            }
            for (s in 0 until SIG_N) sig[sg + s] /= sigCount[s]
            onset[f] = flux; low[f] = lf; midFlux[f] = mf; hiFlux[f] = hf
            if (keep) {
                // те же логарифмические полосы, что у живого анализатора (~40 Гц … верх спектра)
                for (b in 0 until SPEC_BANDS) {
                    val lo = specLo[b]; val hi = specHi[b]
                    var sum = 0f; for (k in lo until hi) sum += magBuf[k]
                    spec.write(((ln(1 + sum / (hi - lo) * 6f) / 3.2f).coerceIn(0f, 1f) * 255).toInt())
                    feat.write((((20.0 * kotlin.math.log10(sum.toDouble() / (hi - lo) + 0.03) + 30.0) / 84.0).coerceIn(0.0, 1.0) * 255).toInt())
                }
                lvl.write(((rms[f] * 3f).coerceIn(0f, 1f) * 255).toInt())
            }
        }
        // огибающая: минус локальное среднее (~0,5 с), только положительное, нормировка
        fun detrend(a: FloatArray): FloatArray {
            val w = (500 / HOP_MS).toInt(); val out = FloatArray(a.size); var sum = 0f
            for (i in a.indices) {
                sum += a[i]; if (i > w) sum -= a[i - w - 1]
                out[i] = max(0f, a[i] - sum / min(i + 1, w + 1))
            }
            val sorted = out.sortedArray(); val p95 = sorted[(sorted.size * 0.95).toInt().coerceAtMost(sorted.size - 1)].coerceAtLeast(1e-6f)
            for (i in out.indices) out[i] = (out[i] / p95).coerceAtMost(2f)
            return out
        }
        val env = detrend(onset); val lowEnv = detrend(low)
        // барабаны: у каждого инструмента своя полоса и свой повторяющийся тембр («подпись»), по ним отсекаем чужие онсеты
        val kickPick = pickDrum(lowEnv, sig, 0, 4, 0.35f, 0.70f, (90 / HOP_MS).toInt().coerceAtLeast(2), 3)
        val snarePick0 = pickDrum(detrend(midFlux), sig, 4, 4, 0.38f, 0.65f, (110 / HOP_MS).toInt().coerceAtLeast(2), 3)
        // хэт — шум: тембр обязан быть ровным по верху; струнные щипки с тональными гармониками по форме спектра не проходят
        val hatPick = pickDrum(detrend(hiFlux), sig, 8, 5, 0.36f, 0.80f, (55 / HOP_MS).toInt().coerceAtLeast(2), 2)
        // малый, совпавший с более сильной бочкой в тот же миг, — это отзвук бочки, а не малый
        val snareKeep = snarePick0.first.indices.filter { s ->
            kickPick.first.indices.none { k -> kotlin.math.abs(kickPick.first[k] - snarePick0.first[s]) <= 2 && kickPick.second[k] >= snarePick0.second[s] * 1.1f }
        }
        fun frameMs(fr: Int) = (fr * HOP_MS).roundToInt().toLong()
        // бит — это прежде всего бочка: бас в «драйве» весомее общего онсета (вокал/синты сбивают)

        // темп: автокорреляция огибающей на лагах 70–180 BPM, вес — лог-нормаль вокруг 120 BPM.
        // Октавная дизамбигуация: у электронщины (Linkin Park и т.п.) ACF часто сильнее на кратном
        // лаге (полтора/два бита) — сетка тогда плывёт мимо реальных ударов. Голос баса весомее: бит —
        // это бочка, поэтому кандидатов сравниваем по автокорреляции НИЗА, а общего онсета — лишь слегка.
        val minLag = max(2, (60_000 / 180 / HOP_MS).toInt()); val maxLag = (60_000 / 70 / HOP_MS).toInt()
        val lowW: Float
        val period: Float
        if (frames <= maxLag + 2) {
            lowW = 0.6f
            period = (60_000 / 120.0 / HOP_MS).toFloat()
        } else {
            var bestLag = minLag; var bestScore = -1f
            val acf = FloatArray(maxLag + 2); val acfLow = FloatArray(maxLag + 2); val acfEnv = FloatArray(maxLag + 2)
            for (lag in (minLag - 1)..(maxLag + 1)) {
                var se = 0f; var sl = 0f; var i = lag
                while (i < frames) { se += env[i] * env[i - lag]; sl += lowEnv[i] * lowEnv[i - lag]; i++ }
                acfEnv[lag] = se / (frames - lag)
                acfLow[lag] = sl / (frames - lag)
            }
            // у вокальных/гитарных треков баса нет: «низ» тогда шум, а не бит. Смотрим, насколько ритмичен низ по сравнению с общим
            // онсетом (пик АКФ к среднему): ритмичный низ — вес низа повышен (0.8), шумный — вес уходит к общему онсету, но не ниже 0.4
            fun peakiness(a: FloatArray): Float {
                var mx = 0f; var sum = 0f; var cnt = 0
                for (l in minLag..maxLag) { mx = max(mx, a[l]); sum += a[l]; cnt++ }
                val mean = sum / max(1, cnt)
                return if (mean > 1e-9f) mx / mean else 1f
            }
            lowW = (0.8f * (peakiness(acfLow) / max(peakiness(acfEnv), 1e-6f)).coerceIn(0.5f, 1f)).coerceIn(0.4f, 0.8f)
            for (lag in (minLag - 1)..(maxLag + 1)) acf[lag] = acfEnv[lag] * (1f - lowW) + acfLow[lag] * lowW
            for (lag in minLag..maxLag) {
                val bpm = 60_000 / (lag * HOP_MS)
                val w = exp(-0.5 * (ln(bpm / 120.0) / ln(2.0) / 0.9).let { it * it }).toFloat()
                val score = acf[lag] * w
                if (score > bestScore) { bestScore = score; bestLag = lag }
            }
            // уточнение лага параболой
            val y0 = acf[bestLag - 1]; val y1 = acf[bestLag]; val y2 = acf[bestLag + 1]
            val shift = ((y0 - y2) / (2 * (y0 - 2 * y1 + y2))).takeIf { it.isFinite() }?.coerceIn(-0.5f, 0.5f) ?: 0f
            period = bestLag + shift
        }
        val bpm = (60_000 / (period * HOP_MS)).toFloat()

        // сетка долей: динамическое программирование (Ellis 2007) — счёт = онсет + лучший предыдущий
        // с штрафом за отклонение интервала от периода. Штраф крутой (α=260): иначе сетка прилипает
        // к вокальным/синтовым онсетам между долями и уползает от бита — те самые «мимо басов»
        val score = FloatArray(frames); val back = IntArray(frames) { -1 }
        val alpha = 260f
        val maxSpan = (period * 2).toInt().coerceAtLeast(1)
        val minSpan = (period / 2).toInt().coerceAtLeast(1)
        val pen = FloatArray(maxSpan + 1) { d -> if (d <= 0) 0f else { val r = ln(d / period); alpha * r * r } }
        for (t in 0 until frames) {
            if ((t and 511) == 0) checkCancel?.invoke()
            var best = 0f; var arg = -1
            val from = max(0, t - maxSpan); val to = t - minSpan
            for (pIdx in from..to) {
                if (pIdx < 0) continue
                val v = score[pIdx] - pen[t - pIdx]
                if (arg < 0 || v > best) { best = v; arg = pIdx }
            }
            score[t] = lowEnv[t] * (2f * lowW) + env[t] * (2f * (1f - lowW)) + (if (arg >= 0) max(0f, best) else 0f)
            back[t] = if (arg >= 0 && best > 0f) arg else -1
        }
        var end = frames - 1
        val tail = (period * 1.5f).toInt()
        for (t in max(0, frames - tail) until frames) if (score[t] > score[end]) end = t
        val beatFrames = ArrayList<Int>()
        var t = end
        while (t >= 0) { beatFrames += t; t = back[t] }
        beatFrames.reverse()

        // сила доли — бас вокруг доли; сильная доля — фаза такта (4 доли) с самым сильным басом
        val strength = beatFrames.map { b -> var m = 0f; for (k in max(0, b - 2)..min(frames - 1, b + 2)) m = max(m, lowEnv[k] * lowW + env[k] * (1f - lowW)); m }
        val maxS = strength.maxOrNull()?.coerceAtLeast(1e-6f) ?: 1f
        val strengthN = strength.map { (it / maxS).coerceIn(0.2f, 1f) }
        // сильная доля: не только самый сильный бас, но и смена тембра/гармонии на границе (аккорды и части меняются на «раз»).
        // Ошибка фазы такта сдвигает ВСЕ такты на 1–3 доли — и окна DropDetector режут музыку не по границам частей.
        val specBytes = spec.toByteArray()
        val specFramesN = specBytes.size / SPEC_BANDS
        val change = FloatArray(beatFrames.size)
        run {
            val prevV = FloatArray(SPEC_BANDS); val curV = FloatArray(SPEC_BANDS)
            for (i in beatFrames.indices) {
                val a = (beatFrames[i] / SPEC_HOPS).coerceIn(0, specFramesN)
                val bEnd = if (i + 1 < beatFrames.size) beatFrames[i + 1] else beatFrames[i] + period.toInt()
                val e = (bEnd / SPEC_HOPS).coerceIn(a, specFramesN)
                curV.fill(0f); var n = 0
                for (fr in a until e) { for (k in 0 until SPEC_BANDS) curV[k] += (specBytes[fr * SPEC_BANDS + k].toInt() and 0xff) / 255f; n++ }
                if (n > 0) {
                    for (k in 0 until SPEC_BANDS) curV[k] /= n
                    if (i > 0) { var d = 0f; for (k in 0 until SPEC_BANDS) d += kotlin.math.abs(curV[k] - prevV[k]); change[i] = d }
                    curV.copyInto(prevV)
                }
            }
        }
        val chRef = if (change.isEmpty()) 1f else change.sortedArray()[(change.size * 0.95).toInt().coerceAtMost(change.size - 1)].coerceAtLeast(1e-6f)
        var phase = 0; var phaseBest = -1f
        for (ph in 0..3) {
            var s = 0f
            for (i in strengthN.indices) if (i % 4 == ph) s += strengthN[i] + 0.6f * min(1f, change[i] / chRef)
            if (s > phaseBest) { phaseBest = s; phase = ph }
        }
        val downbeat = beatFrames.indices.map { it % 4 == phase }

        // энергия: RMS, сглаженная ~1 с, нормировка по 95-му перцентилю, шаг 100 мс
        val step = (100 / HOP_MS)
        val samples = (frames / step).toInt() + 1
        val energyRaw = FloatArray(samples) { i ->
            val c = (i * step).toInt(); val w = (500 / HOP_MS).toInt()
            var s = 0f; var n = 0
            for (k in max(0, c - w)..min(frames - 1, c + w)) { s += rms[k]; n++ }
            if (n > 0) s / n else 0f
        }
        val p95 = energyRaw.sortedArray()[(samples * 0.95).toInt().coerceAtMost(samples - 1)].coerceAtLeast(1e-6f)
        val energy = energyRaw.map { (it / p95).coerceIn(0f, 1f) }

        // дропы — DropDetector: не зависит от баса (многополосный контраст до/после, нарастание, «вдох», вокал, фаза фразы)
        val beatsMs = beatFrames.map { (it * HOP_MS).roundToInt().toLong() }
        val bars = beatsMs.indices.filter { downbeat[it] }.map { beatsMs[it] }
        fun eAt(ms: Long) = energy.getOrNull((ms / 100).toInt().coerceIn(0, energy.size - 1)) ?: 0f
        fun meanE(a: Long, b: Long): Float { var s = 0f; var n = 0; var m = a; while (m < b) { s += eAt(m); n++; m += 100 }; return if (n > 0) s / n else 0f }
        val featBytes = feat.toByteArray()
        val det = DropDetector.detect(bars, featBytes, beats = beatsMs)
        Log.i("Drops", det.report)
        val drops = ArrayList(det.drops); val dropEnds = ArrayList(det.dropEnds); val builds = ArrayList(det.builds)
        // части песни: на какой границе такта звук «другой» — тембр (спектр) и энергия четырёх тактов до против четырёх после;
        // берём выраженные пики этой «новизны» не чаще чем раз в 8 тактов, дропы — всегда границы
        val specFrames = specBytes.size / SPEC_BANDS
        fun specMean(a: Long, b: Long): FloatArray {
            val v = FloatArray(SPEC_BANDS); var n = 0
            var f = (a / SPEC_MS).toInt().coerceAtLeast(0); val fe = (b / SPEC_MS).toInt().coerceAtMost(specFrames)
            while (f < fe) { for (k in 0 until SPEC_BANDS) v[k] += (specBytes[f * SPEC_BANDS + k].toInt() and 0xff) / 255f; n++; f++ }
            if (n > 0) for (k in v.indices) v[k] /= n
            return v
        }
        fun cosDist(x: FloatArray, y: FloatArray): Float {
            var d = 0f; var nx = 0f; var ny = 0f
            for (k in x.indices) { d += x[k] * y[k]; nx += x[k] * x[k]; ny += y[k] * y[k] }
            return if (nx <= 0f || ny <= 0f) 0f else 1f - d / sqrt(nx * ny)
        }
        val novelty = FloatArray(bars.size)
        for (b in 4 until bars.size - 4) {
            val tim = cosDist(specMean(bars[b - 4], bars[b]), specMean(bars[b], bars[b + 4]))
            val en = kotlin.math.abs(meanE(bars[b], bars[b + 4]) - meanE(bars[b - 4], bars[b]))
            novelty[b] = tim * 4f + en
        }
        val nz = novelty.filter { it > 0f }
        val nMean = if (nz.isEmpty()) 0f else nz.average().toFloat()
        val nStd = if (nz.isEmpty()) 0f else sqrt(nz.map { (it - nMean) * (it - nMean) }.average().toFloat())
        val cuts = sortedSetOf<Int>()
        bars.indices.filter { b -> novelty[b] > nMean + 0.8f * nStd && (max(0, b - 2)..min(bars.size - 1, b + 2)).all { novelty[it] <= novelty[b] } }
            .sortedByDescending { novelty[it] }
            .forEach { b -> if (cuts.none { kotlin.math.abs(it - b) < 8 }) cuts += b }
        for (d in drops) bars.indices.minByOrNull { kotlin.math.abs(bars[it] - d) }?.takeIf { it > 0 }?.let { b -> cuts.removeIf { kotlin.math.abs(it - b) < 4 }; cuts += b }
        val sections = listOf(0L) + cuts.map { bars[it] }
        val sectionEnergy = sections.indices.map { k -> meanE(sections[k], sections.getOrNull(k + 1) ?: (energy.size * 100L)) }

        val enc = java.util.Base64.getEncoder()
        return TrackMap((totalSamples * 1000L / SR), bpm, beatsMs, strengthN, downbeat, energy, drops, dropEnds, builds,
            enc.encodeToString(specBytes), enc.encodeToString(lvl.toByteArray()), sections, sectionEnergy, det.strength, enc.encodeToString(featBytes),
            kicks = kickPick.first.map { frameMs(it) }, kickPower = kickPick.second.toList(),
            snares = snareKeep.map { frameMs(snarePick0.first[it]) }, snarePower = snareKeep.map { snarePick0.second[it] },
            hats = hatPick.first.map { frameMs(it) }, hatPower = hatPick.second.toList())
    }

    // Поддиапазоны подписи (номера бинов FFT при N=1024, SR=22050): бочка 4, малый 4, хэт 5
    private const val SIG_N = 13
    private val sigRanges = listOf(1 until 3, 3 until 5, 5 until 8, 8 until 12, 12 until 20, 20 until 40, 40 until 70, 70 until 110,
        160 until 230, 230 until 300, 300 until 380, 380 until 450, 450 until 511)
    private val sigMap = IntArray(N / 2) { -1 }.also { m -> sigRanges.forEachIndexed { i, r -> for (k in r) m[k] = i } }
    private val sigCount = IntArray(SIG_N) { sigRanges[it].count().coerceAtLeast(1) }

    /**
     * Поиск ударов одного инструмента: пики огибающей онсетов в его полосе + проверка «подписи».
     * У хэта/бочки/малого тембр одинаков по всей песне: берём медианный тембр сильнейших пиков как эталон
     * и оставляем только те пики, чей тембр на него похож (корреляция формы спектра), — вокал и чужие ударные отсекаются.
     * Возвращает кадры и силу 0..1.
     */
    private fun pickDrum(env: FloatArray, sig: FloatArray, off: Int, n: Int, thr: Float, simMin: Float, refr: Int, half: Int): Pair<IntArray, FloatArray> {
        val frames = env.size
        val cand = ArrayList<Int>()
        for (i in half until frames - half) {
            val v = env[i]
            if (v < thr) continue
            var isMax = true
            for (j in 1..half) if (env[i - j] > v || env[i + j] >= v) { isMax = false; break }
            if (isMax) cand += i
        }
        if (cand.isEmpty()) return IntArray(0) to FloatArray(0)
        fun vec(i: Int): FloatArray {
            val a = min(frames - 1, i + 1)
            val v = FloatArray(n) { (sig[i * SIG_N + off + it] + sig[a * SIG_N + off + it]) * 0.5f }
            var mean = 0f; for (x in v) mean += x; mean /= n
            var norm = 0f; for (k in v.indices) { v[k] -= mean; norm += v[k] * v[k] }
            norm = sqrt(norm); if (norm > 1e-6f) for (k in v.indices) v[k] /= norm
            return v
        }
        val vecs = cand.map { vec(it) }
        // уровень звука в полосе инструмента в момент удара (ln-единицы): отсекает «утечку» чужих ударов (хэт в низ, бочка в верх)
        val lvls = FloatArray(cand.size) { c ->
            val i = cand[c]; val a = min(frames - 1, i + 1)
            var s = 0f; for (b in 0 until n) s += sig[i * SIG_N + off + b] + sig[a * SIG_N + off + b]
            s / (2 * n)
        }
        val keep = BooleanArray(cand.size) { true }
        if (cand.size >= 8) {
            val top = cand.indices.sortedByDescending { env[cand[it]] }.take(max(4, cand.size / 2))
            val tpl = FloatArray(n) { b -> top.map { vecs[it][b] }.sorted()[top.size / 2] }
            val medLvl = top.map { lvls[it] }.sorted()[top.size / 2]
            var tn = 0f; for (x in tpl) tn += x * x; tn = sqrt(tn)
            if (tn > 1e-6f) for (c in cand.indices) {
                var d = 0f; for (b in 0 until n) d += vecs[c][b] * tpl[b]
                val shapeOk = d / tn >= simMin || env[cand[c]] >= 1.3f      // очень сильный удар — по форме проходит в любом случае
                keep[c] = shapeOk && lvls[c] >= medLvl - 0.9f
            }
        }
        val fr = ArrayList<Int>(); val pw = ArrayList<Float>()
        for (c in cand.indices) {
            if (!keep[c]) continue
            val i = cand[c]; val p = env[i].coerceIn(0.25f, 1f)
            if (fr.isNotEmpty() && i - fr.last() < refr) { if (p > pw.last()) { fr[fr.lastIndex] = i; pw[pw.lastIndex] = p }; continue }
            fr += i; pw += p
        }
        return fr.toIntArray() to pw.toFloatArray()
    }

    private fun fft(re: FloatArray, im: FloatArray) {
        val n = re.size
        var j = 0
        for (i in 1 until n) {
            var bit = n shr 1
            while (j and bit != 0) { j = j xor bit; bit = bit shr 1 }
            j = j xor bit
            if (i < j) { var t = re[i]; re[i] = re[j]; re[j] = t; t = im[i]; im[i] = im[j]; im[j] = t }
        }
        var len = 2
        while (len <= n) {
            val ang = -2 * PI / len
            val wr = cos(ang).toFloat(); val wi = sin(ang).toFloat()
            var i = 0
            while (i < n) {
                var cr = 1f; var ci = 0f
                for (k in 0 until len / 2) {
                    val ar = re[i + k + len / 2] * cr - im[i + k + len / 2] * ci
                    val ai = re[i + k + len / 2] * ci + im[i + k + len / 2] * cr
                    re[i + k + len / 2] = re[i + k] - ar; im[i + k + len / 2] = im[i + k] - ai
                    re[i + k] += ar; im[i + k] += ai
                    val nr = cr * wr - ci * wi; ci = cr * wi + ci * wr; cr = nr
                }
                i += len
            }
            len = len shl 1
        }
    }
}
