package melos

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue
import melos.search.LyricSearch

class LyricSearchTest {
    @Test fun parsesLrclibAndExtractsMatchingSnippet() {
        val json = """
            [
              {
                "trackName": "Blinding Lights",
                "artistName": "The Weeknd",
                "albumName": "After Hours",
                "duration": 200.0,
                "plainLyrics": "I've been tryna call\nI've been on my own for long enough\nI said, ooh, I'm blinded by the lights\nNo, I can't sleep until I feel your touch"
              },
              {
                "trackName": "Unrelated Song",
                "artistName": "Nobody",
                "albumName": "Other",
                "duration": 180.0,
                "plainLyrics": "Just some completely different words here\nNothing matching"
              }
            ]
        """.trimIndent()

        val hits = LyricSearch.parseResponse(json, "blinded by the lights")
        assertEquals(1, hits.size)
        assertEquals("Blinding Lights", hits[0].title)
        assertEquals("The Weeknd", hits[0].artist)
        assertTrue(hits[0].inLyrics)
        assertTrue("blinded by the lights" in hits[0].snippet.lowercase())
    }

    @Test fun extractsCrossLineSnippetAndDeduplicates() {
        val json = """
            [
              {
                "trackName": "Группа крови",
                "artistName": "Кино",
                "albumName": "Группа крови",
                "duration": 285.0,
                "syncedLyrics": "[00:12.00]Тёплое место, но улицы ждут\n[00:16.00]Отпечатков наших ног"
              },
              {
                "trackName": "Группа крови",
                "artistName": "Кино",
                "albumName": "Переиздание",
                "duration": 285.0,
                "plainLyrics": "Тёплое место, но улицы ждут\nОтпечатков наших ног"
              }
            ]
        """.trimIndent()

        val hits = LyricSearch.parseResponse(json, "улицы ждут отпечатков")
        assertEquals(1, hits.size)
        assertTrue(hits[0].inLyrics)
        assertTrue("улицы ждут" in hits[0].snippet.lowercase())
        assertTrue("отпечатков" in hits[0].snippet.lowercase())
    }
}
