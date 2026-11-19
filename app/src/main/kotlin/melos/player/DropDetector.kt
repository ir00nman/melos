package melos.player

import kotlin.math.max
import kotlin.math.min
import kotlin.math.sqrt

/**
 * Офлайн-поиск дропов по карте спектра трека (SPEC_BANDS полос, кадр SPEC_MS). От баса не зависит:
 * дроп — это граница такта, где разом меняются плотность, ширина спектра и тембр, обычно после нарастания
 * и короткого «вдоха». Работает и там, где баса нет (вокальные, гитарные, акустические треки).
 *
 * Для каждого такта-кандидата считаем семь признаков (все 0..1) на контрасте «4 такта до / 4 после»:
 *   contrast — рост энергии в низу/середине/верху (веса ровные, бас — лишь треть);
 *   vocal    — вернулся/усилился вокальный диапазон (~300–3400 Гц);
 *   density  — выросла «изрезанность» спектра (спектральный flux ≈ плотность атак);
 *   fill     — спектр стал шире (больше активных полос);
 *   timbre   — косинусное расстояние средних спектров до/после (новизна по Футу, но на уровне тактов);
 *   build    — нарастание в тактах ДО: растут центроид, верха, flux, энергия;
 *   gap      — «вдох»: провал энергии в последней четверти такта перед ударом.
 * Сумма умножается на ворота по абсолютной громкости (после дропа громче типичного для трека) и на фазу фразы
 * (выбирается смещение 0..7 тактов, на котором лучше всего ложатся кандидаты; дропы любят 8/16-тактовые границы).
 */
object DropDetector {
    class Result(val drops: List<Long>, val dropEnds: List<Long>, val builds: List<Long>, val strength: List<Float>)

    private val EMPTY = Result(emptyList(), emptyList(), emptyList(), emptyList())

    /** Порог итогового счёта кандидата. Ниже — дропа нет. */
    const val THRESHOLD = 0.34
    /** true — принимать только дропы с подготовкой (нарастание или «вдох»); false — ещё и мощные вступления вроде припева. */
    const val REQUIRE_PREP = false
    /** Минимальное расстояние между дропами, мс. */
    private const val MIN_GAP_MS = 16_000L

    // границы групп полос (24 лог-полосы, ~40 Гц … верх): низ ≈ до 140 Гц, середина ≈ до 1.6 кГц; вокал ≈ 300–3400 Гц
    private const val LOW_END = 6
    private const val MID_END = 16
    private const val VOC_LO = 9
    private const val VOC_HI = 19

    private class Feat(spec: ByteArray) {
        val n = spec.size / SPEC_BANDS
        val all = DoubleArray(n + 1); val low = DoubleArray(n + 1); val mid = DoubleArray(n + 1); val high = DoubleArray(n + 1)
        val voc = DoubleArray(n + 1); val cent = DoubleArray(n + 1); val flux = DoubleArray(n + 1); val fill = DoubleArray(n + 1)
        val band = Array(SPEC_BANDS) { DoubleArray(n + 1) }

        init {
            val cur = DoubleArray(SPEC_BANDS); val prev = DoubleArray(SPEC_BANDS)
            for (f in 0 until n) {
                var sAll = 0.0; var sLow = 0.0; var sMid = 0.0; var sHigh = 0.0; var sVoc = 0.0
                var w = 0.0; var wb = 0.0; var fl = 0.0; var fi = 0
                for (b in 0 until SPEC_BANDS) {
                    val x = (spec[f * SPEC_BANDS + b].toInt() and 0xff) / 255.0
                    cur[b] = x
                    sAll += x
                    if (b < LOW_END) sLow += x else if (b < MID_END) sMid += x else sHigh += x
                    if (b in VOC_LO..VOC_HI) sVoc += x
                    w += x; wb += x * b
                    if (f > 0) { val d = x - prev[b]; if (d > 0) fl += d }
                    if (x > 0.25) fi++
                }
                all[f + 1] = all[f] + sAll / SPEC_BANDS
                low[f + 1] = low[f] + sLow / LOW_END
                mid[f + 1] = mid[f] + sMid / (MID_END - LOW_END)
                high[f + 1] = high[f] + sHigh / (SPEC_BANDS - MID_END)
                voc[f + 1] = voc[f] + sVoc / (VOC_HI - VOC_LO + 1)
                cent[f + 1] = cent[f] + (if (w > 1e-6) wb / w / (SPEC_BANDS - 1) else 0.0)
                flux[f + 1] = flux[f] + fl / SPEC_BANDS
                fill[f + 1] = fill[f] + fi.toDouble() / SPEC_BANDS
                for (b in 0 until SPEC_BANDS) band[b][f + 1] = band[b][f] + cur[b]
                cur.copyInto(prev)
            }
        }

        /** Среднее признака (префиксные суммы p) на отрезке [a, b) мс. */
        fun mean(p: DoubleArray, a: Long, b: Long): Double {
            val fa = (a / SPEC_MS).toInt().coerceIn(0, n); val fb = (b / SPEC_MS).toInt().coerceIn(0, n)
            return if (fb <= fa) 0.0 else (p[fb] - p[fa]) / (fb - fa)
        }
    }

    private fun clip01(x: Double) = if (x < 0.0) 0.0 else if (x > 1.0) 1.0 else x
    private fun pos(x: Double) = if (x > 0.0) x else 0.0

    /** bars — моменты сильных долей (начала тактов), мс; spec — карта спектра из TrackMap. */
    fun detect(bars: List<Long>, spec: ByteArray): Result {
        val nb = bars.size
        if (nb < 12 || spec.size < SPEC_BANDS * 16) return EMPTY
        val f = Feat(spec)

        val barAll = DoubleArray(nb - 1) { f.mean(f.all, bars[it], bars[it + 1]) }
        val p90 = barAll.sortedArray()[((nb - 1) * 0.9).toInt().coerceAtMost(nb - 2)].coerceAtLeast(1e-6)

        val raw = DoubleArray(nb); val prep = DoubleArray(nb)
        val va = DoubleArray(SPEC_BANDS); val vb = DoubleArray(SPEC_BANDS)
        for (i in 2 until nb - 3) {
            val k = min(4, nb - 1 - i); val k2 = min(4, i)
            val a0 = bars[i]; val a1 = bars[i + k]; val b0 = bars[i - k2]; val b1 = bars[i]
            val dLow = f.mean(f.low, a0, a1) - f.mean(f.low, b0, b1)
            val dMid = f.mean(f.mid, a0, a1) - f.mean(f.mid, b0, b1)
            val dHigh = f.mean(f.high, a0, a1) - f.mean(f.high, b0, b1)
            val contrast = clip01((0.3 * pos(dLow) + 0.35 * pos(dMid) + 0.35 * pos(dHigh)) / 0.12)
            val vocal = clip01(pos(f.mean(f.voc, a0, a1) - f.mean(f.voc, b0, b1)) / 0.12)
            val fB = f.mean(f.flux, b0, b1)
            val density = clip01(pos(f.mean(f.flux, a0, a1) - fB) / (fB + 0.01))
            val fill = clip01(pos(f.mean(f.fill, a0, a1) - f.mean(f.fill, b0, b1)) / 0.25)

            var dot = 0.0; var na = 0.0; var nbm = 0.0
            for (b in 0 until SPEC_BANDS) {
                va[b] = f.mean(f.band[b], a0, a1); vb[b] = f.mean(f.band[b], b0, b1)
                dot += va[b] * vb[b]; na += va[b] * va[b]; nbm += vb[b] * vb[b]
            }
            val timbre = if (na > 0.0 && nbm > 0.0) clip01((1.0 - dot / sqrt(na * nbm)) / 0.05) else 0.0

            val mid = (b0 + b1) / 2
            val rc = clip01(pos(f.mean(f.cent, mid, b1) - f.mean(f.cent, b0, mid)) / 0.04)
            val rh = clip01(pos(f.mean(f.high, mid, b1) - f.mean(f.high, b0, mid)) / 0.08)
            val f1 = f.mean(f.flux, b0, mid)
            val rf = clip01(pos(f.mean(f.flux, mid, b1) - f1) / (f1 + 0.01))
            val re = clip01(pos(f.mean(f.all, mid, b1) - f.mean(f.all, b0, mid)) / 0.08)
            val build = (rc + rh + rf + re) / 4

            val beat = (bars[i + 1] - bars[i]) / 4
            val ref = f.mean(f.all, mid, b1)
            val lastQ = f.mean(f.all, bars[i] - beat, bars[i])
            val gap = clip01((ref - lastQ) / (ref + 0.05) / 0.4)

            val gate = clip01((f.mean(f.all, a0, a1) / p90 - 0.7) / 0.2)
            raw[i] = gate * (0.28 * contrast + 0.12 * vocal + 0.12 * density + 0.10 * fill + 0.12 * timbre + 0.16 * build + 0.10 * gap)
            prep[i] = build + gap
        }

        // фаза фразы: смещение 0..7, на котором лучше всего лежат кандидаты
        var off = -1
        if (nb >= 24) {
            var best = -1.0
            for (o in 0 until 8) { var s = 0.0; var i = o; while (i < nb) { s += raw[i]; i += 8 }; if (s > best) { best = s; off = o } }
        }
        val sc = DoubleArray(nb) { i ->
            raw[i] * if (off < 0) 0.9 else { val r = ((i - off) % 8 + 8) % 8; if (r == 0) 1.0 else if (r == 4) 0.88 else 0.72 }
        }

        val peaks = (2 until nb - 3).filter { i ->
            sc[i] >= THRESHOLD && (!REQUIRE_PREP || prep[i] >= 0.25) && (max(0, i - 3)..min(nb - 1, i + 3)).all { sc[it] <= sc[i] }
        }.sortedByDescending { sc[it] }
        val accepted = ArrayList<Int>()
        for (i in peaks) if (accepted.none { kotlin.math.abs(bars[i] - bars[it]) < MIN_GAP_MS }) accepted += i
        accepted.sort()

        val drops = ArrayList<Long>(); val ends = ArrayList<Long>(); val builds = ArrayList<Long>(); val strength = ArrayList<Float>()
        for (candidate in accepted) {
            // Фаза фразы отбирает событие, но не должна сдвигать удар на соседний такт:
            // из соседних тактов берём тот, где скачок энергии резче всего (момент удара — ниже).
            var i = candidate; var bestF = -1; var bestRise = 0.05
            for (c in max(2, candidate - 3)..min(nb - 4, candidate + 3)) {
                val beat = (bars[c + 1] - bars[c]) / 4
                val g0 = ((bars[c] - beat * 3 / 2) / SPEC_MS).toInt().coerceAtLeast(3)
                val g1 = ((bars[c] + beat * 3 / 2) / SPEC_MS).toInt().coerceAtMost(f.n - 4)
                for (fr in g0..g1) {
                    val r = (f.all[fr + 3] - f.all[fr]) / 3 - (f.all[fr] - f.all[fr - 3]) / 3
                    if (r > bestRise) { bestRise = r; bestF = fr; i = c }
                }
            }
            val at = if (bestF >= 0) (bestF * SPEC_MS).toLong() else bars[i]
            if (drops.isNotEmpty() && at <= drops.last()) continue

            // подводка: назад по тактам, пока верха/центроид/flux строго растут (до 8 тактов)
            fun rise(j: Int) = 0.5 * f.mean(f.cent, bars[j], bars[j + 1]) + 0.3 * f.mean(f.high, bars[j], bars[j + 1]) + 0.4 * f.mean(f.flux, bars[j], bars[j + 1])
            var s = i - 1
            val lim = max(0, i - 8)
            while (s - 1 >= lim && rise(s - 1) < rise(s) - 0.01) s--
            var b = bars[s]
            if (ends.isNotEmpty()) b = max(b, ends.last())
            b = min(b, at - 1)

            // конец дропа: пока энергия такта не просела ниже ~78% от уровня первых двух тактов (до 32 тактов)
            val lvl = f.mean(f.all, bars[i], bars[min(nb - 1, i + 2)])
            var e = min(nb - 1, i + 2)
            while (e < nb - 1 && e < i + 32 && f.mean(f.all, bars[e], bars[e + 1]) > 0.78 * lvl) e++

            drops += at; builds += b; ends += max(bars[e], at + 1); strength += clip01(sc[i] * 1.1).toFloat()
        }
        return Result(drops, ends, builds, strength)
    }
}
