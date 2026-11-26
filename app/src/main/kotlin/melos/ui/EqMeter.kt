package melos.ui

import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.mutableFloatStateOf
import melos.player.Player
import melos.player.Status
import kotlin.math.ln
import kotlin.math.log10
import kotlin.math.pow
import kotlin.math.roundToInt

// Живой уровень на полосах эквалайзера: спектр «мозга» (24 лог-полосы Analyzer), свёрнутый к
// центральным частотам VLC. Атака ~30 мс, спад ~250 мс, вершины держатся и падают с ускорением.
// Шкала — дБ с нижней границей −60. Спектр берётся уже после эквалайзера VLC (звук через Melos);
// при прямом выводе VLC — по карте трека, то есть до эквалайзера (тогда уровни не отражают кривую).
object EqMeter {
    const val MIN_DB = -60f
    const val MAX_DB = 12f

    private val levels = Array(10) { mutableFloatStateOf(0f) }
    private val peaks = Array(10) { mutableFloatStateOf(0f) }
    private val peakHoldUntil = LongArray(10)
    private val peakVel = FloatArray(10)
    private var lastNs = 0L

    /** Полоса Analyzer, где лежит центральная частота VLC: край полосы b — 43 Гц · 2^(9b/24). */
    private val bandIndex = IntArray(10) { i ->
        val f = melos.player.VlcEngine.bands.getOrNull(i) ?: (31.25f * Math.pow(2.0, i.toDouble()).toFloat())
        if (f <= 43f) 0
        else (24f * (ln(f / 43f) / ln(2f)) / 9f - 0.5f).roundToInt().coerceIn(0, melos.player.Analyzer.BANDS - 1)
    }

    /** 0..1 — доля шкалы (−60…+12 дБ) для полосы i. Читается внутри Canvas (фаза Draw — без рекомпозиции). */
    fun level(i: Int): Float = levels[i].floatValue

    /** 0..1 — вершина полосы с медленным спадом. */
    fun peak(i: Int): Float = peaks[i].floatValue

    /** Драйвер живёт только пока открыта панель EQ — закрыта панель, нет и нагрузки. */
    @Composable
    fun Driver() {
        LaunchedEffect(Unit) {
            while (true) {
                if (AppWindowState.visible) tick(System.nanoTime())
                kotlinx.coroutines.delay(33)
            }
        }
    }

    private fun tick(nanos: Long) {
        val dt = if (lastNs == 0L) 1f / 60 else ((nanos - lastNs) / 1e9f).coerceIn(0.001f, 0.1f)
        lastNs = nanos
        val frames60 = dt * 60f
        fun k(base: Float) = 1f - (1f - base).pow(frames60)
        // на паузе — замираем, не гасим
        if (Player.status.value != Status.PLAYING) return
        val now = System.currentTimeMillis()
        for (i in 0 until 10) {
            val band = Pulse.bands[bandIndex[i]].coerceIn(0f, 1f)
            // полоса — ln-сжатая амплитуда: разворачиваем в дБ, у loud-полос ~0 дБ
            val sum = (((Math.exp(3.2 * band) - 1) / 6).coerceAtLeast(1e-5)).toFloat()
            val frac = ((20f * log10(sum) - MIN_DB) / (MAX_DB - MIN_DB)).coerceIn(0f, 1f)
            val st = levels[i]
            st.value += (frac - st.value) * k(if (frac > st.value) 0.25f else 0.036f)   // ~30 мс вверх, ~250 мс вниз
            val pk = peaks[i]
            if (st.value >= pk.value) {
                pk.value = st.value; peakHoldUntil[i] = now + 450; peakVel[i] = 0f
            } else if (now > peakHoldUntil[i]) {
                peakVel[i] += 2.0f * dt
                pk.value = kotlin.math.max(st.value, pk.value - peakVel[i] * dt)
            }
        }
    }
}
