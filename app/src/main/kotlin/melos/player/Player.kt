package melos.player

import com.badmanners.murglar.lib.core.model.event.PlayerEvent
import com.badmanners.murglar.lib.core.model.node.NodeType
import com.badmanners.murglar.lib.core.model.radio.BaseRadio
import com.badmanners.murglar.lib.core.model.track.BaseTrack
import com.badmanners.murglar.lib.core.model.track.source.Container
import com.badmanners.murglar.lib.core.model.track.source.Source
import com.badmanners.murglar.lib.core.network.NetworkRequest
import com.badmanners.murglar.lib.core.network.ResponseConverters
import melos.builtin.FTrack
import melos.core.Paths
import melos.core.Settings
import melos.core.json
import melos.host.HttpNetwork
import melos.host.Log
import melos.host.Services
import melos.host.Toasts
import melos.library.Library
import melos.library.Snap
import melos.library.snap
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.conflate
import kotlinx.coroutines.flow.debounce
import kotlinx.coroutines.flow.launchIn
import kotlinx.coroutines.flow.onEach
import kotlinx.coroutines.launch
import kotlinx.serialization.Serializable
import java.io.File
import kotlin.math.abs
import kotlin.math.roundToInt
import kotlin.math.pow

enum class Repeat { OFF, ALL, ONE }

enum class Quality(val label: String, val maxKbps: Int) { BEST("Лучшее", 100_000), NORMAL("Обычное", 192), ECONOMY("Экономия", 128) }

// Очередь, переходы, волны и всё, что Murglar делает вокруг плеера; звук — VlcEngine.
object Player {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val store = Settings.store

    @Volatile private var engine: VlcEngine? = null
    internal val debugEngine get() = engine                           // отладка: EqProbe
    val available get() = VlcEngine.found

    private val _queue = MutableStateFlow<List<BaseTrack>>(emptyList()); val queue = _queue.asStateFlow()
    private val _index = MutableStateFlow(-1); val index = _index.asStateFlow()
    private val _current = MutableStateFlow<BaseTrack?>(null); val current = _current.asStateFlow()
    private val _status = MutableStateFlow(Status.IDLE); val status = _status.asStateFlow()
    private val _time = MutableStateFlow(0L); val time = _time.asStateFlow()
    private val _length = MutableStateFlow(0L); val length = _length.asStateFlow()
    private val _nowPlaying = MutableStateFlow<String?>(null); val nowPlaying = _nowPlaying.asStateFlow()
    private val _context = MutableStateFlow<String?>(null); val context = _context.asStateFlow()
    private val _radio = MutableStateFlow<BaseRadio?>(null); val radio = _radio.asStateFlow()

    val volume = MutableStateFlow((store.long("volume")?.toInt() ?: 80).coerceIn(0, 100))
    val shuffle = MutableStateFlow(store.bool("shuffle") ?: false)
    val repeat = MutableStateFlow(store.string("repeat")?.let { runCatching { Repeat.valueOf(it) }.getOrNull() } ?: Repeat.OFF)
    val rate = MutableStateFlow(1f)
    val quality = MutableStateFlow(store.string("quality")?.let { runCatching { Quality.valueOf(it) }.getOrNull() } ?: Quality.BEST)
    // как в Murglar: звук идёт из VLC прямо в систему; через Melos — по желанию (живой спектр для мозга)
    val tapAudio = MutableStateFlow(store.bool("tapAudio.v5") ?: true)        // звук через Melos: эквалайзер VLC применяется сразу (VLC напрямую — с задержкой буфера)
    /** Выравнивание громкости по gain/peak трека (ReplayGain / EBU R128 от сервиса). */
    val normalize = MutableStateFlow(store.bool("normalize.v2") ?: false)   // по умолчанию выкл., как исходный мастер
// эквалайзер как в Murglar: вкл/выкл отдельно от значений, движение полосы ставит «Свой»
    val eqOn = MutableStateFlow(store.bool("eq.on") ?: (store.string("eq.preset") != null))
    val eqPreset = MutableStateFlow(store.string("eq.preset") ?: "custom")
    val eqAmps = MutableStateFlow(store.string("eq.amps")?.split(',')?.mapNotNull { it.toFloatOrNull() }?.takeIf { it.size == 10 } ?: List(10) { 0f })   // без округления: значения из Murglar дробные
// усиление в шкале VLC: «без изменений» = +12; при смене шкалы старое значение сбрасываем
    val eqPreamp = MutableStateFlow(store.double("eq.preamp")?.toFloat() ?: VLC_UNITY_PREAMP)

// плавная смена: второй движок VLC подхватывает следующий трек заранее, кривые громкости — постоянная мощность
    val xfOn = MutableStateFlow(store.bool("xf.on") ?: false)
    val xfOutSec = MutableStateFlow((store.double("xf.out") ?: 4.0).toFloat())
    val xfInSec = MutableStateFlow((store.double("xf.in") ?: 4.0).toFloat())
    val xfNoSameAlbum = MutableStateFlow(store.bool("xf.sameAlbum") ?: true)

    @Volatile private var xfEngine: VlcEngine? = null
    @Volatile private var fadeJob: Job? = null
    private val fading = java.util.concurrent.atomic.AtomicBoolean(false)
    private val fadeLock = Any()
    private val engineJobs = java.util.concurrent.ConcurrentHashMap<VlcEngine, List<Job>>()

    private fun releaseEngine(e: VlcEngine?) {
        if (e == null) return
        engineJobs.remove(e)?.forEach { it.cancel() }
        e.release()
    }

    private val _sleepAt = MutableStateFlow<Long?>(null); val sleepAt = _sleepAt.asStateFlow()
    private var sleepJob: Job? = null
    @Volatile private var sleepFading = false

    @Volatile private var timeSnap = 0L to 0L

    /** Позиция, которую сейчас слышно: время VLC, интерполированное между его обновлениями, минус буфер вывода. */
    fun positionMs(): Long {
        val (base, at) = timeSnap
        val extra = if (_status.value == Status.PLAYING && at > 0) ((System.currentTimeMillis() - at).coerceIn(0, 1000) * rate.value).toLong() else 0L
        return (base + extra - (if (tapping) engine?.bufferedMs ?: 0 else 0)).coerceAtLeast(0L)
    }

    private var loadJob: Job? = null
    private val failures = java.util.concurrent.atomic.AtomicInteger(0)
    private val playGen = java.util.concurrent.atomic.AtomicLong(0)
    private var startedAt = 0L
    @Volatile private var order: List<Int> = emptyList()       // порядок при перемешивании: индексы очереди

    fun init() {
        // Ленивая инициализация libVLC и CoreAudio/JavaSound: не грузим нативный движок в RAM до первого воспроизведения
        volume.onEach { applyVolume(); store.put("volume", it) }.launchIn(scope)
        normalize.onEach { applyVolume(); store.put("normalize.v2", it) }.launchIn(scope)
        _current.onEach { applyVolume() }.launchIn(scope)
        shuffle.onEach { store.put("shuffle", it); rebuildOrder() }.launchIn(scope)
        repeat.onEach { store.put("repeat", it.name) }.launchIn(scope)
        quality.onEach { store.put("quality", it.name) }.launchIn(scope)
        rate.onEach { engine?.setRate(it) }.launchIn(scope)
        // одно применение за раз и не чаще ~25 раз в секунду: VLC перестраивает фильтр на каждое изменение
        combine(eqOn, eqPreset, eqAmps, eqPreamp) { on, p, a, pre -> EqState(on, p, a, pre) }.conflate().onEach { st ->
            store.put("eq.v2", true); store.put("eq.on", st.on); store.put("eq.preset", st.preset); store.put("eq.amps", st.amps.joinToString(",")); store.put("eq.preamp", st.preamp)
            applyEq(st)
            xfEngine?.let { applyEq(st, it) }
// применяем редко: каждый старт фильтров VLC при выводе самим VLC слышно с запаздыванием
            delay(if (engine?.tapping == true) 40 else 250)
        }.launchIn(scope)
        xfOn.onEach { store.put("xf.on", it) }.launchIn(scope)
        xfOutSec.onEach { store.put("xf.out", it.toDouble()) }.launchIn(scope)
        xfInSec.onEach { store.put("xf.in", it.toDouble()) }.launchIn(scope)
        xfNoSameAlbum.onEach { store.put("xf.sameAlbum", it) }.launchIn(scope)
        rate.onEach { xfEngine?.setRate(it) }.launchIn(scope)
        scope.launch { fadeWatcher() }
        // каждый запуск — чистая Главная: прошлую очередь и текущий трек не восстанавливаем (старый файл сессии удаляем)
        runCatching { Paths.file("queue.json").delete() }
    }

    private val engineLock = Any()

    /** Движок создаётся лениво при первом воспроизведении (экономит ~25–40 МБ RAM и потоки CoreAudio в простое). */
    private fun ensureEngine(): VlcEngine? {
        engine?.let { return it }
        if (!available) return null
        return synchronized(engineLock) {
            engine ?: newEngine(tapAudio.value).also { engine = it }
        }
    }

    /** «Проверить снова» после установки VLC: true — плеер заработал без перезапуска приложения. */
    fun recheckVlc(): Boolean {
        if (engine != null || available) return true
        if (!VlcEngine.rediscover()) return false
        Toasts.shortNotify("VLC найден — плеер готов")
        return true
    }

    // MELOS_SILENT=1 (отладка): весь тракт работает, но в устройство идёт тишина
    private val silent = System.getenv("MELOS_SILENT") == "1"

    private fun newEngine(tap: Boolean): VlcEngine = newWiredEngine(tap, analyze = true)

    /** Движок с полной обвязкой событий; в состояние плеера пишут только когда он — engine (гост кроссфейда молчит до подмены). */
    private fun newWiredEngine(tap: Boolean, analyze: Boolean = true): VlcEngine {
        var e = VlcEngine(tap || silent, silent)
        // вывод через Melos не поднялся (Java Sound не дал линию) — молчание недопустимо: играем напрямую через VLC
        if ((tap || silent) && !e.tapping) {
            Log.w("Player", "вывод через Melos недоступен — VLC напрямую")
            if (!silent) Toasts.error("«Звук через Melos» не поднялся на этой системе — играю напрямую через VLC")
            releaseEngine(e)
            e = VlcEngine(false, silent)
        }
        e.feedAnalyzer = analyze
        return e.apply {
            e.onFinished = { if (e === engine && !fading.get()) scope.launch { onTrackEnd(natural = true) } }
            e.onError = { if (e === engine) scope.launch { onEngineError() } }
            engineJobs[e] = listOf(
                e.status.onEach { if (e === engine) { if (System.getenv("MELOS_EQTEST") == "1") Log.i("Status", it.name); _status.value = it } }.launchIn(scope),
                e.time.onEach { if (e === engine) { _time.value = it; timeSnap = it to System.currentTimeMillis() } }.launchIn(scope),
                e.length.onEach { if (e === engine && it > 0) _length.value = it }.launchIn(scope),
                e.nowPlaying.onEach { if (e === engine) _nowPlaying.value = it }.launchIn(scope),
            )
            e.setVolume(effectiveVolume())
            applyEq(EqState(eqOn.value, eqPreset.value, eqAmps.value, eqPreamp.value), e)
        }
    }

    /** Смена режима вывода звука пересоздаёт плеер — callback у libVLC ставится только до старта. */
    fun setTap(on: Boolean) {
        cancelFade()
        tapAudio.value = on; store.put("tapAudio.v5", on)
        if (engine == null) return
        val resumeAt = _status.value.takeIf { it == Status.PLAYING || it == Status.PAUSED }
        val pos = _time.value
        synchronized(engineLock) {
            releaseEngine(engine)
            engine = null
        }
        _status.value = Status.IDLE                      // новый движок пуст: старый статус (например, PAUSED) больше не правда
        ensureEngine()
        if (_current.value != null && resumeAt != null) playIndex(_index.value, pos)   // продолжаем и после паузы
    }

    val tapping get() = engine?.tapping == true

    private fun gainFactor(t: BaseTrack?): Float {
        if (!normalize.value || t == null) return 1f
        val db = t.gain?.let { Regex("[-+]?\\d+(\\.\\d+)?").find(it)?.value?.toFloatOrNull() } ?: return 1f
        var f = 10f.pow(db / 20f)
        t.peak?.takeIf { it > 0 }?.let { f = minOf(f, (1.0 / it).toFloat()) }
        return f.coerceIn(0.25f, 2f)
    }

// поправку вносим через кубический корень: VLC переводит проценты в усиление по кубу (80 % = −5,8 дБ)
    // эквалайзер на громкость не влияет — усиление и полосы уходят в VLC как есть
    private fun effectiveVolume() = (volume.value * gainFactor(_current.value).toDouble().pow(1.0 / 3).toFloat()).roundToInt().coerceIn(0, 150)
    private fun applyVolume() { engine?.setVolume(effectiveVolume()) }

    /** Насколько итоговая кривая эквалайзера выходит выше исходного уровня, дБ (> 0 — громкие места будут перегружаться). */
    fun eqOverDb(amps: List<Float> = eqAmps.value, preamp: Float = eqPreamp.value) =
        PcmEqualizer.peakDb(amps) + preamp - VLC_UNITY_PREAMP

        data class EqState(val on: Boolean, val preset: String, val amps: List<Float>, val preamp: Float)

// у VLC «без изменений» = усиление +12 (вход фильтра ослаблен в 4 раза) — в обоих режимах вывода
    private fun applyEq(st: EqState, target: VlcEngine? = engine) {
        val e = target ?: return
        Log.i("Eq", "применяю: ${if (st.on) "вкл" else "выкл"}, усиление ${st.preamp}, полосы ${st.amps.joinToString(" ") { "%.0f".format(it) }}, " +
            if (e.tapping) "через Melos" else "VLC напрямую")
        e.pcmEq.set(false, 0f, emptyList())                          // свой эквалайзер не нужен — везде эквалайзер VLC, как в Murglar
        if (!st.on) { e.setEqualizer(null); return }
        val q = VlcEngine.factory.equalizer().newEqualizer()
        q.setPreamp(st.preamp.coerceIn(-20f, 20f))
        q.setAmps(FloatArray(q.bandCount()) { i -> st.amps.getOrElse(i) { 0f }.coerceIn(-20f, 20f) })
        e.setEqualizer(q)
    }

    const val VLC_UNITY_PREAMP = 12f

    /** Настройки эквалайзера установленного Murglar Desktop (его файл настроек), если он есть на этом компьютере. */
    private val murglarPrefs: java.io.File? get() {
        val user = System.getProperty("user.home")
        return listOf(
            "$user/Library/Application Support/Murglar/data/config/preferences/murglar.json",
            "${System.getenv("APPDATA") ?: "$user/AppData/Roaming"}/Murglar/data/config/preferences/murglar.json",
            "$user/.local/share/Murglar/data/config/preferences/murglar.json",
        ).map { java.io.File(it) }.firstOrNull { it.isFile }
    }

    val hasMurglarEq: Boolean get() = murglarPrefs != null

    /** Ставит те же числа, что в эквалайзере Murglar: шкала у нас та же (VLC как есть), значения — без округления. */
    fun importMurglarEq(): Boolean = runCatching {
        val o = json.parseToJsonElement(murglarPrefs!!.readText()) as kotlinx.serialization.json.JsonObject
        fun num(k: String) = (o[k] as? kotlinx.serialization.json.JsonPrimitive)?.content?.toFloatOrNull()
        val amps = List(10) { i -> num("equalizer_band_$i") ?: 0f }
        eqAmps.value = amps
        eqPreamp.value = num("equalizer_preamp") ?: VLC_UNITY_PREAMP
        eqPreset.value = "custom"
        eqOn.value = (o["equalizer_enabled"] as? kotlinx.serialization.json.JsonPrimitive)?.content != "false"
        Log.i("Eq", "из Murglar: усиление ${eqPreamp.value}, полосы $amps")
    }.onFailure { Log.w("Eq", "не прочитал настройки Murglar: ${it.message}") }.isSuccess

    /** Пресет VLC: кривая полос и усиление как есть (округлено до 1 дБ). */
    fun loadEqPreset(name: String) {
        if (name != "custom") runCatching { VlcEngine.preset(name) }.getOrNull()?.let { p ->
            eqAmps.value = p.amps().map { kotlin.math.round(it) }
            eqPreamp.value = kotlin.math.round(p.preamp()).coerceIn(-20f, 20f)
        }
        eqPreset.value = name
    }


    fun playList(tracks: List<BaseTrack>, start: Int = 0, context: String? = null, radio: BaseRadio? = null) {
        if (tracks.isEmpty()) return
        _queue.value = tracks
        _context.value = context
        _radio.value = radio
        rebuildOrder(keep = start)
        playIndex(start)
    }

    fun playRadio(radio: BaseRadio, context: String = radio.nodeName) {
        loadJob?.cancel()
        playGen.incrementAndGet()
        _status.value = Status.OPENING
        loadJob = scope.launch {
            try {
                val service = Services.forNode(radio) ?: error("Нет сервиса для волны")
                val update = service.murglar.nodeResolver.getRadioContent(radio, null)
                val tracks = update.nextTracks.filterIsInstance<BaseTrack>().filter { !Library.isDisliked(it) }
                if (tracks.isEmpty()) error("Волна пуста")
                playList(tracks, 0, context, update.updatedRadio)
            } catch (e: kotlinx.coroutines.CancellationException) {
                throw e
            } catch (e: Exception) {
                _status.value = Status.ERROR; Toasts.error("Волна: ${e.message}")
            }
        }
    }

    fun playNext(track: BaseTrack) = insert(listOf(track), afterCurrent = true)
    fun enqueue(tracks: List<BaseTrack>) = insert(tracks, afterCurrent = false)

    private fun insert(tracks: List<BaseTrack>, afterCurrent: Boolean) {
        if (tracks.isEmpty()) return
        if (_queue.value.isEmpty()) { playList(tracks); return }
        if (fading.get()) cancelFade()
        val q = _queue.value.toMutableList()
        val curIdx = _index.value
        val at = if (afterCurrent) (curIdx + 1).coerceIn(0, q.size) else q.size
        q.addAll(at, tracks)
        _queue.value = q
        if (shuffle.value && _radio.value == null && order.isNotEmpty()) {
            val shifted = order.map { if (it >= at) it + tracks.size else it }.toMutableList()
            val added = (at until at + tracks.size).toList()
            val pos = shifted.indexOf(curIdx)
            if (afterCurrent && pos >= 0) shifted.addAll(pos + 1, added) else shifted.addAll(added)
            order = shifted
        } else {
            rebuildOrder(keep = curIdx)
        }
        Toasts.shortNotify(if (afterCurrent) "Сыграет следующим" else "Добавлено в очередь: ${tracks.size}")
    }

    fun removeAt(i: Int) {
        if (fading.get()) cancelFade()
        val q = _queue.value.toMutableList()
        if (i !in q.indices) return
        q.removeAt(i)
        _queue.value = q
        when {
            i < _index.value -> _index.value -= 1
            i == _index.value -> if (q.isEmpty()) stop() else playIndex(i.coerceAtMost(q.lastIndex))
        }
        rebuildOrder(keep = _index.value)
    }

    fun move(from: Int, to: Int) {
        if (fading.get()) cancelFade()
        val q = _queue.value.toMutableList()
        if (from !in q.indices || to !in q.indices || from == to) return
        q.add(to, q.removeAt(from))
        _queue.value = q
        val cur = _index.value
        if (cur in q.indices) {
            _index.value = when {
                cur == from -> to
                from < cur && to >= cur -> cur - 1
                from > cur && to <= cur -> cur + 1
                else -> cur
            }
        }
        rebuildOrder(keep = _index.value)
    }

    fun clearUpcoming() {
        if (fading.get()) cancelFade()
        val i = _index.value
        _queue.value = _queue.value.take(i + 1)
        _radio.value = null
        rebuildOrder(keep = i)
    }

    private fun rebuildOrder(keep: Int = _index.value) {
        val n = _queue.value.size
        // волна идёт строго по порядку: «перемешать» на неё не действует
        order = if (shuffle.value && n > 1 && _radio.value == null) {
            val rest = (0 until n).filter { it != keep }.shuffled()
            if (keep in 0 until n) listOf(keep) + rest else rest
        } else (0 until n).toList()
    }

    private fun neighbourFrom(curIdx: Int, step: Int): Int? {
        val q = _queue.value
        if (q.isEmpty()) return null
        val pos = order.indexOf(curIdx)
        if (pos < 0) return null
        val next = pos + step
        return when {
            next in order.indices -> order[next]
            repeat.value == Repeat.ALL && step > 0 -> order.first()
            repeat.value == Repeat.ALL && step < 0 -> order.last()
            else -> null
        }
    }

    private fun neighbour(step: Int): Int? = neighbourFrom(_index.value, step)


    fun toggle() = when (_status.value) {
        Status.PLAYING -> { engine?.pause(); xfEngine?.pause() }         // посреди кроссфейда замирают оба
        Status.PAUSED -> when (engine?.status?.value) {
            // интерфейс отстал от движка: играет — только синхроняем статус, перезапускать нельзя
            Status.PLAYING -> _status.value = Status.PLAYING
            Status.IDLE, Status.ENDED, Status.ERROR -> if (_index.value >= 0) playIndex(_index.value, startPosition()) else Unit
            else -> { engine?.resume(); xfEngine?.resume() }
        }
// застряли в OPENING/BUFFERING с мёртвой загрузкой — «Плей» перезапускает трек с той же позиции
        Status.OPENING, Status.BUFFERING -> when (engine?.status?.value) {
            Status.PLAYING, Status.PAUSED -> _status.value = engine!!.status.value   // рассинхрон — прав движок
            else -> if (loadJob?.isActive != true && _index.value >= 0) playIndex(_index.value, startPosition()) else Unit
        }
        // трек ещё не загружен — с позиции, куда перемотали (или где остановились до перезапуска)
        Status.IDLE, Status.ENDED, Status.ERROR -> if (_index.value >= 0) playIndex(_index.value, startPosition()) else Unit
    }

    private fun tryStartFade(ni: Int, overlapSec: Float): Boolean {
        if (engine == null || !fading.compareAndSet(false, true)) return false
        fadeJob = scope.launch { runFade(ni, overlapSec) }
        return true
    }

    fun next() {
        val ni = nextPlayable() ?: run { scope.launch { onTrackEnd(natural = false) }; return }
        // ручное переключение — короткий кроссфейд 0.4 с, если играет и «Плавная смена» включена
        if (xfOn.value && _status.value == Status.PLAYING && !isLive(_current.value) && tryStartFade(ni, 0.4f)) return
        scope.launch { onTrackEnd(natural = false) }
    }

    fun prev() {
        if (_time.value > 3000) { seek(0); return }
        val pi = neighbour(-1)
        if (xfOn.value && pi != null && _status.value == Status.PLAYING && !isLive(_current.value) && tryStartFade(pi, 0.4f)) return
        pi?.let { playIndex(it) } ?: seek(0)
    }

    fun seek(ms: Long) {
        if (fading.get()) cancelFade()                                  // перемотка посреди смены — гасим кроссфейд
        if (_length.value <= 0) return
        val t = ms.coerceIn(0, _length.value)
        if (loaded) engine?.seek(t) else { _time.value = t; timeSnap = t to 0L }   // не загружен — запомним, «Плей» начнёт отсюда
    }

    /** Трек открыт в VLC: перемотку можно отдать ему. Иначе позиция просто запоминается. */
    private val loaded get() = _status.value !in setOf(Status.IDLE, Status.ENDED, Status.ERROR)

    private fun startPosition(): Long {
        val t = _time.value
        return if (t in 1 until _length.value - 1000) t else 0          // доиграл до конца — сначала
    }
    fun seekBy(delta: Long) = seek(_time.value + delta)
    fun stop() { cancelFade(); engine?.stop(); _status.value = Status.IDLE }

    fun jump(i: Int) { if (i in _queue.value.indices) { playIndex(i) } }

    private suspend fun onTrackEnd(natural: Boolean) {
        reportEnd()
        if (natural && repeat.value == Repeat.ONE) { playIndex(_index.value); return }
        maybeExtendRadio(force = true)
        // дальше — первый трек, который не в «Не нравится» (выбранный вручную всё равно играет)
        val next = nextPlayable()
        if (next != null) playIndex(next)
        else { _status.value = Status.ENDED; if (!natural) engine?.stop() }
    }

    private suspend fun onEngineError() {
        val gen = playGen.get()
        val t = _current.value
        Log.w("Player", "VLC error on ${t?.tag}")
        if (failures.incrementAndGet() >= 3) { Toasts.error("Не удаётся воспроизвести несколько треков подряд"); failures.set(0); return }
        Toasts.error("Не играет: ${t?.title ?: "трек"} — следующий")
        delay(900)
        if (playGen.get() != gen) return                                // пользователь уже включил другой трек
        onTrackEnd(natural = false)
    }

    // Волна подгружается заранее, чтобы следующий трек уже был в очереди.
    private suspend fun maybeExtendRadio(force: Boolean = false) {
        val radio = _radio.value ?: return
        val left = _queue.value.size - 1 - _index.value
        if (left > 2 && !force) return
        if (left > 0 && force) return
        try {
            val service = Services.forNode(radio) ?: return
            val update = service.murglar.nodeResolver.getRadioContent(radio, null)
            _radio.value = update.updatedRadio
            val known = _queue.value.map { it.mediaId }.toSet()
            val fresh = update.nextTracks.filterIsInstance<BaseTrack>().filter { it.mediaId !in known && !Library.isDisliked(it) }
            // новая порция — только в конец, сыгранное не трогаем (раньше порядок пересобирался и треки шли по кругу)
            if (fresh.isNotEmpty()) { val from = _queue.value.size; _queue.value = _queue.value + fresh; order = order + (from until _queue.value.size) }
        } catch (e: kotlinx.coroutines.CancellationException) {
            throw e
        } catch (e: Exception) {
            Log.w("Player", "radio: ${e.message}")
        }
    }

    /** Следующий в очереди без «Не нравится» (не мутирует _index — безопасно звать из fadeWatcher). */
    private fun nextPlayable(): Int? {
        val q = _queue.value
        var cur = _index.value
        var n = neighbourFrom(cur, +1)
        var guard = q.size
        while (n != null && guard-- > 0 && Library.isDisliked(q[n])) {
            cur = n
            n = neighbourFrom(cur, +1)
        }
        return if (n != null && !Library.isDisliked(q[n])) n else null
    }

    // --- Плавная смена (кроссфейд) ---
    // Второй движок VLC готовит следующий трек заранее; на подходе к концу оба движка играют,
    // кривые громкости — постоянная мощность (cos вниз / sin вверх). В середине смены трек «мозга»,
    // история и данные для ОС переходят на новый трек.

    private fun sameAlbum(a: BaseTrack?, b: BaseTrack?) =
        a?.albumId != null && b?.albumId != null && a.albumId == b.albumId

    /** Наблюдает позицию и заводит кроссфейд незадолго до конца трека. */
    private suspend fun CoroutineScope.fadeWatcher() {
        while (true) {
            delay(250)
            if (!xfOn.value || fading.get() || _status.value != Status.PLAYING || repeat.value == Repeat.ONE) continue
            if (isLive(_current.value) || _length.value <= 0) continue
            val ni = nextPlayable() ?: continue                        // последний трек очереди — доигрывает сам
            val cur = _current.value ?: continue
            val next = _queue.value.getOrNull(ni) ?: continue
            if (xfNoSameAlbum.value && sameAlbum(cur, next)) continue
            val outS = xfOutSec.value.coerceAtMost(_length.value / 3000f)   // не больше трети длины
            if (outS < 0.5f) continue
            val left = _length.value - positionMs()
            if (left > outS * 1000 + 500) continue
            Log.i("XF", "заводим смену: осталось ${left / 1000} с → «${next.title}»")
            tryStartFade(ni, outS)
        }
    }

    /** В прямом режиме VLC громкость кубическая: компенсируем корнем 3-й степени, чтобы не было провала −6 дБ в середине. */
    private fun vlcFadeVol(baseVol: Int, g: Float): Int =
        (baseVol * g.coerceIn(0f, 1f).toDouble().pow(1.0 / 3.0)).roundToInt().coerceIn(0, 150)

    /** Кроссфейд на трек ni; вызывается только через [tryStartFade], который уже захватил [fading]. */
    private suspend fun runFade(ni: Int, overlapSec: Float) {
        val main = engine ?: run { fading.set(false); return }
        val next = _queue.value.getOrNull(ni) ?: run { fading.set(false); return }
        val lenMs = _length.value
        // manual — ручное переключение (0.4 с): фейд от нажатия по часам, к концу трека не привязан
        val manual = overlapSec <= 1f
        if (!manual && lenMs <= 0) { fading.set(false); return }
        try {
            val outS = if (manual) overlapSec.coerceIn(0.2f, 2f) else overlapSec.coerceIn(0.2f, maxOf(1f, lenMs / 3000f))
            val inS = if (manual) outS
            else if (overlapSec > 0.45f) xfInSec.value.coerceIn(0.2f, maxOf(0.5f, next.durationMs / 3000f)) else overlapSec
            val xfVol = (volume.value * gainFactor(next).toDouble().pow(1.0 / 3).toFloat()).roundToInt().coerceIn(0, 150)
            // второй движок: с той же обвязкой событий (после подмены он — engine), в Analyzer до подмены не пишет
            val xf = newWiredEngine(tapAudio.value, analyze = false)
            if (xf.tapping) { xf.fadeK = 0f; xf.setVolume(xfVol) } else xf.setVolume(0)
            xf.setRate(rate.value)
            Log.i("XF", "готовлю «${next.title}» — ${if (manual) "вручную" else "за ${((lenMs - positionMs()) / 1000)} с до конца"} (захват ${outS} с)")
            synchronized(fadeLock) { xfEngine = xf }
            val mrl = try { resolve(next) } catch (e: kotlinx.coroutines.CancellationException) { throw e }
            catch (e: Exception) {
                Log.w("XF", "«${next.title}» не приготовился: ${e.message} — переключаюсь как обычно")
                onTrackEnd(natural = false); return
            }
            val mainVol = effectiveVolume()
            var swapped = false
            if (manual) {
                xf.play(mrl, 0)
                // старый затихает от нажатия, новый нарастает с нуля; подмена — в середине смены
                var fadeMs = 0L; var lastTick = System.currentTimeMillis()
                while (fadeMs < inS * 1000 + 250) {
                    if (_status.value != Status.PLAYING) {             // пауза — замораживаем и часы фейда
                        val other = if (swapped) main else xf
                        other.pause()
                        while (_status.value != Status.PLAYING) {
                            if (_status.value in setOf(Status.ENDED, Status.ERROR)) return
                            delay(80)
                        }
                        other.resume()
                        lastTick = System.currentTimeMillis()
                    }
                    val now = System.currentTimeMillis()
                    fadeMs += now - lastTick; lastTick = now
                    val gOut = kotlin.math.cos((fadeMs / (outS * 1000f)).coerceIn(0f, 1f) * (Math.PI.toFloat() / 2))
                    val gIn = kotlin.math.sin((fadeMs / (inS * 1000f)).coerceIn(0f, 1f) * (Math.PI.toFloat() / 2))
                    if (main.tapping) main.fadeK = gOut else main.setVolume(vlcFadeVol(mainVol, gOut))
                    if (xf.tapping) xf.fadeK = gIn else xf.setVolume(vlcFadeVol(xfVol, gIn))
                    if (!swapped && fadeMs >= maxOf(outS, inS) * 500) {
                        Log.i("XF", "середина ручной смены → «${next.title}»")
                        swapTo(ni, next, mrl, xf)
                        swapped = true
                    }
                    delay(25)
                }
            } else {
                while (positionMs() < lenMs - inS * 1000 - 120) {      // ждём места у конца; на паузе просто ждём
                    if (_status.value == Status.ENDED || _status.value == Status.ERROR) return
                    delay(40)
                }
                xf.play(mrl, 0)
                while (true) {
                    if (_status.value == Status.PAUSED) {              // пауза посреди смены — замирают оба (OPENING/BUFFERING нового трека не ставят старый на паузу)
                        val other = if (swapped) main else xf
                        other.pause()
                        while (_status.value == Status.PAUSED) delay(80)
                        if (_status.value in setOf(Status.ENDED, Status.ERROR)) return
                        other.resume()
                    }
                    if (_status.value in setOf(Status.ENDED, Status.ERROR)) return
                    val tMain = main.time.value
                    val tXf = xf.time.value
                    val kOut = ((lenMs - tMain).toFloat() / (outS * 1000)).coerceIn(0f, 1f)
                    val kIn = (tXf.toFloat() / (inS * 1000)).coerceIn(0f, 1f)
                    // постоянная мощность: kOut 1→0 (sin: 1→0), kIn 0→1 (sin: 0→1); при kOut = 1 − kIn сумма квадратов = 1
                    val gOut = kotlin.math.sin(kOut * Math.PI / 2).toFloat()
                    val gIn = kotlin.math.sin(kIn * Math.PI / 2).toFloat()
                    if (main.tapping) main.fadeK = gOut else main.setVolume(vlcFadeVol(mainVol, gOut))
                    if (xf.tapping) xf.fadeK = gIn else xf.setVolume(vlcFadeVol(xfVol, gIn))
                    if (!swapped && positionMs() >= lenMs - maxOf(outS, inS) * 500) {
                        Log.i("XF", "середина смены → «${next.title}» (старый остался с громкостью ${"%.2f".format(gOut)})")
                        swapTo(ni, next, mrl, xf)
                        swapped = true
                    }
                    if (tMain >= lenMs - 60 || (swapped && tXf >= inS * 1000 + 250)) break
                    delay(25)
                }
            }
            if (!swapped) swapTo(ni, next, mrl, xf)                    // гарантируем подмену до освобождения main
            Log.i("XF", "смена завершена")
            val tail = synchronized(fadeLock) { val t = xfEngine; xfEngine = null; t }
            tail?.let { it.fadeK = 0f; releaseEngine(it) }
        } catch (e: kotlinx.coroutines.CancellationException) {
            throw e
        } catch (e: Exception) {
            Log.w("XF", "смена не удалась: ${e.message} — переключаюсь как обычно")
            onTrackEnd(natural = false)
        } finally {
            // недошедшая до конца смена — второй движок убираем, основному возвращаем громкость
            val leftover = synchronized(fadeLock) { val t = xfEngine; xfEngine = null; t }
            if (leftover != null && leftover !== engine) {
                leftover.fadeK = 0f
                releaseEngine(leftover)
            }
            engine?.feedAnalyzer = true
            engine?.fadeK = 1f
            engine?.setVolume(effectiveVolume())
            fading.set(false)
        }
    }

    /** Середина смены: новый движок становится основным, трек/история/«мозг»/ОС переключаются. */
    private fun swapTo(i: Int, track: BaseTrack, mrl: String, xf: VlcEngine) {
        loadJob?.cancel()
        playGen.incrementAndGet()
        val old = synchronized(fadeLock) {
            val prev = engine
            prev?.feedAnalyzer = false
            Analyzer.flush()
            xf.feedAnalyzer = true
            engine = xf
            xfEngine = prev                                            // прежний движок сразу отдан в xfEngine, без окна engine === xfEngine
            prev
        }
        reportEnd()
        _index.value = i
        _current.value = track
        _length.value = track.durationMs
        val t = xf.time.value
        _time.value = t
        timeSnap = t to System.currentTimeMillis()
        _nowPlaying.value = null
        _status.value = Status.PLAYING
        startedAt = System.currentTimeMillis()
        failures.set(0)
        Library.history.addFirst(track.snap())
        reportStart(track)
        if (!isLive(track)) TrackAnalysis.request(track.mediaId, mrl)
        scope.launch { maybeExtendRadio() }
        @Suppress("UNUSED_EXPRESSION") old
    }

    /** Сорвать кроссфейд: второй движок убирается, основному возвращается полная громкость. */
    fun cancelFade() {
        fadeJob?.cancel()
        fadeJob = null
        val xf = synchronized(fadeLock) { val t = xfEngine; xfEngine = null; t }
        if (xf != null && xf !== engine) {
            xf.fadeK = 0f
            releaseEngine(xf)
        }
        engine?.feedAnalyzer = true
        engine?.fadeK = 1f
        engine?.setVolume(effectiveVolume())
        fading.set(false)
    }

    fun playIndex(i: Int, startMs: Long = 0) {
        cancelFade()
        val track = _queue.value.getOrNull(i) ?: return
        if (!available && engine == null) {            // VLC не установлен: не зависаем в OPENING, а объясняем что делать
            _status.value = Status.IDLE
            Toasts.error("VLC не найден — установите VLC 3 (64-бит)")
            return
        }
        playGen.incrementAndGet()
        _index.value = i
        _current.value = track
        _length.value = track.durationMs
        _time.value = startMs
        timeSnap = startMs to 0L
        _nowPlaying.value = null
        _status.value = Status.OPENING
        loadJob?.cancel()
        loadJob = scope.launch {
            val ok = runCatching {
                val eng = ensureEngine() ?: error("VLC недоступен")
                val mrl = resolve(track)
                eng.play(mrl, startMs)
                if (!isLive(track)) TrackAnalysis.request(track.mediaId, mrl)        // карта трека для анимаций
                startedAt = System.currentTimeMillis()
                failures.set(0)
                Library.history.addFirst(track.snap())
                reportStart(track)
                maybeExtendRadio()
            }
            ok.onFailure {
                if (it is kotlinx.coroutines.CancellationException) return@launch
                Log.e("Player", "resolve ${track.tag}", it)
                onEngineError()
            }
        }
    }


    private fun pickSources(track: BaseTrack): List<Source> {
        val max = quality.value.maxKbps
        val sorted = track.sources.sortedWith(compareByDescending<Source> { it.qualityTier.ordinal }.thenByDescending { it.bitrate.value ?: 0 })
        val fit = sorted.filter { (it.bitrate.value ?: if (max >= 1000) 0 else Int.MAX_VALUE) <= max }
        return (fit + sorted).distinct()
    }

    suspend fun resolve(track: BaseTrack, forDownload: Boolean = false): String = resolveWithExt(track, forDownload).first

    /** Адрес потока и расширение файла по тому источнику, который реально отдал сервис (FLAC, AAC в MP4, MP3…). */
    suspend fun resolveWithExt(track: BaseTrack, forDownload: Boolean = false): Pair<String, String?> {
        // скачанное играем с диска: работает без сети и не тревожит сервис
        if (!forDownload) melos.download.DownloadIndex.get(track.mediaId)?.let {
            val f = java.io.File(it.path)
            return f.toPath().toUri().toString() to f.extension.takeIf { e -> e.isNotBlank() }
        }
        val service = Services.forTrack(track) ?: error("Сервис трека не загружен")
        val murglar = service.murglar
        var last: Throwable? = null
        // загрузка — всегда в лучшем качестве (без предела из настроек); HLS скачать нельзя — он в конце
        val sources = if (forDownload) track.sources.sortedWith(compareBy<Source> { if (it.container == Container.HLS) 1 else 0 }
            .thenByDescending { it.qualityTier.ordinal }.thenByDescending { it.bitrate.value ?: 0 }) else pickSources(track)
        for (source in sources) {
            try {
                val resolved = murglar.resolveSourceForUrl(track, source)
                val url = resolved.url ?: continue
                if (url.startsWith("data:")) return writeTemp(track, resolved.data.data, resolved.extension.value) to resolved.extension.value
                if (murglar.decryptor.isEncrypted(track, source)) return decryptToFile(track, resolved) to resolved.extension.value
                return url to resolved.extension.value.takeIf { it != "unknown" }
            } catch (e: Exception) {
                if (e is kotlinx.coroutines.CancellationException) throw e
                last = e
            }
        }
        throw last ?: IllegalStateException("У трека нет доступных источников")
    }

    private suspend fun decryptToFile(track: BaseTrack, source: Source): String {
        val murglar = Services.forTrack(track)!!.murglar
        val bytes = HttpNetwork.execute(NetworkRequest.Builder(source.url!!).build(), ResponseConverters.asByteArray()).result
        val chunk = murglar.decryptor.decryptionChunkSize.takeIf { it > 0 } ?: bytes.size
        val out = java.io.ByteArrayOutputStream(bytes.size)
        var off = 0
        while (off < bytes.size) {
            val len = minOf(chunk, bytes.size - off)
            out.write(murglar.decryptor.decrypt(bytes, off, len, source.url!!))
            off += len
        }
        return writeTemp(track, out.toByteArray(), source.extension.value)
    }

    private fun writeTemp(track: BaseTrack, data: ByteArray, ext: String): String {
        val dir = File(Paths.cache, "stream").apply { mkdirs() }
        dir.listFiles()?.sortedBy { it.lastModified() }?.dropLast(6)?.forEach { it.delete() }   // держим пару последних
        val f = File(dir, "${melos.core.PageCache.sha(track.mediaId)}.$ext")
        f.writeBytes(data)
        return f.toPath().toUri().toString()          // file:///… — VLC не открывает file:/… от File.toURI()
    }


    @Suppress("UNCHECKED_CAST")
    private fun supports(track: BaseTrack, event: kotlin.reflect.KClass<*>): Boolean {
        val r = Services.forTrack(track)?.murglar?.nodeResolver ?: return false
        return runCatching { r.supportedEventsMapping[track.nodeType]?.contains(event as kotlin.reflect.KClass<out com.badmanners.murglar.lib.core.model.event.Event>) == true }.getOrDefault(false)
    }

    private fun reportStart(track: BaseTrack) {
        if (!supports(track, PlayerEvent.TrackStart::class)) return
        scope.launch { runCatching { Services.forTrack(track)!!.murglar.nodeResolver.handleEvent(PlayerEvent.TrackStart, track) } }
    }

    private fun reportEnd() {
        val track = _current.value ?: return
        if (startedAt == 0L || !supports(track, PlayerEvent.TrackEnd::class)) return
        val ms = _time.value.toInt()
        scope.launch { runCatching { Services.forTrack(track)!!.murglar.nodeResolver.handleEvent(PlayerEvent.TrackEnd(ms), track) } }
    }


    fun isLiked(track: BaseTrack) = melos.library.ServiceLikes.isLiked(track.mediaId) || Library.isFavorite(track.mediaId)

    /** Момент последнего неудачного лайка: сердца в UI коротко вздрагивают. */
    @Volatile var likeFailedAt = 0L

    fun toggleLike(track: BaseTrack) {
        val liked = isLiked(track)
        val r = Services.forTrack(track)?.murglar?.nodeResolver
        val canLike = r != null && runCatching { r.supportsLikes && NodeType.TRACK in r.likesMapping && track.nodeParameters.isLikeable }.getOrDefault(false)
        if (!canLike) {
            if (liked) Library.favorites.remove(track.mediaId) else Library.favorites.addFirst(track.snap())
            return
        }
        melos.library.ServiceLikes.mark(track, !liked)
        if (liked) Library.favorites.remove(track.mediaId)
        scope.launch {
            runCatching { r!!.likeNode(track, !liked) }.onFailure {
                melos.library.ServiceLikes.mark(track, liked)                  // откатываем отметку
                likeFailedAt = System.currentTimeMillis()
                Toasts.error("Лайк в сервисе не прошёл: ${it.message}")
            }
        }
    }


    fun toggleDislike(track: BaseTrack) {
        val on = !Library.isDisliked(track)
        if (on) {
            Library.dislikes.addFirst(track.snap())
            if (isLiked(track)) toggleLike(track)                                 // не нравится — значит и не «нравится»
            Toasts.shortNotify("Больше не включу «${track.title}» сам — включить можно вручную")
        } else {
            Library.dislikes.items.value.filter { it.mediaId == track.mediaId || (it.title == track.fullTitle && it.artists == track.artists) }
                .forEach { Library.dislikes.remove(it.mediaId) }
            Library.dislikes.remove(track.mediaId)
        }
        scope.launch {
            val murglar = Services.forTrack(track)?.murglar
            runCatching {
                when {
                    murglar is melos.builtin.yandex.YandexMurglar -> murglar.dislike(track as FTrack, on)
                    on && supports(track, PlayerEvent.DislikeTrack::class) -> murglar!!.nodeResolver.handleEvent(PlayerEvent.DislikeTrack, track)
                }
            }.onFailure { Log.w("Player", "dislike: ${it.message}") }
        }
        if (on && _current.value?.mediaId == track.mediaId) next()                // играет сейчас — дальше
    }


    fun sleepIn(minutes: Int?) {
        sleepJob?.cancel()
        if (sleepFading) { sleepFading = false; applyVolume() }
        if (minutes == null) { _sleepAt.value = null; return }
        val at = System.currentTimeMillis() + minutes * 60_000L
        _sleepAt.value = at
        sleepJob = scope.launch {
            delay((at - System.currentTimeMillis()).coerceAtLeast(0L))
            // мягко уводим громкость за 8 секунд и ставим паузу
            sleepFading = true
            try {
                val v = effectiveVolume()
                for (k in 1..16) {
                    val cur = (v * (1 - k / 16f)).toInt()
                    engine?.setVolume(cur); xfEngine?.setVolume(cur)
                    delay(500)
                }
                engine?.pause(); xfEngine?.pause()
                delay(120)                                               // ждём применения паузы до возврата громкости
                _sleepAt.value = null
                Toasts.shortNotify("Спокойной ночи — таймер сна остановил музыку")
            } finally {
                sleepFading = false
                applyVolume()
            }
        }
    }


    fun isLive(t: BaseTrack?) = (t as? FTrack)?.live == true || (t != null && t.durationMs == 0L && _length.value <= 0)

    fun shutdown() {
        sleepJob?.cancel()
        loadJob?.cancel()
        cancelFade()
        releaseEngine(engine)
        engine = null
    }
}
