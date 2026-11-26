package melos

import kotlinx.serialization.json.JsonObject
import melos.builtin.spotify.SpotifyMurglar
import melos.core.json
import melos.host.HttpNetwork
import melos.host.Log
import melos.host.MelosPreferences
import melos.host.Services
import melos.host.Toasts
import melos.ui.Logos
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNotNull
import kotlin.test.assertNull

class SpotifyTest {

    private fun murglar() = SpotifyMurglar("spotify", MelosPreferences("spotify-test"), HttpNetwork, Toasts, Log)

    @Test fun parsesWebUrlsAndUris() {
        assertEquals("track" to "4cOdK2wGLETKBW3PvgPWqT", SpotifyMurglar.parseSpotifyUrl("https://open.spotify.com/track/4cOdK2wGLETKBW3PvgPWqT?si=abc123"))
        assertEquals("playlist" to "37i9dQZF1DXcBWIGoYBM5M", SpotifyMurglar.parseSpotifyUrl("https://open.spotify.com/intl-ru/playlist/37i9dQZF1DXcBWIGoYBM5M"))
        assertEquals("album" to "04Duapg2mNlVykd895xcfZ", SpotifyMurglar.parseSpotifyUrl("spotify:album:04Duapg2mNlVykd895xcfZ"))
        assertEquals("artist" to "4tZwfgrHOc3mvqYlEYSvVi", SpotifyMurglar.parseSpotifyUrl("https://open.spotify.com/embed/artist/4tZwfgrHOc3mvqYlEYSvVi"))
        assertNull(SpotifyMurglar.parseSpotifyUrl("https://soundcloud.com/daftpunk/one-more-time"))
    }

    @Test fun parsesSpotifyDates() {
        assertEquals(2024, SpotifyMurglar.parseSpotifyDate("2024")?.year)
        assertEquals(5, SpotifyMurglar.parseSpotifyDate("2024-05")?.monthValue)
        assertEquals(17, SpotifyMurglar.parseSpotifyDate("2024-05-17")?.dayOfMonth)
    }

    @Test fun mapsTrackPlaylistAndSkipsLocal() {
        val m = murglar()
        val trackJson = json.parseToJsonElement(
            """
            {
              "id": "0VjIjW4GlUZAMYd2vXMi3b",
              "type": "track",
              "name": "Blinding Lights",
              "duration_ms": 200040,
              "explicit": false,
              "track_number": 9,
              "artists": [{"id": "1Xyo4u8uXC1ZmMpatF05PJ", "name": "The Weeknd"}],
              "album": {
                "id": "4yP0hdKOZPNshxUOjY0cZj",
                "name": "After Hours",
                "release_date": "2020-03-20",
                "images": [
                  {"url": "https://i.scdn.co/image/640", "width": 640},
                  {"url": "https://i.scdn.co/image/300", "width": 300}
                ]
              }
            }
            """.trimIndent()
        ) as JsonObject
        val t = m.track(trackJson)
        assertNotNull(t)
        assertEquals("Blinding Lights", t.title)
        assertEquals(listOf("The Weeknd"), t.artistNames)
        assertEquals(200040L, t.durationMs)
        assertEquals("https://i.scdn.co/image/300", t.smallCoverUrl)
        assertEquals("https://i.scdn.co/image/640", t.bigCoverUrl)

        val localJson = json.parseToJsonElement("""{"id":"abc","name":"Local","is_local":true}""") as JsonObject
        assertNull(m.track(localJson))

        // схема Spotify 2026: поле items.total вместо tracks.total
        val pl2026 = json.parseToJsonElement(
            """{"id":"pl1","name":"My Mix","items":{"total":42},"owner":{"id":"u1","display_name":"Alex"},"images":[{"url":"https://i.scdn.co/image/300","width":300}]}"""
        ) as JsonObject
        val pl = m.playlist(pl2026)
        assertNotNull(pl)
        assertEquals(42, pl.tracksCount)
        assertEquals("Alex", pl.description)
    }

    @Test fun logoIsAvailable() {
        assertNotNull(Logos.of("spotify"))
    }

    @Test fun extractsDashboardClientIdOnlyOnOverviewUrl() {
        assertEquals(
            "a1b2c3d4e5f60123456789abcdef0123",
            SpotifyMurglar.extractDashboardClientId("https://developer.spotify.com/dashboard/a1b2c3d4e5f60123456789abcdef0123?created=1")
        )
        assertNull(SpotifyMurglar.extractDashboardClientId("https://developer.spotify.com/dashboard/create"))
        assertNull(SpotifyMurglar.extractDashboardClientId("https://developer.spotify.com/dashboard/a1b2c3d4e5f60123456789abcdef0123/settings"))
    }
}
