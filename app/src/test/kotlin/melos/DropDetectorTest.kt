package melos

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue
import melos.player.DropDetector
import melos.player.SPEC_BANDS
import melos.player.SPEC_MS

class DropDetectorTest {
    private val bars = List(40) { it * 2000L }
    private fun spectrum(value: (Int, Int) -> Int): ByteArray {
        val frames = (80_000 / SPEC_MS).toInt() + 1
        return ByteArray(frames * SPEC_BANDS) { i -> value(i / SPEC_BANDS, i % SPEC_BANDS).toByte() }
    }

    @Test fun emptyAndShortInputsHaveNoDrops() {
        assertTrue(DropDetector.detect(emptyList(), byteArrayOf()).drops.isEmpty())
        assertTrue(DropDetector.detect(bars.take(5), spectrum { _, _ -> 0 }).drops.isEmpty())
    }

    @Test fun silenceAndSteadySpectrumHaveNoDrops() {
        for (level in listOf(0, 80, 220)) {
            assertTrue(DropDetector.detect(bars, spectrum { _, _ -> level }).drops.isEmpty())
        }
    }

    @Test fun entryFromSilenceIsNotADrop() {
        // v8: вход музыки из тишины (окно «до» ниже p90 − 28 дБ) дропом не считается
        val result = DropDetector.detect(bars, spectrum { frame, band ->
            if (band < 6) 0 else if (frame * SPEC_MS < 32_000) 8 else 230
        })
        assertTrue(result.drops.isEmpty(), "вход из тишины не дроп: ${result.drops}")
    }

    @Test fun detectsMidAndHighFrequencyEntryWithoutBass() {
        val result = DropDetector.detect(bars, spectrum { frame, band ->
            if (band < 6) 0 else if (frame * SPEC_MS < 32_000) 150 else 235
        })
        assertTrue(result.drops.any { it in 30_000L..34_000L }, "дроп без баса: ${result.drops}")
        assertEquals(result.drops.size, result.dropEnds.size)
        assertEquals(result.drops.size, result.builds.size)
        assertEquals(result.drops.size, result.strength.size)
        result.drops.indices.forEach { i ->
            assertTrue(result.builds[i] < result.drops[i])
            assertTrue(result.dropEnds[i] > result.drops[i])
            assertTrue(result.strength[i].isFinite() && result.strength[i] in 0f..1f)
        }
    }
}