package melos.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.drawIntoCanvas
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.PointerEventType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.unit.dp
import melos.player.Analyzer
import melos.player.BeatStructure
import melos.player.Player
import melos.player.Status
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.exp
import kotlin.math.hypot
import kotlin.math.max
import kotlin.math.min
import kotlin.math.pow
import kotlin.math.sin

// Пульс музыки для всего интерфейса: сглаженный спектр, онсеты (момент и сила), дроп, bpm.
object Pulse {
    var bass by mutableFloatStateOf(0f); private set
    var level by mutableFloatStateOf(0f); private set
    var treble by mutableFloatStateOf(0f); private set
    var beatAt by mutableLongStateOf(0L); private set
    var kickAt = 0L; private set
    var kickPower = 0f; private set
    var hatAt = 0L; private set
    var hatPower = 0f; private set
    /** Малый барабан (из оффлайн-разбора трека): момент по часам и сила 0..1. */
    var snareAt = 0L; private set
    var snarePower = 0f; private set
    var frame by mutableLongStateOf(0L); private set
    val bands = FloatArray(Analyzer.BANDS)
    var bpm by mutableFloatStateOf(0f); private set
    var drop by mutableFloatStateOf(0f); private set
    var dropAt by mutableLongStateOf(0L); private set
    var dropPower = 0f; private set
    /** 0..1 — напряжение нарастания перед дропом (по карте трека), растёт до 1 ровно к дропу. */
    var tension by mutableFloatStateOf(0f); private set
    /** Номер текущей части песни (−1 — карты нет) и когда (по часам) в неё вошли; на перемотке — без «события». */
    var section = -1; private set
    var sectionAt = 0L; private set
    /** Средняя энергия текущей части 0..1: тихая часть — мозг спокойнее, громкая — плотнее. */
    var sectionEnergy by mutableFloatStateOf(0.6f); private set
    /** 0..1 — последний такт перед сменой части: мозг «набирает воздух». */
    var antic by mutableFloatStateOf(0f); private set
    /** Последняя сильная доля и последняя граница фразы (каждые 8 тактов части), по часам. */
    var downAt = 0L; private set
    var phraseAt = 0L; private set
    /** 0..1 — «яркость» тембра (центр масс спектра): светлый звук — холоднее цвет, басовитый — теплее. */
    var brightness by mutableFloatStateOf(0.5f); private set
    /** 0..1 — последние 8 секунд трека: мозг затихает к концу. */
    var outro by mutableFloatStateOf(0f); private set

    val structure = BeatStructure()
    var stPhase = BeatStructure.Phase.NORMAL; private set
    /** 0..1 — провал энергии (BREAKDOWN). */
    var stCalm by mutableFloatStateOf(0f); private set
    /** 0..1 — нарастание перед дропом (BUILD). */
    var stTension by mutableFloatStateOf(0f); private set
    /** 0..1 — импульс дропа, затухает (~0.6 с). */
    var stDrop by mutableFloatStateOf(0f); private set
    /** 0..1 — «вдох» за 0.15–0.4 с до известного заранее дропа. */
    var stInhale by mutableFloatStateOf(0f); private set
    /** Сила дропа 0..1 (в кадр события). */
    var stDropStrength = 0f; private set
    /** true ровно в кадр найденного дропа. */
    var stDropEvent = false; private set
    /** Монотонный счётчик дропов — Brain реагирует ровно раз на каждый дроп без двойных срабатываний. */
    var dropSeq = 0L; private set

    /** Предпрогон структуры по карте: сэмплы каждые 50 мс, значения читаются по позиции. */
    private class StTimeline(val stepMs: Float, val n: Int, val calm: FloatArray, val tension: FloatArray,
                             val drop: FloatArray, val phase: IntArray, val dropIdx: IntArray)
    private val stBuildScope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
    private var stBuildJob: Job? = null
    @Volatile private var stMap: StTimeline? = null
    @Volatile private var stMapFor: String? = null
    @Volatile private var stMapSrc: melos.player.TrackMap? = null      // карта, по которой собран таймлайн: сменилась (текст/пересчёт) — пересобираем
    private var stAppliedMap: StTimeline? = null
    private var stSameTrackRebuild = false
    private var stLastIdx = -1
    private var stLoggedPhase = BeatStructure.Phase.NORMAL
    private var lastInhaleDrop = -1L

    /** Анимации идут по заранее разобранной карте трека. */
    var mapActive = false; private set
    private var mapPos = -1L
    // сдвиг «позиция VLC → слышимое»: по замерам ~−150 мс, дальше подстраивается по услышанным ударам
    private const val MAP_OFFSET_TAP = -140L
    // прямой вывод VLC: позиция обгоняет звук на буфер вывода самого VLC (кэш + аудиовыход)
    private const val MAP_OFFSET_DIRECT = -110L
    /** Ручная поправка синхронизации анимаций (настройки), мс: «+» — анимации раньше, «−» — позже. */
    var syncShiftMs by mutableLongStateOf(melos.core.Settings.store.long("anim.shift") ?: 0L)
    fun setSyncShift(v: Long) { syncShiftMs = v.coerceIn(-400, 400); melos.core.Settings.store.put("anim.shift", syncShiftMs) }
    private fun baseOffset() = (if (Player.tapping) MAP_OFFSET_TAP else MAP_OFFSET_DIRECT) - syncShiftMs
    private val calib = ArrayDeque<Long>(); private var mapOffset = 0L
    /** Сглаженная за ~2 с плотность трека 0..1: спокойный трек — реакции мягкие, плотный — сильные. */
    var energy = 0f; private set
    private val kicks = ArrayDeque<Long>()
    private var intensity = 0f
    private var lastTrack: String? = null
    private val debugBeats = System.getenv("MELOS_DEBUG_BEATS") == "1"

    /** 0..1 — затухающая вспышка после удара бочки (атака ~35 мс — не «щёлкает» мгновенно) */
    fun beat(now: Long = System.currentTimeMillis()): Float {
        val t = (now - beatAt).toFloat()
        if (t < 0f) return 0f
        if (t < 35f) { val u = t / 35f; return u * u * (3 - 2 * u) }
        return (1f - (t - 35f) / 300f).coerceIn(0f, 1f)
    }
    /** «Панч» бочки: резкая атака ~25 мс, упругий спад ~220 мс, умножен на силу удара */
    fun punch(now: Long = System.currentTimeMillis()): Float {
        val t = (now - kickAt).toFloat()
        if (t < 0 || t > 400) return 0f
        if (t > 345) return 0f
        // плавная атака ~45 мс и мягкий спад ~300 мс
        val shape = if (t < 45) { val u = t / 45; u * u * (3 - 2 * u) } else 0.5f + 0.5f * kotlin.math.cos((t - 45) / 300f * Math.PI.toFloat())
        return kickPower * shape
    }
    fun hit(now: Long = System.currentTimeMillis()): Float {
        val t = (now - hatAt).toFloat()
        return if (t < 0 || t > 180) 0f else hatPower * (1 - t / 180)
    }

    private fun onKick(at: Long) {
        kicks.addLast(at); while (kicks.size > 16) kicks.removeFirst()
        if (kicks.size < 6) return
        val gaps = kicks.zipWithNext { a, b -> (b - a).toFloat() }.filter { it in 250f..1200f }.sorted()
        if (gaps.size < 4) return
        var b = 60_000f / gaps[gaps.size / 2]
        while (b < 80) b *= 2; while (b > 180) b /= 2
        bpm = if (bpm == 0f) b else bpm * 0.85f + b * 0.15f
        if (debugBeats) melos.host.Log.i("Beats", "kick gap=${(kicks.last() - kicks[kicks.size - 2])}ms bpm=${bpm.toInt()}")
    }

    private const val LERP_UP = 0.45f            // [Lerp] доля пути к цели за кадр при росте (60 к/с)
    private const val LERP_DOWN = 0.14f          // [Lerp] … и при спаде: полосы опускаются мягче, чем поднимаются
    private const val PEAK_HOLD_MS = 320L        // [Peak Decay] сколько вершина «висит» наверху
    private const val PEAK_GRAVITY = 2.2f        // [Peak Decay] ускорение падения, долей высоты в с²

    /** [Peak Decay] вершины полос спектра — для отрисовки «падающих пиков». */
    val peaks = FloatArray(Analyzer.BANDS)
    private val peakHoldUntil = LongArray(Analyzer.BANDS)
    private val peakVelocity = FloatArray(Analyzer.BANDS)
    private val raw = FloatArray(Analyzer.BANDS)                 // «сырые» полосы кадра — цель для Lerp
    private var lastFrameNs = 0L
    private var maxLowEnergy = 0f

    fun tick(nanos: Long) {
        // шаг кадра в секундах и поправка коэффициентов, чтобы сглаживание не зависело от частоты кадров
        val dt = if (lastFrameNs == 0L || nanos <= lastFrameNs) 1f / 60 else ((nanos - lastFrameNs) / 1e9f).coerceIn(0.001f, 0.1f)
        lastFrameNs = nanos
        val frames60 = dt * 60f
        fun k(base: Float) = 1f - (1f - base).pow(frames60)      // [Lerp] «base за кадр при 60 к/с» → за реальный кадр

        frame = nanos
        val now = System.currentTimeMillis()
        val playing = Player.status.value == Status.PLAYING
        val track = Player.current.value?.mediaId
        if (track != lastTrack) {
            lastTrack = track; kicks.clear(); bpm = 0f; drop = 0f; dropAt = 0L; outro = 0f; kickAt = 0L; beatAt = 0L; snareAt = 0L; hatAt = 0L
            maxLowEnergy = 0f; mapPos = -1L; calib.clear(); mapOffset = baseOffset(); section = -1; antic = 0f
            structure.reset(); stBuildJob?.cancel(); stBuildJob = null; stMap = null; stAppliedMap = null; stMapFor = null; stMapSrc = null; stLastIdx = -1; stSameTrackRebuild = false; lastInhaleDrop = -1L
            stPhase = BeatStructure.Phase.NORMAL; stCalm = 0f; stTension = 0f; stDrop = 0f; stInhale = 0f; stDropEvent = false
        }
        if (calib.isEmpty()) mapOffset = baseOffset()
        val map = melos.player.TrackAnalysis.mapFor(track)
        mapActive = map != null && playing
        Analyzer.drain(now) { e ->
            when (e) {
                is Analyzer.Kick -> {
                    onKick(e.at); Analyzer.bpm.takeIf { it > 0 }?.let { bpm = it }
// без карты удары ведёт трекер долей Analyzer — не срабатывает на произвольные волны баса
                    if (!mapActive) { kickAt = e.at; beatAt = e.at; kickPower = e.power }
// offset калибруется только по уверенным ударам — ложные онсеты тянут его на ±200 мс
                    if (map != null && map.beats.isNotEmpty() && e.power >= 0.45f) {
                        val posAt = Player.positionMs() - (now - e.at)
                        // калибруем по настоящим ударам бочки из разбора (а не по сетке долей) — они совпадают со слышимыми точнее
                        val ref = if (map.kicks.isNotEmpty()) map.kicks else map.beats
                        var lo = 0; var hi = ref.size - 1
                        while (lo < hi) { val mid = (lo + hi) / 2; if (ref[mid] < posAt) lo = mid + 1 else hi = mid }
                        val near = listOfNotNull(ref.getOrNull(lo), ref.getOrNull(lo - 1)).minByOrNull { kotlin.math.abs(it - posAt) }
                        if (near != null && kotlin.math.abs(posAt - near) < 120) {
                            calib.addLast(posAt - near); while (calib.size > 12) calib.removeFirst()
                            if (calib.size >= 4) mapOffset = calib.sorted()[calib.size / 2] - syncShiftMs
                            if (debugBeats) melos.host.Log.i("MapSync", "diff=${posAt - near}ms offset=${mapOffset}ms")
                        }
                    }
                }
                is Analyzer.Hat -> if (map == null || map.hats.isEmpty()) { hatAt = e.at; hatPower = e.power }   // у новых карт хэты берём из разбора: точнее
                is Analyzer.Drop -> if (!mapActive) { dropAt = e.at; dropPower = e.power; dropSeq++ }
            }
        }
        val f = if (playing) Analyzer.current(now) else null
        // звук напрямую из VLC (как в Murglar) — живого PCM нет: спектр и громкость берём из карты трека по позиции
        val fromMap = f == null && playing && map != null && map.hasSpectrum
        val mapPosNow = if (map != null) Player.positionMs() - mapOffset else 0L
        if (f != null) f.bands.copyInto(raw)
        else if (fromMap) map!!.spectrumAt(mapPosNow, raw)
        else if (!playing || !Analyzer.live) raw.fill(0f)

        // [Lerp] каждая полоса плавно догоняет «сырое» значение FFT: current += (target − current) · k
        for (i in bands.indices) {
            val target = raw[i]
            bands[i] += (target - bands[i]) * k(if (target > bands[i]) LERP_UP else LERP_DOWN)
        }
        val rawBass = (raw[0] + raw[1] + raw[2] + raw[3]) / 4f
        bass += (rawBass - bass) * k(if (rawBass > bass) 0.35f else 0.1f)   // [Lerp]
        if (f != null) {
            if (map == null) energy += (f.level * 1.6f - energy) * k(0.012f)  // [Lerp] «насколько трек плотный», ~2 с
            level += (f.level - level) * k(0.4f)                               // [Lerp]
            treble += (f.treble - treble) * k(0.4f)                            // [Lerp]
            intensity = f.intensity
        } else if (fromMap) {
            val lv = map!!.levelAt(mapPosNow)
            level += (lv - level) * k(0.4f)                                    // [Lerp]
            var tr = 0f; for (b in raw.size - 8 until raw.size) tr += raw[b]
            treble += (tr / 8 - treble) * k(0.4f)                              // [Lerp]
        } else if (!playing || !Analyzer.live) {
            level *= 1 - k(0.1f); treble *= 1 - k(0.1f); intensity *= 1 - k(0.1f)
        }

// [Peak Decay] вершина держится PEAK_HOLD_MS и падает с ускорением, но не ниже полосы
        for (i in peaks.indices) {
            if (bands[i] >= peaks[i]) {
                peaks[i] = bands[i]; peakHoldUntil[i] = now + PEAK_HOLD_MS; peakVelocity[i] = 0f
            } else if (now > peakHoldUntil[i]) {
                peakVelocity[i] += PEAK_GRAVITY * dt                            // v += g·dt
                peaks[i] = max(bands[i], peaks[i] - peakVelocity[i] * dt)        // y −= v·dt, но не ниже полосы
            }
        }

// удары визуала ведёт трекер долей Analyzer — держит темп, в отличие от порога по энергии
        if (playing && f != null) maxLowEnergy = max(maxLowEnergy * 0.9995f, f.lowEnergy)

        stDropEvent = false
        var mapDrop = -1f
        if (map != null && playing) {
            val pos = Player.positionMs() - mapOffset
            if (mapPos >= 0 && pos >= mapPos && pos - mapPos < 600) {
                // доли, пройденные с прошлого кадра: момент удара — когда позиция прошла долю
                // барабаны из оффлайн-разбора: бочка, малый и хэт играются по своим настоящим ударам, а не по сетке долей
                val hasDrums = map.kicks.isNotEmpty()
                if (hasDrums) {
                    fun hits(times: List<Long>, power: List<Float>, sink: (Long, Float) -> Unit) {
                        var lo = 0; var hi = times.size
                        while (lo < hi) { val m = (lo + hi) / 2; if (times[m] <= mapPos) lo = m + 1 else hi = m }
                        var i = lo
                        while (i < times.size && times[i] <= pos) { sink(now - (pos - times[i]), power.getOrElse(i) { 0.6f }); i++ }
                    }
                    // слишком частые удары (быстрые партии, плотные треки) сливаются в кашу: у каждого инструмента свой минимальный зазор
                    hits(map.kicks, map.kickPower) { at, pw -> if (at - kickAt >= 210L) { kickAt = at; beatAt = at; kickPower = pw } }
                    hits(map.snares, map.snarePower) { at, pw -> if (at - snareAt >= 260L) { snareAt = at; snarePower = pw } }
                    hits(map.hats, map.hatPower) { at, pw -> if (at - hatAt >= 110L) { hatAt = at; hatPower = pw } }
                }
                var lo = 0; var hi = map.beats.size
                while (lo < hi) { val mid = (lo + hi) / 2; if (map.beats[mid] <= mapPos) lo = mid + 1 else hi = mid }
                var b = lo
                while (b < map.beats.size && map.beats[b] <= pos) {
                    // визуал бьёт только по настоящим ударам: слабые доли сетки (при ошибке октавы темпа
                    // их половина приходится между бочками) молчат — иначе пульс чаще, чем звук
                    val strength = map.strength[b]
                    if (!hasDrums && (strength >= 0.45f || map.downbeat[b])) {
                        kickAt = now - (pos - map.beats[b]); beatAt = kickAt
                        kickPower = strength * (if (map.downbeat[b]) 1f else 0.72f)   // сильная доля такта бьёт сильнее
                    }
                    if (map.downbeat[b]) {
                        downAt = now - (pos - map.beats[b])
                        // фраза — каждые 8 тактов от начала части (по карте — и после перемотки); сама граница части — не фраза
                        val start = map.sections.getOrNull(map.sectionAt(map.beats[b])) ?: 0L
                        var bars = 0; var j = b - 1
                        while (j >= 0 && map.beats[j] >= start) { if (map.downbeat[j]) bars++; j-- }
                        if (bars > 0 && bars % 8 == 0) {
                            phraseAt = downAt
                            if (debugBeats) melos.host.Log.i("Form", "фраза: такт $bars части ${map.sectionAt(map.beats[b])}, позиция ${map.beats[b] / 1000} с")
                        }
                    }
                    b++
                }
                for ((di, d) in map.drops.withIndex()) if (d in (mapPos + 1)..pos) {
                    dropAt = now - (pos - d)
                    dropPower = map.dropStrength.getOrElse(di) { 1f }
                    stDropEvent = true; stDropStrength = dropPower; stInhale = 0f; dropSeq++
                }
            }
            val sec = map.sectionAt(pos)
            if (sec != section) {
                // вошли в новую часть: естественным ходом — событие для мозга; перемоткой — молча
                if (section >= 0 && mapPos >= 0 && pos >= mapPos && pos - mapPos < 600) {
                    sectionAt = now - (pos - map.sections[sec])
                    if (debugBeats) melos.host.Log.i("Form", "часть $sec с ${map.sections[sec] / 1000} с, энергия ${"%.2f".format(map.sectionEnergy.getOrElse(sec) { 0f })}")
                }
                section = sec
            }
            if (sec >= 0) sectionEnergy += (map.sectionEnergy.getOrElse(sec) { 0.6f } - sectionEnergy) * k(0.03f)   // [Lerp]
            val next = map.nextSection(pos); val bar = map.barMs(pos)
            val anticTarget = if (next != null && bar > 0L && next - pos in 0..bar) 1f - (next - pos).toFloat() / bar else 0f
            antic += (anticTarget - antic) * k(if (anticTarget > antic) 0.3f else 0.5f)   // [Lerp]
            mapPos = pos
            bpm = map.bpm
            energy += (map.energyAt(pos) - energy) * k(0.05f)                   // [Lerp]
            tension += (map.tensionAt(pos) - tension) * k(0.2f)                 // [Lerp]
            mapDrop = map.dropAt(pos)
        } else { mapPos = -1L; tension *= 1 - k(0.1f); antic *= 1 - k(0.2f) }

        // яркость тембра: центр масс полос спектра (живых или из карты)
        var sw = 0f; var sb = 0f
        for (i in bands.indices) { sw += i * bands[i]; sb += bands[i] }
        val bright = if (sb > 0.05f) (sw / sb / (bands.size - 1) * 1.8f).coerceIn(0f, 1f) else 0.5f
        brightness += (bright - brightness) * k(0.04f)                          // [Lerp]
        // концовка: последние 8 с трека
        val len = Player.length.value
        val outroTarget = if (playing && len > 30_000 && !Player.isLive(Player.current.value)) ((8000f - (len - Player.positionMs())) / 8000f).coerceIn(0f, 1f) else 0f
        outro += (outroTarget - outro) * k(0.1f)                                // [Lerp]

        // дроп: после взрыва держится в полную силу ~4 с, дальше — по карте или живому BeatStructure (без ложного копирования intensity)
        val hold = if (now - dropAt < 4000) 1f - (now - dropAt) / 4000f * 0.3f else 0f
        val target = if (playing) max(hold, if (mapDrop >= 0f) mapDrop else stDrop * 0.9f) else 0f
        drop += (target - drop) * k(if (target > drop) 0.3f else 0.018f)       // [Lerp]

        if (playing && f != null) {
            // если известны дропы из карты — подаём «вдох» за ~0.35 с до дропа и в tap-режиме
            if (map != null && map.drops.isNotEmpty()) {
                val pos = Player.positionMs() - mapOffset
                val upcoming = map.drops.firstOrNull { it - pos in 1L..380L }
                if (upcoming != null && upcoming != lastInhaleDrop) {
                    lastInhaleDrop = upcoming
                    structure.notifyDropAhead()
                }
            }
            structure.update(dt, level, bass, treble)
            stPhase = structure.phase; stCalm = structure.calm; stTension = structure.tension
            stDrop = structure.drop; stInhale = structure.inhale
            if (structure.dropEvent && (map == null || map.drops.isEmpty())) {
                stDropEvent = true; stDropStrength = structure.dropStrength; dropSeq++
            }
        } else if (fromMap && map != null) {
            val lenMs = Player.length.value
            if ((stMapFor != track || stMapSrc !== map) && lenMs > 0) {
                stSameTrackRebuild = stMapFor == track
                stMapFor = track; stMapSrc = map
                stBuildJob?.cancel()
                val targetTrack = track
                val targetMap = map
                stBuildJob = stBuildScope.launch {
                    val built = buildStTimeline(targetMap, lenMs)
                    if (stMapFor == targetTrack && stMapSrc === targetMap) stMap = built
                }
            }
            val tl = stMap
            if (tl != null) {
                val pos = Player.positionMs() - mapOffset                  // тот же сдвиг синхронизации, что у карты
                val idx = (pos / tl.stepMs).toInt().coerceIn(0, tl.n - 1)
                if (tl !== stAppliedMap) {
                    stAppliedMap = tl
                    stLastIdx = if (stSameTrackRebuild) idx else -1
                }
                stPhase = BeatStructure.Phase.entries[tl.phase[idx]]
                stCalm = tl.calm[idx]; stTension = tl.tension[idx]; stDrop = tl.drop[idx]
                // если в карте есть точные дропы — события уже выданы с точностью до мс выше; иначе — по предпрогону BeatStructure (без ложного срабатывания на перемотке)
                if (map.drops.isNotEmpty()) {
                    val aheadMs = map.drops.firstOrNull { it > pos }?.let { (it - pos).toFloat() }
                    stInhale = if (aheadMs != null && aheadMs in 0f..350f) 1f - aheadMs / 350f else stInhale * (1 - k(0.3f))
                } else {
                    var aheadDrop = -1
                    val naturalStep = stLastIdx >= 0 && idx >= stLastIdx && idx - stLastIdx <= 12
                    for (di in tl.dropIdx) {
                        if (di > idx) { aheadDrop = di; break }
                        if (naturalStep && di > stLastIdx) { stDropEvent = true; stDropStrength = 1f; stInhale = 0f; dropSeq++ }
                    }
                    stInhale = if (aheadDrop >= 0) {
                        val ahead = aheadDrop * tl.stepMs - pos
                        if (ahead in 0f..350f) 1f - ahead / 350f else stInhale * (1 - k(0.3f))
                    } else stInhale * (1 - k(0.3f))
                }
                stLastIdx = idx
            }
        } else {
            stCalm *= 1 - k(0.1f); stTension *= 1 - k(0.1f); stDrop *= 1 - k(0.05f); stInhale *= 1 - k(0.2f)
        }
        if (debugBeats && (stPhase != stLoggedPhase || stDropEvent)) {
            stLoggedPhase = stPhase
            melos.host.Log.i("Beats", "структура: фаза=$stPhase calm=${"%.2f".format(stCalm)} tension=${"%.2f".format(stTension)}" +
                (if (stDropEvent) " dropEvent сила=${"%.2f".format(stDropStrength)}" else ""))
        }
    }

    /** Предпрогон трекера структуры по спектру карты: сэмпл каждые 50 мс, значения читаем потом по позиции. */
    private fun buildStTimeline(map: melos.player.TrackMap, len: Long): StTimeline? {
        val stepMs = 50f
        val n = (len / stepMs).toInt()
        if (n < 8) return null
        val bs = BeatStructure()
        val scratch = FloatArray(bands.size)
        val calm = FloatArray(n); val tension = FloatArray(n); val dropV = FloatArray(n); val phase = IntArray(n)
        val drops = mutableListOf<Int>()
        for (i in 0 until n) {
            val pos = (i * stepMs).toLong()
            map.spectrumAt(pos, scratch)
            var b = 0f; for (j in 0..3) b += scratch[j]
            var h = 0f; for (j in scratch.size - 8 until scratch.size) h += scratch[j]
            bs.update(stepMs / 1000f, map.levelAt(pos), b / 4f, h / 8f)
            calm[i] = bs.calm; tension[i] = bs.tension; dropV[i] = bs.drop; phase[i] = bs.phase.ordinal
            if (bs.dropEvent) drops += i
        }
        val mapDrops = map.drops.map { (it / stepMs).toInt() }.filter { it in 1 until n }.sorted()
        return StTimeline(stepMs, n, calm, tension, dropV, phase, (if (mapDrops.isNotEmpty()) mapDrops else drops).toIntArray())
    }
}

/**
 * Единый синхронный генератор кадров для всего UI (Pulse + Immersion + Brain):
 * все три обновляются в одном Snapshot-тике, синхронизированы по VSync (withFrameNanos) в фокусе.
 * Всегда использует единую монотонно растущую шкалу System.nanoTime() (без смешивания эпох с frameTimeNanos).
 * Свёрнуто — 0 FPS; в фоне — 20 FPS; во сне — 6 FPS.
 */
@Composable
fun PulseDriver(compact: Boolean = false) = LaunchedEffect(compact) {
    Net.pulseDrivers++
    var lastSubNs = 0L
    try {
        while (true) {
            if (!AppWindowState.visible) {
                delay(250)
                continue
            }
            val now = System.currentTimeMillis()
            val status = Player.status.value
            val active = status == Status.PLAYING || status == Status.OPENING || status == Status.BUFFERING
            val decaying = Pulse.level > 0.005f || Pulse.bass > 0.005f || Pulse.drop > 0.005f || Pulse.stDrop > 0.005f ||
                Pulse.stCalm > 0.005f || Pulse.stTension > 0.005f || Pulse.outro > 0.005f || Analyzer.live
            val immActive = Immersion.enabledNow || Immersion.depth > 0f || Immersion.dropLevel > 0f
            val immMoving = immActive && ((Immersion.depth > 0.002f && Immersion.depth < 0.998f) || Immersion.dropLevel > 0.002f)
            val brainOn = Look.brain
            val onHome = Nav.current == Screen.Home || compact
            val busyAnim = brainOn && (Net.grab != null || Net.absorb != null || Net.say != null || Net.pendingSay != null ||
                (now - Net.startAt < Net.ASSEMBLE_MS) || Net.waves.isNotEmpty() || (now - Net.heartAt in 0..1200) ||
                (now - Net.rewireAt in 0..950))
            val focused = AppWindowState.focused

            val needWork = active || decaying || immActive || brainOn
            if (!needWork) {
                delay(250)
                continue
            }

            val smoothVsync = focused && (Net.grab != null || immMoving || active || decaying || busyAnim || (brainOn && onHome && Net.sleep <= 0.5f))
            if (smoothVsync) {
                // Ждём ближайший VSync, но время всегда берём из System.nanoTime(),
                // чтобы переходы smoothVsync false→true никогда не сбивали эпоху времени.
                withFrameNanos { }
            }
            val ns = System.nanoTime()

            androidx.compose.runtime.snapshots.Snapshot.withMutableSnapshot {
                if (active || decaying) Pulse.tick(ns)
                if (immActive) Immersion.tick(ns, compact)
                if (brainOn) {
                    if (onHome) Net.frame = ns
                    if (compact) {
                        Net.subFrame = ns
                    } else if (!onHome) {
                        val subStepNs = if (active) 31_000_000L else 66_000_000L
                        if (lastSubNs == 0L || ns - lastSubNs >= subStepNs) {
                            Net.subFrame = ns
                            lastSubNs = ns
                        }
                    }
                }
            }

            if (!smoothVsync) {
                val delayMs = when {
                    immMoving || active || decaying || busyAnim -> 50L
                    brainOn -> 160L
                    else -> 200L
                }
                delay(delayMs)
            }
        }
    } finally { Net.pulseDrivers-- }
}

// фон окна: пятна палитры медленно плывут, по точечному полю на бит идёт волна
@Composable
fun Backdrop(modifier: Modifier = Modifier) {
    val p = pal
    val status by Player.status.collectAsState()
    val playing = status == Status.PLAYING
    // Кэш повторяющегося тайла точечного поля (1 ImageShader drawRect вместо 2200 отдельных FillRectOp в Skia Ganesh!)
    val gridCache = remember {
        object {
            var w = 0f; var h = 0f; var step = 0f; var dotPx = 0f
            var tileStep = 0; var tileColor = 0
            var tileShader: org.jetbrains.skia.Shader? = null
            val tilePaint = org.jetbrains.skia.Paint().apply { isAntiAlias = false }
            val litPaint = org.jetbrains.skia.Paint().apply { isAntiAlias = false; mode = org.jetbrains.skia.PaintMode.FILL; color = 0xFFFFFFFF.toInt() }
            var litPos = FloatArray(512 * 12)
            var litTex = FloatArray(512 * 12)
            var litCol = IntArray(512 * 6)
            // Поочерёдная подсветка фоновых градиентов на биты — никогда не мигают все три одновременно
            var lastBeatAt = 0L
            var activeBlob = 0
            val blobGlow = FloatArray(3)
            var lastNs = 0L
        }
    }
    androidx.compose.runtime.DisposableEffect(Unit) {
        onDispose {
            gridCache.tileShader?.close(); gridCache.tileShader = null
            gridCache.tilePaint.close(); gridCache.litPaint.close()
        }
    }
    Canvas(modifier.fillMaxSize()) {
        val immD = if (Immersion.enabledNow) Immersion.depth else 0f
        // На паузе фон полностью статичен — не перерисовываем зря; при игре анимируем пятна и бит-волну
        val animate = Look.motion && playing && (Look.brain || p.covered)
        if (animate) Pulse.frame.let { }
        val t = if (animate) (System.currentTimeMillis() % 10_000_000L) / 1000f else 0f
        val ns = System.nanoTime()
        val dt = if (gridCache.lastNs == 0L) 0.016f else ((ns - gridCache.lastNs) / 1_000_000_000f).coerceIn(0.001f, 0.1f)
        gridCache.lastNs = ns
        drawRect(p.bg)
        if (p.covered) {
            val w = size.width; val h = size.height; val r = max(w, h) * 0.62f
            if (r > 1f) {
                if (Look.motion && Pulse.kickAt != gridCache.lastBeatAt && System.currentTimeMillis() - Pulse.kickAt < 220L) {
                    gridCache.lastBeatAt = Pulse.kickAt
                    gridCache.activeBlob = (gridCache.activeBlob + 1) % 3
                }
                val glowAtt = 1f - kotlin.math.exp(-dt * 4.5f)
                val glowRel = 1f - kotlin.math.exp(-dt * 2.2f)
                for (i in 0..2) {
                    val target = if (i == gridCache.activeBlob) 1f else 0f
                    gridCache.blobGlow[i] += (target - gridCache.blobGlow[i]) * (if (target > gridCache.blobGlow[i]) glowAtt else glowRel)
                }
                val k = if (p.dark) 1f else 0.55f
                val calmK = 1f - 0.6f * Pulse.stCalm                  // BREAKDOWN: пятна палитры гаснут
                val beatPower = Pulse.bass * 0.09f
                fun blob(idx: Int, c: Color, ox: Float, oy: Float, a: Float) {
                    val alpha = ((a + beatPower * gridCache.blobGlow[idx]) * k * calmK).coerceIn(0f, 1f)
                    if (alpha < 0.003f) return
                    val o = Offset(ox, oy)
                    drawCircle(Brush.radialGradient(listOf(c.copy(alpha = alpha), c.copy(alpha = alpha * 0.35f), Color.Transparent), o, r), r, o)
                }
                blob(0, p.acc, w * (0.22f + 0.08f * sin(t * 0.13f)), h * (0.30f + 0.10f * cos(t * 0.11f)), 0.26f)
                blob(1, p.c2, w * (0.80f + 0.07f * cos(t * 0.09f)), h * (0.25f + 0.08f * sin(t * 0.15f)), 0.21f)
                blob(2, p.c3, w * (0.55f + 0.10f * sin(t * 0.07f)), h * (0.92f + 0.06f * cos(t * 0.12f)), 0.20f)
            }
        }
        // точечное поле: один полноэкранный drawRect с повторяющимся 1-тайловым ImageShader (~7 КБ) вместо 2200 FillRectOp;
        // на бит подсвеченные точки в кольце волны рисуются одним DrawVerticesOp.
        if (Look.brain) {
            val stepPx = 22.dp.toPx().toInt().coerceAtLeast(8)
            val step = stepPx.toFloat()
            val dot = 1.6.dp.toPx()
            val beat = if (Look.motion && playing) Pulse.beat() else 0f
            val k = if (p.dark) 1f else 0.7f
            val baseColor = lerpC(p.txt, p.acc, 0.35f).copy(alpha = (0.05f + 0.025f * immD) * k)
            val argb = baseColor.toArgb()
            if (gridCache.tileShader == null || gridCache.tileStep != stepPx || gridCache.tileColor != argb || gridCache.dotPx != dot) {
                gridCache.tileShader?.close()
                val surf = org.jetbrains.skia.Surface.makeRasterN32Premul(stepPx, stepPx)
                val sc = surf.canvas
                val dp = org.jetbrains.skia.Paint().apply { isAntiAlias = true; color = argb }
                val half = dot * 0.5f
                val mid = step * 0.5f
                sc.drawCircle(mid, mid, half, dp)
                dp.close()
                val img = surf.makeImageSnapshot()
                surf.close()
                gridCache.tileShader = img.makeShader(org.jetbrains.skia.FilterTileMode.REPEAT, org.jetbrains.skia.FilterTileMode.REPEAT)
                img.close()
                gridCache.tileStep = stepPx; gridCache.tileColor = argb; gridCache.dotPx = dot
            }
            drawIntoCanvas { canvas ->
                val nc = canvas.nativeCanvas
                gridCache.tilePaint.shader = gridCache.tileShader
                nc.drawRect(org.jetbrains.skia.Rect.makeWH(size.width, size.height), gridCache.tilePaint)
                gridCache.tilePaint.shader = null
                if (beat > 0.01f) {
                    val cx = size.width * 0.5f; val cy = size.height * 0.42f
                    val front = (1 - beat) * max(size.width, size.height) * 0.9f
                    val band = (40f + 26f * Immersion.dropLevel).dp.toPx()
                    val rMin = (front - band).coerceAtLeast(0f); val rMax = front + band
                    val rMin2 = rMin * rMin; val rMax2 = rMax * rMax
                    val litHalf = dot * (1.3f + 0.25f * Immersion.dropLevel) * 0.5f * CIRCLE_QUAD_SCALE
                    val litArgb = p.acc.copy(alpha = (0.05f + (0.22f + 0.16f * Immersion.dropLevel) * beat) * k).toArgb()
                    val cMin = max(0, ((cx - rMax) / step).toInt())
                    val cMax = min((size.width / step).toInt(), ((cx + rMax) / step).toInt() + 1)
                    val rStart = max(0, ((cy - rMax) / step).toInt())
                    val rEnd = min((size.height / step).toInt(), ((cy + rMax) / step).toInt() + 1)
                    var q = 0
                    for (row in rStart..rEnd) {
                        val oy = step * 0.5f + row * step
                        val dy = oy - cy; val dy2 = dy * dy
                        if (dy2 > rMax2) continue
                        for (col in cMin..cMax) {
                            val ox = step * 0.5f + col * step
                            val dx = ox - cx
                            val d2 = dx * dx + dy2
                            if (d2 in rMin2..rMax2) {
                                val pi = q * 12
                                if (pi + 12 > gridCache.litPos.size) {
                                    val cap = max(gridCache.litPos.size * 2, pi + 12)
                                    gridCache.litPos = gridCache.litPos.copyOf(cap)
                                    gridCache.litTex = gridCache.litTex.copyOf(cap)
                                    gridCache.litCol = gridCache.litCol.copyOf(cap ushr 1)
                                }
                                val l = ox - litHalf; val t2 = oy - litHalf; val r2 = ox + litHalf; val b2 = oy + litHalf
                                gridCache.litPos[pi] = l;      gridCache.litPos[pi + 1] = t2
                                gridCache.litPos[pi + 2] = r2; gridCache.litPos[pi + 3] = t2
                                gridCache.litPos[pi + 4] = r2; gridCache.litPos[pi + 5] = b2
                                gridCache.litPos[pi + 6] = l;  gridCache.litPos[pi + 7] = t2
                                gridCache.litPos[pi + 8] = r2; gridCache.litPos[pi + 9] = b2
                                gridCache.litPos[pi + 10] = l; gridCache.litPos[pi + 11] = b2
                                gridCache.litTex[pi] = 0f;         gridCache.litTex[pi + 1] = 0f
                                gridCache.litTex[pi + 2] = CIRCLE_TEX; gridCache.litTex[pi + 3] = 0f
                                gridCache.litTex[pi + 4] = CIRCLE_TEX; gridCache.litTex[pi + 5] = CIRCLE_TEX
                                gridCache.litTex[pi + 6] = 0f;         gridCache.litTex[pi + 7] = 0f
                                gridCache.litTex[pi + 8] = CIRCLE_TEX; gridCache.litTex[pi + 9] = CIRCLE_TEX
                                gridCache.litTex[pi + 10] = 0f;        gridCache.litTex[pi + 11] = CIRCLE_TEX
                                val ci = q * 6
                                gridCache.litCol[ci] = litArgb;     gridCache.litCol[ci + 1] = litArgb; gridCache.litCol[ci + 2] = litArgb
                                gridCache.litCol[ci + 3] = litArgb; gridCache.litCol[ci + 4] = litArgb; gridCache.litCol[ci + 5] = litArgb
                                q++
                                if (q >= 4000) break
                            }
                        }
                        if (q >= 4000) break
                    }
                    if (q > 0) {
                        // indices=null: обход утечки JNI GetShortArrayElements в Skiko _nDrawVertices
                        gridCache.litPaint.shader = circleShader
                        nc.drawVertices(
                            org.jetbrains.skia.VertexMode.TRIANGLES,
                            gridCache.litPos.copyOf(q * 12),
                            gridCache.litCol.copyOf(q * 6),
                            gridCache.litTex.copyOf(q * 12),
                            null,
                            org.jetbrains.skia.BlendMode.MODULATE,
                            gridCache.litPaint,
                        )
                        gridCache.litPaint.shader = null
                    }
                }
            }
        }
    }
}

// Любой клик отзывается кольцом из точек — тот же язык, что у мозга.
object Ripples {
    val list = mutableStateListOf<Pair<Offset, Long>>()
    /** Последнее нажатие в окне — к нему мозг тянет линии, когда трек включают кликом. */
    @Volatile var last: Pair<Offset, Long>? = null
    fun at(o: Offset) { last = o to System.currentTimeMillis(); if (Look.motion) { list += o to System.currentTimeMillis(); if (list.size > 6) list.removeAt(0) } }
}

fun Modifier.rippleCatcher() = pointerInput(Unit) {
    awaitPointerEventScope {
        while (true) {
            val e = awaitPointerEvent(PointerEventPass.Initial)
            if (e.type == PointerEventType.Press) e.changes.firstOrNull()?.let { Ripples.at(it.position) }
        }
    }
}

@Composable
fun RippleLayer() {
    val acc = pal.acc
    if (Ripples.list.isEmpty()) return
    var tick by remember { mutableLongStateOf(0L) }
    // локальный тик только пока живы кольца — на паузе тоже плавно анимируется, а в покое стоит 0% CPU
    LaunchedEffect(Ripples.list.isNotEmpty()) {
        while (Ripples.list.isNotEmpty()) {
            val now = System.currentTimeMillis()
            Ripples.list.removeAll { now - it.second > 560 }
            tick = now
            delay(16)
        }
    }
    Canvas(Modifier.fillMaxSize()) {
        tick.let { }
        val now = System.currentTimeMillis()
        for ((o, at) in Ripples.list) {
            val age = now - at
            if (age < 0 || age > 560) continue
            val u = (age / 560f).coerceIn(0f, 1f)
            val e = 1 - (1 - u) * (1 - u) * (1 - u)
            val r = 6.dp.toPx() + 22.dp.toPx() * e
            val rad = 1.6.dp.toPx() * (1 - u * 0.6f)
            for (i in 0 until 10) {
                val a = i / 10f * 2 * PI.toFloat() + u * 0.6f
                drawCircle(acc.copy(alpha = (1 - u) * 0.9f), rad, Offset(o.x + cos(a) * r, o.y + sin(a) * r))
            }
        }
    }
}
