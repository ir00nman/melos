package melos

import kotlinx.serialization.json.JsonObject
import melos.builtin.ytm.YtmMurglar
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
import kotlin.test.assertTrue

class YtmTest {

    private fun murglar() = YtmMurglar("ytm", MelosPreferences("ytm-test"), HttpNetwork, Toasts, Log)

    @Test fun parsesYtmAndYoutubeUrls() {
        assertEquals("track" to "dQw4w9WgXcQ", YtmMurglar.parseYtmUrl("https://music.youtube.com/watch?v=dQw4w9WgXcQ&list=RDAMVM"))
        assertEquals("track" to "dQw4w9WgXcQ", YtmMurglar.parseYtmUrl("https://youtu.be/dQw4w9WgXcQ"))
        assertEquals("playlist" to "PL12345abc", YtmMurglar.parseYtmUrl("https://music.youtube.com/playlist?list=PL12345abc"))
        assertEquals("album" to "MPREb_abc123", YtmMurglar.parseYtmUrl("https://music.youtube.com/browse/MPREb_abc123"))
        assertEquals("artist" to "UC_x5XG1OV2P6uZZ5FSM9Ttw", YtmMurglar.parseYtmUrl("https://music.youtube.com/channel/UC_x5XG1OV2P6uZZ5FSM9Ttw"))
        assertNull(YtmMurglar.parseYtmUrl("https://music.yandex.ru/track/123"))
    }

    @Test fun parsesDurationAndThumbnails() {
        assertEquals(225_000L, YtmMurglar.parseDurationMs("3:45"))
        assertEquals(3_723_000L, YtmMurglar.parseDurationMs("1:02:03"))
        assertEquals(0L, YtmMurglar.parseDurationMs("Song"))
        assertEquals(
            "https://lh3.googleusercontent.com/abc=w800-h800-l90-rj",
            YtmMurglar.resizeThumb("https://lh3.googleusercontent.com/abc=w60-h60-l90-rj", 800),
        )
    }

    @Test fun computesSapisidHashAndParsesPanelTrack() {
        val hash = YtmMurglar.sapisidHash("test_sid", 1700000000L)
        assertTrue(hash.startsWith("SAPISIDHASH 1700000000_"))
        assertEquals(40, hash.substringAfter('_').length)

        val m = murglar()
        val panel = json.parseToJsonElement(
            """
            {
              "videoId": "fJ9rUzIMcZQ",
              "title": {"runs": [{"text": "Bohemian Rhapsody"}]},
              "lengthText": {"runs": [{"text": "5:55"}]},
              "longBylineText": {"runs": [
                {"text": "Queen", "navigationEndpoint": {"browseEndpoint": {"browseId": "UCiMhD4jzUqG-IgPzUmmytRQ"}}},
                {"text": " • "},
                {"text": "A Night At The Opera", "navigationEndpoint": {"browseEndpoint": {"browseId": "MPREb_12345"}}},
                {"text": " • "},
                {"text": "1975"}
              ]},
              "thumbnail": {"thumbnails": [{"url": "https://lh3.googleusercontent.com/cover=w120-h120-l90-rj", "width": 120, "height": 120}]}
            }
            """.trimIndent()
        ) as JsonObject
        val t = m.parsePanelTrack(panel)
        assertNotNull(t)
        assertEquals("Bohemian Rhapsody", t.title)
        assertEquals(listOf("Queen"), t.artistNames)
        assertEquals("A Night At The Opera", t.albumName)
        assertEquals(355_000L, t.durationMs)
        assertEquals("https://lh3.googleusercontent.com/cover=w800-h800-l90-rj", t.bigCoverUrl)
    }

    @Test fun registeredInServicesWithLogo() {
        Services.load()
        assertNotNull(Services.byId("ytm"))
        assertNull(Services.byId("spotify"))
        assertNotNull(Logos.of("ytm"))
    }
}
