package melos

import kotlinx.serialization.json.JsonObject
import melos.builtin.FAlbum
import melos.builtin.FPlaylist
import melos.builtin.soundcloud.SoundCloudMurglar
import melos.builtin.vk.VkMurglar
import melos.builtin.yandex.YandexMurglar
import melos.core.json
import melos.host.HttpNetwork
import melos.host.Log
import melos.host.MelosPreferences
import melos.host.Toasts
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

class PlaylistShareTest {

    @Test
    fun yandexPlaylistUsesCanonicalUuidAndFallsBackToLogin() {
        val ym = YandexMurglar("ynd", MelosPreferences("ynd-share-test"), HttpNetwork, Toasts, Log)

        val withUuid = json.parseToJsonElement(
            """{"owner":{"uid":414787002,"login":"yamusic-top","name":"Яндекс Музыка"},"kind":1076,"title":"Чарт","playlistUuid":"ch.448df3eb-daee-408a-a60a-252259db2f3b","trackCount":100}"""
        ) as JsonObject
        val p1 = ym.playlist(withUuid)!!
        assertEquals("https://music.yandex.ru/playlists/ch.448df3eb-daee-408a-a60a-252259db2f3b", p1.serviceUrl)
        assertTrue(ym.nodeResolver.canGetNodeFromUrl(p1.serviceUrl!!))

        val withoutUuid = json.parseToJsonElement(
            """{"owner":{"uid":12345,"login":"alex","name":"Alex"},"kind":1001,"title":"Дорога","trackCount":12}"""
        ) as JsonObject
        val p2 = ym.playlist(withoutUuid)!!
        assertEquals("https://music.yandex.ru/users/alex/playlists/1001", p2.serviceUrl)
        assertTrue(ym.nodeResolver.canGetNodeFromUrl(p2.serviceUrl!!))
    }

    @Test
    fun vkPlaylistKeepsAccessKeyInShareUrlAndResolvesBack() {
        val vk = VkMurglar("vk", MelosPreferences("vk-share-test"), HttpNetwork, Toasts, Log)

        val plJson = json.parseToJsonElement(
            """{"owner_id":-20001234,"id":55,"access_key":"deadbeef01","title":"Ночной драйв","count":24}"""
        ) as JsonObject
        val pl = vk.playlist(plJson) as FPlaylist
        assertEquals("https://vk.com/music/playlist/-20001234_55_deadbeef01", pl.serviceUrl)
        assertTrue(vk.nodeResolver.canGetNodeFromUrl(pl.serviceUrl!!))

        val albJson = json.parseToJsonElement(
            """{"owner_id":-20001234,"id":77,"access_key":"cafe02","title":"Альбом","count":10,"main_artists":[{"id":"1","name":"Artist"}]}"""
        ) as JsonObject
        val alb = vk.playlist(albJson) as FAlbum
        assertEquals("https://vk.com/music/album/-20001234_77_cafe02", alb.serviceUrl)
        assertTrue(vk.nodeResolver.canGetNodeFromUrl(alb.serviceUrl!!))
    }

    @Test
    fun soundcloudPrivatePlaylistAppendsSecretToken() {
        val sc = SoundCloudMurglar("sc", MelosPreferences("sc-share-test"), HttpNetwork, Toasts, Log)
        val priv = json.parseToJsonElement(
            """{"id":999,"title":"Secret Mix","is_album":false,"track_count":5,"permalink_url":"https://soundcloud.com/user/sets/secret-mix","secret_token":"s-AbCd123","user":{"id":42,"username":"user"}}"""
        ) as JsonObject
        val pl = sc.playlist(priv) as FPlaylist
        assertEquals("https://soundcloud.com/user/sets/secret-mix/s-AbCd123", pl.serviceUrl)
    }
}
