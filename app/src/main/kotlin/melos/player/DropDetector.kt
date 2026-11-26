package melos.player

import kotlin.math.max
import kotlin.math.min

/**
 * Офлайн-поиск дропов. Работает по карте «features» — 24 полосы в децибелах (0..255 = −30…+54 дБ по средней амплитуде бина FFT),
 * а НЕ по «spectrum»: тот сжат ln(1+6·x)/3.2 с обрезкой в 255 и предназначен для визуализатора — любой реальный бас (амплитуда > ~0.02)
 * уже упирается в 255, и рост баса в нём не виден вовсе.
 *
 * Для каждого такта-кандидата считаем признаки (все 0..1) на контрасте «N тактов до / N после» (N = 2 и 4, берём лучшее):
 *   bass     — вход/рост баса и бочки: прирост низа в дБ и рост бочковых атак (самый весомый, W_BASS);
 *   contrast — прирост в низу/середине/верху в дБ (низ — половина веса);
 *   vocal    — вернулся/усилился вокальный диапазон (~300–3400 Гц);
 *   density  — выросла «изрезанность» спектра (flux ≈ плотность атак);
 *   fill     — спектр стал шире (полос в пределах 25 дБ от максимума кадра);
 *   timbre   — средний сдвиг полос в дБ между окнами (новизна по Футу на уровне тактов);
 *   build    — нарастание в тактах ДО: растут центроид, верха, flux, энергия;
 *   gap      — «вдох»: провал энергии в последней четверти такта перед ударом;
 *   rep      — повтор: тембр 4 тактов после границы встречается ещё где-то в треке (второй дроп / припев).
 * Множители: «старт» (вход музыки из тишины — не дроп), «удержание» (громкость держится 4 такта, а не разовый удар).
 * Жёсткое условие: скачок громкости ≥ MIN_JUMP_DB или явный вход баса — иначе в ровных треках дропов нет.
 * Момент удара — доля сетки (beats) с самым резким ростом в ±1.5 доли от такта.
 * Сумма умножается на резкость границы (скачок ровно на этом такте: такт ПОСЛЕ дропа тоже видит большой контраст и подвыигрывал
 * «нарастанием» самого дропа — без этого множителя дроп уезжал на такт-два вперёд), на ворота по громкости (после удара не тише p90 трека
 * минус 9 дБ) и на фазу фразы (смещение 0..7 тактов
 * выбирается по лучшей укладке кандидатов; дропы любят 8/16-тактовые границы). Порог адаптивный: в треке с невысоким максимумом
 * берутся и кандидаты ≥ 60% от лучшего (но не ниже MIN_THRESHOLD).
 * Если есть синхронный текст (LyricLine), он даёт «приор» по тактам: вокал смолк надолго, вернулся после паузы, началась
 * повторяющаяся часть. Приор лишь добавляется к счёту по звуку.
 */
object DropDetector {
    class Result(val drops: List<Long>, val dropEnds: List<Long>, val builds: List<Long>, val strength: List<Float>, val report: String = "")

    private val EMPTY = Result(emptyList(), emptyList(), emptyList(), emptyList())

    /** Базовый порог итогового счёта; адаптивно снижается до 60% от лучшего кандидата, но не ниже MIN_THRESHOLD. */
    const val THRESHOLD = 0.34
    const val MIN_THRESHOLD = 0.20
    /** true — принимать только дропы с подготовкой (нарастание или «вдох»); false — ещё и мощные вступления без подготовки. */
    const val REQUIRE_PREP = false

    // веса признаков (сумма 1.0)
    private const val W_BASS = 0.24
    private const val W_CONTRAST = 0.20
    private const val W_VOCAL = 0.05
    private const val W_DENSITY = 0.09
    private const val W_FILL = 0.05
    private const val W_TIMBRE = 0.09
    private const val W_BUILD = 0.12
    private const val W_GAP = 0.08
    /** Повтор: громкая часть после границы звучит ещё где-то в треке (второй дроп/припев) — у разовых всплесков этого нет. */
    private const val W_REP = 0.08
    /** Дроп обязан быть ощутимым скачком: средняя громкость «после» выше «до» хотя бы на столько дБ (или явно вошёл бас). */
    private const val MIN_JUMP_DB = 1.5
    /** Ниже этого уровня (дБ к p90) окно «до» считается тишиной/началом трека: вход музыки из тишины — не дроп. */
    private const val SILENCE_DB = 28.0
    /** Ворота по громкости, дБ относительно p90 по тактам: закрыты при −9, открыты полностью при −4. */
    private const val GATE_DB = 9.0
    private const val GATE_W = 5.0
    private const val MIN_GAP_MS = 16_000L

    private const val DB_RANGE = 84.0       // байт 0..255 = 0..84 дБ над −30 дБ (см. TrackAnalysis)
    private const val DB_FLOOR = 30.0
    private const val LOW_END = 6           // полосы 0..5 ≈ до 140 Гц
    private const val MID_END = 16          // 6..15 ≈ до 1.6 кГц; 16..23 — верх
    private const val VOC_LO = 9            // ≈ 300–3400 Гц
    private const val VOC_HI = 19

    private val dbLut = DoubleArray(256) { it / 255.0 * DB_RANGE }
    private val linLut = DoubleArray(256) { max(0.0, Math.pow(10.0, (dbLut[it] - DB_FLOOR) / 20.0) - 0.032) }

    private class Feat(feat: ByteArray) {
        val n = feat.size / SPEC_BANDS
        val all = DoubleArray(n + 1); val low = DoubleArray(n + 1); val mid = DoubleArray(n + 1); val high = DoubleArray(n + 1)
        val voc = DoubleArray(n + 1); val cent = DoubleArray(n + 1); val flux = DoubleArray(n + 1); val width = DoubleArray(n + 1)
        val lflux = DoubleArray(n + 1)      // поток (атаки) только в низких полосах — удары бочки, дБ
        val band = Array(SPEC_BANDS) { DoubleArray(n + 1) }

        init {
            val cur = DoubleArray(SPEC_BANDS); val prev = DoubleArray(SPEC_BANDS)
            for (f in 0 until n) {
                var sAll = 0.0; var sLow = 0.0; var sMid = 0.0; var sHigh = 0.0; var sVoc = 0.0
                var w = 0.0; var wb = 0.0; var fl = 0.0; var fll = 0.0; var mx = 0.0
                for (b in 0 until SPEC_BANDS) {
                    val idx = feat[f * SPEC_BANDS + b].toInt() and 0xff
                    val x = dbLut[idx]
                    cur[b] = x
                    sAll += x
                    if (b < LOW_END) sLow += x else if (b < MID_END) sMid += x else sHigh += x
                    if (b in VOC_LO..VOC_HI) sVoc += x
                    val lin = linLut[idx]                                              // LUT вместо ~124k Math.pow на трек
                    w += lin; wb += lin * b
                    if (x > mx) mx = x
                    if (f > 0) { val d = x - prev[b]; if (d > 0) { fl += d; if (b < LOW_END) fll += d } }
                }
                var wide = 0
                if (mx > 10.0) for (b in 0 until SPEC_BANDS) if (cur[b] > 10.0 && cur[b] > mx - 25.0) wide++
                all[f + 1] = all[f] + sAll / SPEC_BANDS
                low[f + 1] = low[f] + sLow / LOW_END
                mid[f + 1] = mid[f] + sMid / (MID_END - LOW_END)
                high[f + 1] = high[f] + sHigh / (SPEC_BANDS - MID_END)
                voc[f + 1] = voc[f] + sVoc / (VOC_HI - VOC_LO + 1)
                cent[f + 1] = cent[f] + (if (w > 1e-9) wb / w / (SPEC_BANDS - 1) else 0.0)
                flux[f + 1] = flux[f] + fl / SPEC_BANDS
                lflux[f + 1] = lflux[f] + fll / LOW_END
                width[f + 1] = width[f] + wide.toDouble() / SPEC_BANDS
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
    private fun p90(a: DoubleArray): Double = a.sortedArray()[((a.size - 1) * 0.9).toInt().coerceIn(0, a.size - 1)]
    private fun mmss(ms: Long) = "%d:%02d".format(ms / 60000, ms / 1000 % 60)

    private val spaces = Regex("""\s+""")
    private fun norm(t: String) = t.lowercase().filter { it.isLetterOrDigit() || it == ' ' }.trim().replace(spaces, " ")

    /**
     * Приор «здесь вероятен дроп» по тактам из синхронного текста:
     *  — вокал смолк надолго (≥ 6 с до следующей строки): инструментальная часть/дроп начинается ~с конца строки, вес растёт до 12 с паузы;
     *  — вокал вернулся после такой паузы;
     *  — первая строка повторяющегося блока (припев): строка из ≥ 8 символов, встречающаяся в тексте 2+ раза.
     * Время пения строки неизвестно — оцениваем по длине (70 мс на символ, 1.5–6 с); соседние такты получают половину веса.
     */
    fun lyricPrior(bars: List<Long>, lines: List<LyricLine>): DoubleArray {
        val nb = bars.size
        val pr = DoubleArray(nb)
        val ls = lines.filter { norm(it.text).length >= 2 }.sortedBy { it.ms }
        if (ls.size < 4 || nb < 4) return pr
        fun put(ms: Long, v: Double) {
            var bi = 0; var bd = Long.MAX_VALUE
            for (j in 0 until nb) { val d = kotlin.math.abs(bars[j] - ms); if (d < bd) { bd = d; bi = j } }
            for (d in -1..1) { val j = bi + d; if (j in 0 until nb) pr[j] = max(pr[j], if (d == 0) v else v * 0.5) }
        }
        val keys = ls.map { norm(it.text) }
        val count = keys.groupingBy { it }.eachCount()
        val rep = keys.map { (count[it] ?: 0) >= 2 && it.length >= 8 }
        for (i in ls.indices) {
            val next = ls.getOrNull(i + 1)
            if (next != null) {
                val sing = (keys[i].length * 70L).coerceIn(1500L, 6000L)
                val gapStart = ls[i].ms + sing
                val gap = next.ms - gapStart
                if (gap >= 6000) {
                    put(gapStart, 0.55 * min(1.0, gap / 12000.0))
                    put(next.ms, 0.35)
                }
            }
            if (rep[i] && (i == 0 || !rep[i - 1])) put(ls[i].ms, 0.45)
        }
        return pr
    }

    /**
     * bars — моменты сильных долей (начала тактов), мс; feat — карта «features» (дБ-полосы) из TrackMap;
     * beats — все доли сетки (если есть): момент удара дропа привязывается к доле, а не к кадру спектра (±70 мс дрожи).
     */
    fun detect(bars: List<Long>, feat: ByteArray, lyrics: List<LyricLine>? = null, beats: List<Long>? = null): Result {
        val nb = bars.size
        if (nb < 12 || feat.size < SPEC_BANDS * 16) return EMPTY
        val f = Feat(feat)

        val barE = DoubleArray(nb - 1) { f.mean(f.all, bars[it], bars[it + 1]) }
        val p90All = p90(barE)
        val p90Low = p90(DoubleArray(nb - 1) { f.mean(f.low, bars[it], bars[it + 1]) })

        // повтор: тембр 4 тактов после границы сравниваем с такими же окнами на ДРУГИХ границах-скачках трека (не ближе 8 тактов);
        // сравнение только с границами — иначе любой такт внутри длинной однородной части «повторял» бы соседей
        val stepAt = DoubleArray(nb) { k -> if (k < 2 || k + 2 >= nb) 0.0 else f.mean(f.all, bars[k], bars[k + 2]) - f.mean(f.all, bars[k - 2], bars[k]) }
        val secSpec = Array(nb) { i ->
            if (i + 2 >= nb) null else { val e = bars[min(nb - 1, i + 4)]; DoubleArray(SPEC_BANDS) { b -> f.mean(f.band[b], bars[i], e) } }
        }
        val repAt = DoubleArray(nb)
        for (i in 2 until nb - 3) {
            val a = secSpec[i] ?: continue
            var best = 0.0
            for (k in 2 until nb - 3) {
                if (kotlin.math.abs(k - i) < 8 || stepAt[k] < 1.5) continue
                val b = secSpec[k] ?: continue
                var d = 0.0
                for (q in 0 until SPEC_BANDS) d += kotlin.math.abs(a[q] - b[q])
                val sim = clip01(1.0 - d / SPEC_BANDS / 8.0)          // 0 дБ разницы → 1, 8 дБ в среднем → 0
                if (sim > best) best = sim
            }
            repAt[i] = clip01((best - 0.45) / 0.45)
        }

        val raw = DoubleArray(nb); val prep = DoubleArray(nb); val afterRel = DoubleArray(nb) { -100.0 }; val jumpDb = DoubleArray(nb)
        val parts = Array(nb) { DoubleArray(13) }     // bass, contrast, vocal, density, fill, timbre, build, gap, gate, резкость, повтор, удержание, старт — победившего окна
        for (i in 2 until nb - 3) {
            for (win in intArrayOf(2, 4)) {
                val k = min(win, nb - 1 - i); val k2 = min(win, i)
                if (k < 2 || k2 < 2) continue
                val a0 = bars[i]; val a1 = bars[i + k]; val b0 = bars[i - k2]; val b1 = bars[i]
                val lowA = f.mean(f.low, a0, a1); val lowB = f.mean(f.low, b0, b1)
                val dLow = lowA - lowB
                val dMid = f.mean(f.mid, a0, a1) - f.mean(f.mid, b0, b1)
                val dHigh = f.mean(f.high, a0, a1) - f.mean(f.high, b0, b1)
                val contrast = clip01((0.5 * pos(dLow) + 0.25 * pos(dMid) + 0.25 * pos(dHigh)) / 5.0)
                // бас: прирост низа в дБ и рост бочковых атак; нужен сам бас (низ не глубже p90 трека на 15 дБ)
                val lfB = f.mean(f.lflux, b0, b1)
                val kick = clip01(pos(f.mean(f.lflux, a0, a1) - lfB) / (lfB + 0.3))
                val lowPresence = clip01((lowA - (p90Low - 15.0)) / 8.0)
                val bass = lowPresence * (0.65 * clip01(pos(dLow) / 6.0) + 0.35 * kick)
                val vocal = clip01(pos(f.mean(f.voc, a0, a1) - f.mean(f.voc, b0, b1)) / 5.0)
                val fB = f.mean(f.flux, b0, b1)
                val density = clip01(pos(f.mean(f.flux, a0, a1) - fB) / (fB + 0.3))
                val fill = clip01(pos(f.mean(f.width, a0, a1) - f.mean(f.width, b0, b1)) / 0.25)

                var diff = 0.0
                for (b in 0 until SPEC_BANDS) diff += kotlin.math.abs(f.mean(f.band[b], a0, a1) - f.mean(f.band[b], b0, b1))
                val timbre = clip01(diff / SPEC_BANDS / 6.0)

                val mid = (b0 + b1) / 2
                val rc = clip01(pos(f.mean(f.cent, mid, b1) - f.mean(f.cent, b0, mid)) / 0.04)
                val rh = clip01(pos(f.mean(f.high, mid, b1) - f.mean(f.high, b0, mid)) / 3.0)
                val f1 = f.mean(f.flux, b0, mid)
                val rf = clip01(pos(f.mean(f.flux, mid, b1) - f1) / (f1 + 0.3))
                val re = clip01(pos(f.mean(f.all, mid, b1) - f.mean(f.all, b0, mid)) / 2.5)
                val build = (rc + rh + rf + re) / 4

                val beat = (bars[i + 1] - bars[i]) / 4
                val ref = f.mean(f.all, mid, b1)
                val lastQ = f.mean(f.all, bars[i] - beat, bars[i])
                val gap = clip01((ref - lastQ) / 8.0)

                val rel = f.mean(f.all, a0, a1) - p90All                 // дБ относительно типичного (p90) такта трека
                val gate = clip01((rel + GATE_DB) / GATE_W)
                // резкость: скачок между тактом ДО и тактом ПОСЛЕ границы (в дБ по трём диапазонам, низ весомее)
                val sLow = pos(f.mean(f.low, bars[i], bars[i + 1]) - f.mean(f.low, bars[i - 1], bars[i]))
                val sMid = pos(f.mean(f.mid, bars[i], bars[i + 1]) - f.mean(f.mid, bars[i - 1], bars[i]))
                val sHigh = pos(f.mean(f.high, bars[i], bars[i + 1]) - f.mean(f.high, bars[i - 1], bars[i]))
                val sharp = 0.4 + 0.6 * clip01((0.4 * sLow + 0.3 * sMid + 0.3 * sHigh) / 4.0)
                // скачок громкости «после» против «до», дБ — у настоящего дропа он заметный
                val beforeAll = f.mean(f.all, b0, b1)
                val jump = f.mean(f.all, a0, a1) - beforeAll
                // вход музыки из тишины (начало трека, пауза) — огромный контраст, но не дроп
                val start = 0.35 + 0.65 * clip01((beforeAll - (p90All - SILENCE_DB)) / 6.0)
                // удержание: дроп держит громкость несколько тактов; одиночный удар/крэш с провалом следом — нет
                var minBar = Double.MAX_VALUE
                for (j in i until min(nb - 1, i + 4)) minBar = min(minBar, barE[j])
                val sustain = 0.6 + 0.4 * clip01((minBar - (p90All - 9.0)) / 5.0)
                val rep = repAt[i]
                val r = gate * sharp * start * sustain * (W_BASS * bass + W_CONTRAST * contrast + W_VOCAL * vocal + W_DENSITY * density + W_FILL * fill +
                    W_TIMBRE * timbre + W_BUILD * build + W_GAP * gap + W_REP * rep)
                if (r > raw[i]) {
                    raw[i] = r; prep[i] = build + gap; afterRel[i] = rel; jumpDb[i] = jump
                    val pt = parts[i]; pt[0] = bass; pt[1] = contrast; pt[2] = vocal; pt[3] = density; pt[4] = fill; pt[5] = timbre; pt[6] = build; pt[7] = gap; pt[8] = gate; pt[9] = sharp
                    pt[10] = rep; pt[11] = sustain; pt[12] = start
                }
            }
        }

        // текст песни: приор по тактам (0..1), добавляется к звуковому счёту; тихие места он не поднимает
        val lyricW = 0.35
        val prior = if (lyrics != null) lyricPrior(bars, lyrics) else DoubleArray(nb)
        for (i in 0 until nb) if (prior[i] > 0.0) raw[i] += lyricW * prior[i] * clip01((afterRel[i] + 12.0) / 6.0)

        // фаза фразы: смещение 0..7, на котором лучше всего лежат кандидаты
        var off = -1
        if (nb >= 24) {
            var best = -1.0
            for (o in 0 until 8) { var s = 0.0; var i = o; while (i < nb) { s += raw[i]; i += 8 }; if (s > best) { best = s; off = o } }
        }
        val sc = DoubleArray(nb) { i ->
            raw[i] * if (off < 0) 0.9 else { val r = ((i - off) % 8 + 8) % 8; if (r == 0) 1.0 else if (r == 4) 0.88 else 0.72 }
        }

        // порог адаптивный: у трека с «тихим» максимумом берём и кандидатов ≥ 60% от лучшего
        val top = sc.max()
        val thr = min(THRESHOLD, max(MIN_THRESHOLD, 0.6 * top))
        val peaks = (2 until nb - 3).filter { i ->
            sc[i] >= thr && (!REQUIRE_PREP || prep[i] >= 0.25) && (max(0, i - 3)..min(nb - 1, i + 3)).all { sc[it] <= sc[i] } &&
                (jumpDb[i] >= MIN_JUMP_DB || parts[i][0] >= 0.38 || (parts[i][5] >= 0.45 && parts[i][10] >= 0.35 && jumpDb[i] >= 0.8))
        }.sortedByDescending { sc[it] }
        val accepted = ArrayList<Int>()
        for (i in peaks) if (accepted.none { kotlin.math.abs(bars[i] - bars[it]) < MIN_GAP_MS }) accepted += i
        accepted.sort()

        val drops = ArrayList<Long>(); val ends = ArrayList<Long>(); val builds = ArrayList<Long>(); val strength = ArrayList<Float>()
        for (i in accepted) {
            // момент удара — самый резкий скачок энергии (дБ) в ±1.5 доли от сетки: страхует от смещённой фазы такта
            val beat = (bars[i + 1] - bars[i]) / 4
            // рост громкости в кадре fr: среднее 3 кадров после минус 3 кадров до (общая громкость + половина низа)
            fun riseAt(fr: Int): Double {
                if (fr < 3 || fr > f.n - 4) return -1e9
                val ra = (f.all[fr + 3] - f.all[fr]) / 3 - (f.all[fr] - f.all[fr - 3]) / 3
                val rl = (f.low[fr + 3] - f.low[fr]) / 3 - (f.low[fr] - f.low[fr - 3]) / 3
                return ra + 0.5 * rl
            }
            var at = bars[i]
            var found = false
            if (!beats.isNullOrEmpty()) {
                // выбираем ДОЛЮ сетки с самым резким ростом, а время берём у самой доли: удар дропа всегда на доле
                var bestScore = 1.5
                for (bt in beats) {
                    if (bt < bars[i] - beat * 3 / 2) continue
                    if (bt > bars[i] + beat * 3 / 2) break
                    val fr = (bt / SPEC_MS).toInt()
                    var rr = -1e9
                    for (d in -1..1) rr = max(rr, riseAt(fr + d))
                    val score = rr + (if (bt == bars[i]) 0.4 else 0.0)         // при равенстве — сильная доля
                    if (score > bestScore) { bestScore = score; at = bt; found = true }
                }
            }
            if (!found) {
                val g0 = ((bars[i] - beat * 3 / 2) / SPEC_MS).toInt().coerceAtLeast(3)
                val g1 = ((bars[i] + beat * 3 / 2) / SPEC_MS).toInt().coerceAtMost(f.n - 4)
                var bestF = -1; var bestRise = 1.5
                for (fr in g0..g1) {
                    val r = riseAt(fr)
                    if (r > bestRise) { bestRise = r; bestF = fr }
                }
                if (bestF >= 0) at = (bestF * SPEC_MS).toLong()
            }
            if (drops.isNotEmpty() && at <= drops.last()) continue

            // подводка: назад по тактам, пока центроид/верха/flux строго растут (до 8 тактов)
            fun rise(j: Int) = 10.0 * f.mean(f.cent, bars[j], bars[j + 1]) + 0.25 * f.mean(f.high, bars[j], bars[j + 1]) + 0.5 * f.mean(f.flux, bars[j], bars[j + 1])
            var s = i - 1
            val lim = max(0, i - 8)
            while (s - 1 >= lim && rise(s - 1) < rise(s) - 0.3) s--
            var b = bars[s]
            if (ends.isNotEmpty()) b = max(b, ends.last())
            b = min(b, at - 1)

            // конец дропа: пока энергия такта не просела больше чем на 3 дБ от уровня первых двух тактов (до 32 тактов)
            val lvl = f.mean(f.all, bars[i], bars[min(nb - 1, i + 2)])
            var e = min(nb - 1, i + 2)
            while (e < nb - 1 && e < i + 32 && f.mean(f.all, bars[e], bars[e + 1]) > lvl - 3.0) e++

            drops += at; builds += b; ends += max(bars[e], at + 1); strength += clip01(sc[i] * 1.1).toFloat()
        }

        // отчёт для лога: лучшие кандидаты с составом счёта — по нему видно, что именно не сработало
        val rep = StringBuilder("такты=$nb фаза=$off p90энергии=${"%.1f".format(p90All)}дБ порог=${"%.2f".format(thr)} (макс ${"%.2f".format(top)}); дропы: " +
            (if (drops.isEmpty()) "нет" else drops.joinToString { mmss(it) }) + "\n")
        for (i in (2 until nb - 3).sortedByDescending { sc[it] }.take(8)) {
            val p = parts[i]
            rep.append("  %s такт %d счёт %.2f | бас %.2f контраст %.2f вокал %.2f плотн %.2f шир %.2f тембр %.2f нараст %.2f вдох %.2f повтор %.2f | ворота %.2f резк %.2f удерж %.2f старт %.2f | громк %+.1f дБ скачок %+.1f дБ%s\n"
                .format(mmss(bars[i]), i, sc[i], p[0], p[1], p[2], p[3], p[4], p[5], p[6], p[7], p[10], p[8], p[9], p[11], p[12], afterRel[i], jumpDb[i], if (i in accepted) " ←" else ""))
        }
        return Result(drops, ends, builds, strength, rep.toString())
    }
}
