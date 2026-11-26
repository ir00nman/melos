package melos.ui

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.text.BasicText
import androidx.compose.foundation.text.selection.DisableSelection
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.PointerEventType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.badmanners.murglar.lib.core.model.tag.Lyrics
import com.badmanners.murglar.lib.core.model.track.BaseTrack
import melos.lyrics.LyricsService
import melos.player.LyricLine
import melos.player.Player
import melos.player.Status
import melos.player.TrackAnalysis
import kotlin.math.abs
import kotlin.math.ceil
import kotlin.math.cos
import kotlin.math.exp
import kotlin.math.floor
import kotlin.math.hypot
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt
import kotlin.math.sin

// Общий стейт текста текущего трека: один запрос на весь интерфейс (SidePanel + режим погружения).
object CurrentLyrics {
    var trackId by mutableStateOf<String?>(null)
    var lyrics by mutableStateOf<Lyrics?>(null)
    var loading by mutableStateOf(false)
}

@Composable
fun LyricsLoader(track: BaseTrack?) {
    LaunchedEffect(track?.mediaId) {
        val t = track
        if (t == null) {
            CurrentLyrics.trackId = null
            CurrentLyrics.lyrics = null
            CurrentLyrics.loading = false
            return@LaunchedEffect
        }
        CurrentLyrics.trackId = t.mediaId
        CurrentLyrics.lyrics = null
        CurrentLyrics.loading = true
        val found = LyricsService.find(t)
        if (CurrentLyrics.trackId != t.mediaId) return@LaunchedEffect
        CurrentLyrics.lyrics = found
        CurrentLyrics.loading = false
        // синхронный текст уточняет дропы трека (детектор использует его как приор)
        found?.synced?.let { s ->
            TrackAnalysis.applyLyrics(t.mediaId, s.lines.map { LyricLine(it.startMillis, it.text ?: "") })
        }
    }
}

/**
 * Экспериментальный режим «ломать 4-ю стену» (только на Главной):
 * пока трек играет и мышь в покое, интерфейс растворяется в фон, Brain выходит за рамки карточки
 * (при наличии текста держится строго в левой половине, освобождая правую под 5-строчные титры),
 * а на каждом дропе и секции плавно сменяется один чистый визуальный образ без лучей и мусора.
 */
object Immersion {
    /** 0 = обычный интерфейс, 1 = интерфейс полностью растворён в фоне. */
    var depth by mutableFloatStateOf(0f)
        private set

    /** 0..1 — плавная огибающая реального дропа внутри погружения (для приближения текста и раскрытия сцены). */
    var dropLevel by mutableFloatStateOf(0f)
        private set

    /** Границы центральной карточки Stage и текущий центр Brain/обложки в координатах окна. */
    var stageRect by mutableStateOf<Rect?>(null)
    @Volatile var brainCenter: Offset = Offset.Unspecified

    /** Есть ли у текущего трека синхронный текст. */
    val hasSyncedLyrics: Boolean
        get() = CurrentLyrics.lyrics?.synced?.lines?.any { !it.text.isNullOrBlank() } == true

    /**
     * 0..1 — насколько мозг уехал влево под титры. Плавная величина: пока текст нового трека ищется, раскладка держится как была,
     * а меняется только по итогу поиска и неспешно — иначе фигура «телепортировалась» бы в центр и обратно на каждой смене песни.
     */
    var layoutLeft by mutableFloatStateOf(0f)
        private set
    private var layoutTarget = 0f
    private var lastPlayingAt = 0L

    /** Вход по клику на обложку в плеере: работает даже если автопереход выключен. */
    var manual by mutableStateOf(false)
        private set

    /** Полноэкран закреплён на постоянку: движение мыши его не закрывает, выход только по клику или Esc. */
    var locked by mutableStateOf(false)
        private set

    /** Активен ли полноэкранный режим сейчас (включён автопереход, открыт вручную, закреплён или ещё плавно закрывается). */
    val enabledNow: Boolean
        get() = (Look.immersion || manual || locked || depth > 0.002f) && Look.motion

    @Volatile var lastWakeAt = System.currentTimeMillis()
        private set
    @Volatile private var enterGuardUntil = 0L
    private var lastMouse = Offset.Unspecified
    private var lastFrameNs = 0L

    /** Немедленный вход в полноэкранный режим (force = true для клика на обложку, force = false для клика на «Melos»). */
    fun enterNow(force: Boolean = false) {
        if (!Look.motion) return
        if (force) manual = true
        if (Look.fullscreenClickExit) locked = true
        val now = System.currentTimeMillis()
        // короткий защитный интервал 250 мс, чтобы отпускание кнопки мыши после клика не разбудило интерфейс сразу
        enterGuardUntil = now + 250L
        lastWakeAt = 0L
    }

    fun wake(force: Boolean = false): Boolean {
        val now = System.currentTimeMillis()
        if (!force && now < enterGuardUntil) return false
        manual = false
        locked = false
        lastWakeAt = now
        return true
    }

    fun onPointerMove(pos: Offset) {
        if (lastMouse != Offset.Unspecified) {
            val dx = pos.x - lastMouse.x
            val dy = pos.y - lastMouse.y
            if (dx * dx + dy * dy < 9f) return          // микро-дрожание датчика мыши не будит интерфейс
        }
        lastMouse = pos
        if (Look.fullscreenClickExit && locked) return
        wake()
    }

    /** Включён ли полноэкранный хост (Brain или обложка) на Главной, чтобы не плодить дубль в HomeScreen. */
    fun isHostActive(compact: Boolean, track: BaseTrack?): Boolean =
        enabledNow && !compact && Nav.current == Screen.Home && track != null

    fun tick(frameNs: Long, compact: Boolean) {
        val dt = if (lastFrameNs == 0L || frameNs <= lastFrameNs) 0.016f else ((frameNs - lastFrameNs) / 1_000_000_000f).coerceIn(0.001f, 0.1f)
        lastFrameNs = frameNs

        if (!CurrentLyrics.loading) layoutTarget = if (hasSyncedLyrics) 1f else 0f
        val dLayout = layoutTarget - layoutLeft
        if (abs(dLayout) > 0.001f) {
            val next = layoutLeft + dLayout * (1f - exp(-dt * 1.6f))
            layoutLeft = if (abs(layoutTarget - next) < 0.002f) layoutTarget else next
        }

        val track = Player.current.value
        val status = Player.status.value
        val playing = status == Status.PLAYING
        val nowMs = System.currentTimeMillis()
        if (playing) lastPlayingAt = nowMs
        // смена трека: на миг статус уходит в OPENING/BUFFERING — это не пауза, погружение держим, иначе интерфейс схлопывается и мозг «убегает» в центр
        val transitioning = status == Status.OPENING || status == Status.BUFFERING || nowMs - lastPlayingAt < 2500L
        val hold = locked && Look.fullscreenClickExit
        val eligible = enabledNow && !compact &&
            Nav.current == Screen.Home && Nav.sheet == null && !Nav.palette && !Nav.sideDrawer &&
            Net.grab == null && track != null && (playing || transitioning || manual || hold)

        if (!eligible) {
            if (nowMs >= enterGuardUntil) {
                locked = false
                manual = false
            }
            depth += (0f - depth) * (1f - exp(-dt * 9.5f))
            if (depth < 0.002f) depth = 0f
            dropLevel += (0f - dropLevel) * (1f - exp(-dt * 8f))
            if (dropLevel < 0.002f) dropLevel = 0f
            return
        }

        val now = System.currentTimeMillis()
        val rawDrop = max(Pulse.drop, Pulse.stDrop).coerceIn(0f, 1f)

        // Глубина — «включено/выключено»: через ~2,5 с покоя (или сразу при входе вручную) интерфейс уходит целиком;
        // если включён «Выход по клику», полноэкран закрепляется на постоянку и ждёт клика/Esc.
        val idle = hold || (Look.immersion && now - lastWakeAt >= 2500L) || manual
        if (idle && Look.fullscreenClickExit && !locked) locked = true
        val targetDepth = if (idle) 1f else 0f
        val rate = if (idle) 1.6f else 10.0f                  // уход — плавно (~1,5 с); возврат — быстрый мягкий (~220 мс)
        depth += (targetDepth - depth) * (1f - exp(-dt * rate))
        if (depth < 0.002f && targetDepth == 0f) depth = 0f
        if (depth > 0.998f && targetDepth == 1f) depth = 1f

        val targetDrop = ((rawDrop - 0.18f) / 0.72f).coerceIn(0f, 1f) * depth
        val dropRate = if (targetDrop > dropLevel) 6.0f else 1.4f
        dropLevel += (targetDrop - dropLevel) * (1f - exp(-dt * dropRate))
        if (dropLevel < 0.002f && targetDrop == 0f) dropLevel = 0f
    }
}

@Composable
fun ImmersionDriver(compact: Boolean) {
    LaunchedEffect(compact) {
        while (true) {
            if (!AppWindowState.visible) {
                kotlinx.coroutines.delay(250)
                continue
            }
            if (!Immersion.enabledNow && Immersion.depth == 0f && Immersion.dropLevel == 0f) {
                kotlinx.coroutines.delay(200)
                continue
            }
            Immersion.tick(System.nanoTime(), compact)
            val settled = (Immersion.depth == 0f || Immersion.depth == 1f) && Immersion.dropLevel == 0f
            kotlinx.coroutines.delay(if (settled) 66L else 25L)
        }
    }
}

/** Ловит движение мыши / клик / колёсико: в режиме «Выход по клику» полноэкран держится до клика, и клик выхода не нажимает скрытые кнопки. */
fun Modifier.immersionWakeCatcher() = pointerInput(Unit) {
    awaitPointerEventScope {
        while (true) {
            val e = awaitPointerEvent(PointerEventPass.Initial)
            val holdByClick = Look.fullscreenClickExit && Immersion.locked
            when (e.type) {
                PointerEventType.Move -> if (!holdByClick) e.changes.firstOrNull()?.let { Immersion.onPointerMove(it.position) }
                PointerEventType.Scroll -> if (!holdByClick) Immersion.wake()
                PointerEventType.Press -> {
                    if (holdByClick) {
                        if (Immersion.wake()) e.changes.forEach { it.consume() }
                    } else {
                        Immersion.wake()
                    }
                }
                else -> {}
            }
        }
    }
}

// ---------- 3 чистых сменных образа сцены (без лучей из центра и без одновременного мигания) ----------

private class CleanRing(var born: Long = 0L, var dur: Float = 1.6f, var colorIdx: Int = 0, var strength: Float = 1f, var active: Boolean = false)

private class ImmersionSceneState {
    val rings = Array(4) { CleanRing() }
    val weights = FloatArray(3) { if (it == 0) 1f else 0f } // 0=Аврора (по очереди), 1=Эхо (кольца), 2=Орбита (дуги)
    var activeMode = 0
    var auroraTurn = 0                                       // какая из 2 волн авроры сейчас дышит (по очереди на биты)
    val auroraGlow = FloatArray(2)
    var lastTrackId: String? = null
    var lastDropSeq = -1L
    var lastSectionAt = 0L
    var lastDownAt = 0L
    var lastKickAt = 0L
    var lastNs = 0L
    var orbitAngle = 0f

    fun advanceMode(step: Int = 1) {
        activeMode = (activeMode + step).mod(3)
    }

    fun spawnRing(now: Long, strength: Float, colorIdx: Int, dur: Float = 1.75f) {
        val slot = rings.firstOrNull { !it.active } ?: rings.minByOrNull { it.born } ?: return
        slot.born = now; slot.dur = dur; slot.colorIdx = colorIdx; slot.strength = strength; slot.active = true
    }
}

@Composable
fun ImmersionFxLayer(modifier: Modifier = Modifier) {
    if (!Immersion.enabledNow) return
    val p = pal
    val st = remember { ImmersionSceneState() }

    Canvas(modifier.fillMaxSize()) {
        Pulse.frame.let { }
        val d = Immersion.depth
        if (d <= 0.005f) return@Canvas

        val w = size.width; val h = size.height
        if (w <= 1f || h <= 1f) return@Canvas
        val now = System.currentTimeMillis()
        val ns = System.nanoTime()
        val dt = if (st.lastNs == 0L) 0.016f else ((ns - st.lastNs) / 1_000_000_000f).coerceIn(0.001f, 0.1f)
        st.lastNs = ns

        val tid = Player.current.value?.mediaId
        if (tid != st.lastTrackId) {
            st.lastTrackId = tid
            st.activeMode = ((tid?.hashCode() ?: 0) and 0x7fffffff) % 3
            st.lastDropSeq = Pulse.dropSeq
            st.lastSectionAt = Pulse.sectionAt
            for (r in st.rings) r.active = false
        }

        val drop = Immersion.dropLevel
        val tension = max(Pulse.tension, Pulse.stTension).coerceIn(0f, 1f)
        val inhale = Pulse.stInhale.coerceIn(0f, 1f)
        val calm = Pulse.stCalm.coerceIn(0f, 1f)
        val bass = Pulse.bass.coerceIn(0f, 1f)
        val treble = Pulse.treble.coerceIn(0f, 1f)
        val energy = Pulse.energy.coerceIn(0f, 1f)
        val timeSec = (now % 10_000_000L) / 1000f
        val blend = if (p.dark) BlendMode.Plus else BlendMode.SrcOver
        val themeK = if (p.dark) 1f else 0.58f

        fun col(idx: Int): Color = when (idx % 3) {
            0 -> p.acc
            1 -> p.c2
            else -> p.c3
        }

        // Привязываем центр эффектов к живому центру Brain (слева при титрах, по центру на инструментале)
        val bc = Immersion.brainCenter
        val cx = if (bc != Offset.Unspecified) bc.x else w * (0.50f - 0.25f * Immersion.layoutLeft)
        val cy = if (bc != Offset.Unspecified) bc.y else h * 0.48f
        val maxR = hypot(max(cx, w - cx), max(cy, h - cy))

        // Чередование подсветки в Авроре строго по очереди (на сильные удары)
        if (Pulse.kickAt != st.lastKickAt && now - Pulse.kickAt < 220L) {
            st.lastKickAt = Pulse.kickAt
            st.auroraTurn = 1 - st.auroraTurn
        }
        val aAtt = 1f - exp(-dt * 4.2f)
        val aRel = 1f - exp(-dt * 2.0f)
        for (i in 0..1) {
            val tGlow = if (i == st.auroraTurn) 1f else 0f
            st.auroraGlow[i] += (tGlow - st.auroraGlow[i]) * (if (tGlow > st.auroraGlow[i]) aAtt else aRel)
        }

        // Смена визуального образа на каждый новый дроп или крупную секцию
        if (Pulse.dropSeq != st.lastDropSeq) {
            if (st.lastDropSeq >= 0L) {
                st.advanceMode(1)
                st.spawnRing(now, 0.95f, (Pulse.dropSeq % 3L).toInt(), dur = 1.9f)
            }
            st.lastDropSeq = Pulse.dropSeq
        }
        if (Pulse.sectionAt != st.lastSectionAt && now - Pulse.sectionAt < 500L) {
            st.lastSectionAt = Pulse.sectionAt
            if (drop < 0.2f) st.advanceMode(1)
        }
        if (Pulse.downAt != st.lastDownAt && now - Pulse.downAt < 250L) {
            st.lastDownAt = Pulse.downAt
            if (st.activeMode == 1 && (drop > 0.25f || energy > 0.68f)) {
                st.spawnRing(now, 0.55f + 0.40f * drop, ((now / 1500L) % 3L).toInt(), dur = 1.7f)
            }
        }

        // Плавный кроссфейд между 3 визуальными образами (~1.4 с)
        val fadeK = 1f - exp(-dt * 1.4f)
        for (i in 0..2) {
            val target = if (i == st.activeMode) 1f else 0f
            st.weights[i] += (target - st.weights[i]) * fadeK
        }

        // Режим 0: «Аврора» — два мягких радиальных поля, которые подсвечиваются ПО ОЧЕРЕДИ, а не вместе
        val wAurora = st.weights[0] * d * themeK
        if (wAurora > 0.01f) {
            val mod = (1f - 0.5f * inhale) * (1f - 0.45f * calm)
            val baseA = (0.08f + 0.07f * drop) * wAurora * mod
            val pulseA = (0.08f * bass + 0.09f * drop) * wAurora * mod
            val r1 = min(w, h) * (0.56f + 0.16f * drop)
            val o1 = Offset(cx + sin(timeSec * 0.20f) * w * 0.04f, cy + cos(timeSec * 0.17f) * h * 0.04f)
            val a1 = (baseA + pulseA * st.auroraGlow[0]).coerceIn(0f, 0.30f)
            drawCircle(
                Brush.radialGradient(listOf(p.acc.copy(alpha = a1), p.acc.copy(alpha = a1 * 0.30f), Color.Transparent), o1, r1),
                r1, o1, blendMode = blend,
            )
            val r2 = min(w, h) * (0.52f + 0.14f * drop)
            val o2 = Offset(w * 0.78f + cos(timeSec * 0.14f) * w * 0.05f, h * 0.52f + sin(timeSec * 0.18f) * h * 0.08f)
            val a2 = (baseA * 0.75f + pulseA * 0.85f * st.auroraGlow[1]).coerceIn(0f, 0.26f)
            drawCircle(
                Brush.radialGradient(listOf(p.c2.copy(alpha = a2), Color.Transparent), o2, r2),
                r2, o2, blendMode = blend,
            )
        }

        // Режим 1: «Эхо» — одиночные ультратонкие кольца-волны от центра Brain к углам окна
        val wEcho = (st.weights[1] + 0.30f * drop) * d * themeK
        if (wEcho > 0.01f) {
            for (ring in st.rings) {
                if (!ring.active) continue
                val age = (now - ring.born) / 1000f
                if (age < 0f) continue
                val u = age / ring.dur
                if (u >= 1f) { ring.active = false; continue }
                val easeOut = 1f - (1f - u) * (1f - u) * (1f - u)
                val rad = min(w, h) * 0.14f + maxR * 0.92f * easeOut
                val env = (if (u < 0.08f) u / 0.08f else 1f - (u - 0.08f) / 0.92f).coerceIn(0f, 1f)
                val a = env * env * 0.22f * ring.strength * min(1f, wEcho)
                drawCircle(col(ring.colorIdx).copy(alpha = a), rad, Offset(cx, cy), style = Stroke(1.3.dp.toPx()), blendMode = blend)
            }
        }

        // Режим 2: «Орбита» — две чистые тонкие спектральные дуги вокруг ядра (бас и верха)
        val wOrbit = st.weights[2] * d * themeK
        if (wOrbit > 0.01f) {
            st.orbitAngle += dt * (0.16f + 0.36f * drop + 0.16f * tension) * (1f - 0.75f * inhale) * (1f - 0.45f * calm)
            val arcAlpha = (0.10f + 0.15f * drop) * wOrbit * (1f - 0.5f * calm)
            val radii = floatArrayOf(min(w, h) * 0.32f, min(w, h) * 0.41f)
            val levels = floatArrayOf(bass, treble)
            val dirs = floatArrayOf(1f, -0.68f)
            val stroke = Stroke(width = (1.2f + 0.5f * drop).dp.toPx(), cap = StrokeCap.Round)
            for (i in 0..1) {
                val r = radii[i] * (1f + 0.04f * levels[i] + 0.04f * drop - 0.04f * inhale)
                val sweepDeg = 55f + 72f * levels[i] + 32f * drop
                val startDeg = ((st.orbitAngle * dirs[i] * 57.2958f) + i * 150f) % 360f
                val c = col(i).copy(alpha = arcAlpha.coerceIn(0f, 0.28f))
                drawArc(c, startDeg, sweepDeg, false, Offset(cx - r, cy - r), Size(r * 2f, r * 2f), style = stroke, blendMode = blend)
            }
        }
    }
}

// ---------- Титры строго справа от Brain: непрерывный плавный сдвиг 5 строк вверх, без скачков и артефактов ----------

private fun smooth01(t: Float): Float {
    val v = t.coerceIn(0f, 1f)
    return v * v * (3f - 2f * v)
}

/**
 * Полноэкранный хост обложки в иммерсивном режиме, когда «Мозг» выключен:
 * обложка плавно переезжает из центра Stage в левую половину окна (если есть титры) и не залезает на текст справа.
 */
@Composable
fun ImmersionCoverHost(track: BaseTrack) {
    BoxWithConstraints(Modifier.fillMaxSize()) {
        val coverDp = minOf(272.dp, (maxWidth * 0.32f).coerceAtLeast(172.dp))
        Box(
            Modifier
                .align(Alignment.TopStart)
                .graphicsLayer {
                    val w = constraints.maxWidth.toFloat()
                    val h = constraints.maxHeight.toFloat()
                    val d = Immersion.depth
                    val immEase = d * d * (3f - 2f * d)
                    val st = Immersion.stageRect
                    val stCx = if (st != null && st.width > 10f) st.left + st.width * 0.5f else w * 0.5f
                    val stCy = if (st != null && st.height > 10f) st.top + st.height * 0.5f else h * 0.5f
                    val fullCx = w * (0.50f - 0.24f * Immersion.layoutLeft)
                    val fullCy = h * 0.48f
                    val cx = stCx + (fullCx - stCx) * immEase
                    val cy = stCy + (fullCy - stCy) * immEase
                    Immersion.brainCenter = Offset(cx, cy)
                    translationX = cx - size.width / 2f
                    translationY = cy - size.height / 2f
                    val sc = 1f + 0.06f * Immersion.dropLevel
                    scaleX = sc
                    scaleY = sc
                },
        ) {
            DotCover(track.bigCoverUrl ?: track.smallCoverUrl, coverDp)
        }
    }
}

@Composable
fun ImmersionLyricsLayer(modifier: Modifier = Modifier) {
    if (!Immersion.enabledNow) return
    val lines = CurrentLyrics.lyrics?.synced?.lines ?: return
    if (lines.isEmpty()) return

    val p = pal
    val timeState = Player.time.collectAsState()

    val clean = remember(lines) {
        lines.mapNotNull { line ->
            val txt = line.text?.trim().orEmpty()
            if (txt.isEmpty()) null else line.startMillis to txt
        }
    }
    if (clean.isEmpty()) return

    // титры нового трека проступают плавно, а не выскакивают, когда текст нашёлся
    val appear = remember(clean) { Animatable(0f) }
    LaunchedEffect(clean) { appear.animateTo(1f, tween(600, easing = EaseLux)) }
    val curIdx by remember(clean) {
        derivedStateOf {
            val t = timeState.value + 220L
            clean.indexOfLast { it.first <= t }
        }
    }
    val showIntroPreview by remember(clean) {
        derivedStateOf {
            curIdx < 0 && clean.first().first - timeState.value in 0L..5000L
        }
    }
    if (curIdx < 0 && !showIntroPreview) return

    // Непрерывная позиция активной строки: при смене строки весь столбик плавно сдвигается вверх по EaseLux
    val targetPos = if (curIdx >= 0) curIdx.toFloat() else -1f
    val scrollPos = remember(clean) { Animatable(targetPos) }
    LaunchedEffect(clean, targetPos) {
        if (abs(targetPos - scrollPos.value) > 4f) {
            scrollPos.snapTo(targetPos)
        } else {
            scrollPos.animateTo(targetPos, tween(540, easing = EaseLux))
        }
    }

    val s = scrollPos.value
    val anchor = s.roundToInt().coerceIn(0, clean.lastIndex)
    val lo = (anchor - 3).coerceAtLeast(0)
    val hi = (anchor + 3).coerceAtMost(clean.lastIndex)
    val visibleRange = lo..hi

    // Правые 42% окна — математически гарантирован зазор между правым краем Brain и левым краем титров
    DisableSelection {
        Box(
            modifier
                .fillMaxWidth(0.42f)
                .widthIn(max = 560.dp)
                .height(380.dp)
                .graphicsLayer {
                    val d = Immersion.depth
                    val vis = ((d - 0.22f) / 0.48f).coerceIn(0f, 1f)
                    val eased = vis * vis * (3f - 2f * vis)
                    alpha = eased * appear.value
                    translationX = (1f - eased) * 24.dp.toPx()
                }
                .padding(start = 10.dp, end = 48.dp)
                .clipToBounds(),
            contentAlignment = Alignment.CenterStart,
        ) {
            // Храним визуальный масштаб каждой строки для ровных оптических интервалов при плавном сдвиге
            val scales = FloatArray(visibleRange.count())
            Layout(
                content = {
                    for (idx in visibleRange) {
                        val slot = idx - lo
                        val dist = idx - s
                        val ad = abs(dist)
                        val focus = smooth01(1f - ad)
                        val drop = Immersion.dropLevel
                        // Масштаб плавно перетекает 0.66x (дальние) → 0.72x (соседние) → 1.0x..1.11x (текущая в дропе)
                        val baseScale = 0.66f + 0.06f * smooth01(2f - ad) + 0.28f * focus
                        val visualScale = baseScale * (1f + (0.11f * drop + 0.012f * Pulse.bass * Immersion.depth) * focus)
                        scales[slot] = visualScale

                        // Мягкая непрерывная кривая прозрачности на 5 видимых строк (плавно уходит в 0 к краям)
                        val rawAlpha = when {
                            ad <= 1f -> 1f - (1f - (if (dist < 0f) 0.40f else 0.46f)) * smooth01(ad)
                            ad <= 2f -> {
                                val from = if (dist < 0f) 0.40f else 0.46f
                                val to = if (dist < 0f) 0.14f else 0.17f
                                from + (to - from) * smooth01(ad - 1f)
                            }
                            else -> (if (dist < 0f) 0.14f else 0.17f) * (1f - smooth01((ad - 2f) / 0.85f))
                        }
                        val lineAlpha = (rawAlpha * (1f - (1f - focus) * 0.28f * drop)).coerceIn(0f, 1f)
                        val textCol = p.txt

                        key(idx) {
                            BasicText(
                                text = clean[idx].second,
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .graphicsLayer {
                                        transformOrigin = TransformOrigin(0f, 0.5f)
                                        scaleX = visualScale
                                        scaleY = visualScale
                                        alpha = lineAlpha
                                    },
                                style = T.h1.copy(
                                    fontSize = 27.sp,
                                    lineHeight = 33.sp,
                                    fontWeight = FontWeight.Bold,
                                    letterSpacing = (-0.4).sp,
                                    textAlign = TextAlign.Start,
                                    color = textCol,
                                ),
                                maxLines = 2,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                    }
                },
                modifier = Modifier.fillMaxSize(),
            ) { measurables, constraints ->
                // Оставляем запас по ширине под увеличение текущей строки в дропе (scale 1.12x от левого края)
                val childMaxW = (constraints.maxWidth / 1.13f).roundToInt().coerceAtLeast(1)
                val childConstraints = constraints.copy(minWidth = 0, maxWidth = childMaxW, minHeight = 0, maxHeight = constraints.maxHeight)
                val placeables = measurables.map { it.measure(childConstraints) }
                val gapPx = 18.dp.roundToPx().toFloat()

                val count = placeables.size
                val centers = FloatArray(count)
                if (count > 0) {
                    centers[0] = placeables[0].height * scales[0] / 2f
                    for (k in 1 until count) {
                        val prevHalf = placeables[k - 1].height * scales[k - 1] / 2f
                        val curHalf = placeables[k].height * scales[k] / 2f
                        centers[k] = centers[k - 1] + prevHalf + gapPx + curHalf
                    }
                }

                // Вычисляем точную Y-координату текущей дробной позиции s и привязываем её к вертикальному центру блока
                val focalY = if (count == 0) 0f else {
                    val rel = s - lo
                    when {
                        rel <= 0f -> centers[0] + rel * (placeables[0].height * scales[0] + gapPx)
                        rel >= count - 1 -> centers[count - 1] + (rel - (count - 1)) * (placeables[count - 1].height * scales[count - 1] + gapPx)
                        else -> {
                            val i0 = floor(rel).toInt()
                            val i1 = ceil(rel).toInt()
                            val f = rel - i0
                            centers[i0] * (1f - f) + centers[i1] * f
                        }
                    }
                }

                val h = constraints.maxHeight
                layout(constraints.maxWidth, h) {
                    val midY = h / 2f
                    for (k in 0 until count) {
                        val topY = (midY + (centers[k] - focalY) - placeables[k].height / 2f).roundToInt()
                        placeables[k].placeRelative(0, topY)
                    }
                }
            }
        }
    }
}
