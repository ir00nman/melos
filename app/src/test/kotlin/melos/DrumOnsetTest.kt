package melos

import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.exp
import kotlin.math.sin
import kotlin.test.Test
import kotlin.test.assertTrue
import melos.player.TrackAnalysis

// Оффлайн-разбор барабанов: бочка 55 Гц каждые 600 мс, малый (шум) на 2-ю и 4-ю доли, хэт (высокий шум) каждые 300 мс со сдвигом.
class DrumOnsetTest {
    private val sr = 22050
    private val secs = 24

    private fun synth(): ShortArray {
        val n = sr * secs
        val out = FloatArray(n)
        val rnd = java.util.Random(7)
        fun burst(startMs: Int, lenMs: Int, gen: (Int, Float) -> Float) {
            val s0 = startMs * sr / 1000
            val len = lenMs * sr / 1000
            for (i in 0 until len) { val idx = s0 + i; if (idx >= n) break; out[idx] += gen(i, i / len.toFloat()) }
        }
        var t = 0
        var beat = 0
        var prevNoise = 0f
        fun hat(at: Int) = burst(at, 40) { _, u ->
            // настоящий ВЧ-шум: разность соседних отсчётов одного шума давит низ и середину (у разности независимых — спектр белый)
            val g = rnd.nextGaussian().toFloat()
            val v = 0.30f * (g - prevNoise) * exp(-u * 7.0).toFloat()
            prevNoise = g
            v
        }
        while (t < secs * 1000 - 700) {
            burst(t, 90) { i, u -> (0.8f * sin(2 * PI * 55 * i / sr) * exp(-u * 5.0)).toFloat() }
            if (beat % 2 == 1) burst(t, 120) { _, u -> (0.45f * (rnd.nextGaussian().toFloat()) * exp(-u * 6.0).toFloat()) }
            hat(t + 150); hat(t + 450)
            t += 600
            beat++
        }
        return ShortArray(n) { (out[it].coerceIn(-1f, 1f) * 30000f).toInt().toShort() }
    }

    private fun hitRate(expected: List<Long>, found: List<Long>, tolMs: Long) =
        expected.count { e -> found.any { abs(it - e) <= tolMs } } / expected.size.toFloat()

    @Test fun detectsKickAndHatOnTheirOwnBeats() {
        val map = TrackAnalysis.analyze(synth())
        val kicksExpected = (0 until (secs * 1000 - 700) / 600).map { it * 600L }
        val hatsExpected = (0 until (secs * 1000 - 700) / 300).map { 150L + it * 300L }
        assertTrue(map.kicks.isNotEmpty() && map.hats.isNotEmpty(), "ничего не найдено: kicks=${map.kicks.size} hats=${map.hats.size}")
        assertTrue(map.kicks.size == map.kickPower.size && map.hats.size == map.hatPower.size)
        val kr = hitRate(kicksExpected.drop(2), map.kicks, 90)
        val hr = hitRate(hatsExpected.drop(2), map.hats, 90)
        assertTrue(kr >= 0.75f, "бочка: попаданий $kr (найдено ${map.kicks.size} из ${kicksExpected.size})")
        assertTrue(hr >= 0.65f, "хэт: попаданий $hr (найдено ${map.hats.size} из ${hatsExpected.size})")
        // хэты не должны попадать в бочку: бочка не засчитывается на хэтовых позициях
        val kickOnHat = map.kicks.count { k -> hatsExpected.any { abs(it - k) <= 40 } && kicksExpected.none { abs(it - k) <= 90 } }
        assertTrue(kickOnHat <= map.kicks.size / 6, "ложные бочки на хэтах: $kickOnHat")
    }
}
