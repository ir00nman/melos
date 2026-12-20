package melos.builtin.ytm

import com.badmanners.murglar.lib.core.log.LoggerMiddleware
import com.badmanners.murglar.lib.core.login.CredentialLoginStep
import com.badmanners.murglar.lib.core.login.CredentialsLoginVariant
import com.badmanners.murglar.lib.core.login.LoginResolver
import com.badmanners.murglar.lib.core.login.SuccessfulLogin
import com.badmanners.murglar.lib.core.login.WebLoginVariant
import com.badmanners.murglar.lib.core.model.album.AlbumType
import com.badmanners.murglar.lib.core.model.node.NodeType
import com.badmanners.murglar.lib.core.model.tag.Lyrics
import com.badmanners.murglar.lib.core.model.track.BaseTrack
import com.badmanners.murglar.lib.core.model.track.source.Bitrate
import com.badmanners.murglar.lib.core.model.track.source.Container
import com.badmanners.murglar.lib.core.model.track.source.Extension
import com.badmanners.murglar.lib.core.model.track.source.QualityTier
import com.badmanners.murglar.lib.core.model.track.source.Source
import com.badmanners.murglar.lib.core.model.track.source.SourceFormat
import com.badmanners.murglar.lib.core.model.track.source.SourceFormat.SourceFormatAvailability.AVAILABLE
import com.badmanners.murglar.lib.core.network.NetworkMiddleware
import com.badmanners.murglar.lib.core.network.NetworkRequest
import com.badmanners.murglar.lib.core.network.ResponseConverters
import com.badmanners.murglar.lib.core.notification.NotificationMiddleware
import com.badmanners.murglar.lib.core.preference.PreferenceMiddleware
import com.badmanners.murglar.lib.core.service.BaseMurglar
import com.badmanners.murglar.lib.core.utils.MediaId
import com.badmanners.murglar.lib.core.webview.WebViewProvider
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.put
import kotlinx.serialization.json.putJsonObject
import melos.builtin.BuiltinMessages
import melos.builtin.FAlbum
import melos.builtin.FArtist
import melos.builtin.FPlaylist
import melos.builtin.FTrack
import melos.builtin.arr
import melos.builtin.bitrateOf
import melos.builtin.builtinMessages
import melos.builtin.get
import melos.builtin.int
import melos.builtin.long
import melos.builtin.objects
import melos.builtin.source
import melos.builtin.str
import melos.core.json
import melos.download.DownloadIndex
import melos.host.EmbeddedWebView
import melos.host.HttpNetwork
import melos.host.Log
import melos.host.Services
import melos.library.Library
import melos.player.Player
import melos.search.Reference
import melos.search.TrackMatch
import org.threeten.bp.LocalDate
import java.io.File
import java.net.HttpCookie
import java.security.MessageDigest
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.TimeUnit

// YouTube Music: каталог, поиск, чарты и волны работают без входа; вход через Google в Chromium открывает библиотеку и лайки.
class YtmMurglar(
    id: String,
    preferences: PreferenceMiddleware,
    network: NetworkMiddleware,
    notifications: NotificationMiddleware,
    logger: LoggerMiddleware,
) : BaseMurglar<FTrack, BuiltinMessages>(id, MESSAGES, preferences, network, notifications, logger) {

    companion object {
        private val MESSAGES = builtinMessages("YouTube Music", "YouTube Music")
        private const val ORIGIN = "https://music.youtube.com"
        private const val API = "$ORIGIN/youtubei/v1"
        private const val WEB_VER = "1.20250303.01.00"
        private const val WEB_UA =
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36"

        // protobuf-фильтры поиска WEB_REMIX (поле 1=треки, 3=альбомы, 4=исполнители, 5=плейлисты)
        const val PARAM_SONGS = "EgWKAQIIAWoKEAkQBRAKEAMQBA=="
        const val PARAM_ALBUMS = "EgWKAQIYAWoKEAkQChAFEAMQBA=="
        const val PARAM_ARTISTS = "EgWKAQIgAWoKEAkQChAFEAMQBA=="
        const val PARAM_PLAYLISTS = "EgWKAQIoAWoKEAkQChAFEAMQBA=="

        private val COOKIE_DOMAINS = listOf("youtube.com", "music.youtube.com")
        private val SESSION_COOKIES = listOf("SAPISID", "__Secure-3PAPISID")
        private val AUDIO_BACKENDS = setOf("ynd", "vk", "sc")

        private val SIZE_PARAM = Regex("""=w\d+-h\d+[^&\s]*|=s\d+[^&\s]*""")
        private val DURATION_RE = Regex("""^(\d{1,2}:)?\d{1,2}:\d{2}$""")
        private val YEAR_RE = Regex("""^(19|20)\d{2}$""")
        private val WATCH_RE = Regex("""(?:music\.|www\.)?youtube\.com/watch\?[^#\s]*\bv=([A-Za-z0-9_-]{11})""")
        private val SHORT_RE = Regex("""youtu\.be/([A-Za-z0-9_-]{11})""")
        private val PLAYLIST_RE = Regex("""(?:music\.|www\.)?youtube\.com/playlist\?[^#\s]*\blist=([A-Za-z0-9_-]+)""")
        private val BROWSE_RE = Regex("""music\.youtube\.com/browse/([A-Za-z0-9_-]+)""")
        private val CHANNEL_RE = Regex("""(?:music\.|www\.)?youtube\.com/channel/(UC[A-Za-z0-9_-]+)""")

        fun parseYtmUrl(raw: String): Pair<String, String>? {
            val s = raw.trim()
            WATCH_RE.find(s)?.let { return "track" to it.groupValues[1] }
            SHORT_RE.find(s)?.let { return "track" to it.groupValues[1] }
            PLAYLIST_RE.find(s)?.let { return "playlist" to it.groupValues[1] }
            CHANNEL_RE.find(s)?.let { return "artist" to it.groupValues[1] }
            BROWSE_RE.find(s)?.let { m ->
                val id = m.groupValues[1]
                val kind = when {
                    id.startsWith("MPREb_") || id.startsWith("OLAK5uy_") -> "album"
                    id.startsWith("UC") -> "artist"
                    else -> "playlist"
                }
                return kind to id
            }
            return null
        }

        fun parseDurationMs(s: String?): Long {
            val clean = s?.trim() ?: return 0L
            if (!DURATION_RE.matches(clean)) return 0L
            val parts = clean.split(':').mapNotNull { it.toLongOrNull() }
            return when (parts.size) {
                2 -> (parts[0] * 60 + parts[1]) * 1000L
                3 -> (parts[0] * 3600 + parts[1] * 60 + parts[2]) * 1000L
                else -> 0L
            }
        }

        fun resizeThumb(url: String?, size: Int): String? {
            if (url.isNullOrBlank()) return null
            val u = if (url.startsWith("//")) "https:$url" else url
            return if ("googleusercontent.com" in u || "ggpht.com" in u) {
                if (SIZE_PARAM.containsMatchIn(u)) u.replace(SIZE_PARAM, "=w$size-h$size-l90-rj")
                else "$u=w$size-h$size-l90-rj"
            } else u
        }

        fun sapisidHash(sapisid: String, nowSec: Long = System.currentTimeMillis() / 1000L): String {
            val raw = "$nowSec $sapisid $ORIGIN"
            val sha1 = MessageDigest.getInstance("SHA-1").digest(raw.toByteArray(Charsets.UTF_8))
                .joinToString("") { "%02x".format(it) }
            return "SAPISIDHASH ${nowSec}_$sha1"
        }

        private fun runsText(el: JsonElement?): String =
            el["runs"].objects().joinToString("") { it.str("text").orEmpty() }.ifBlank { el.str("simpleText").orEmpty() }

        private fun findAll(el: JsonElement?, key: String, out: MutableList<JsonObject> = mutableListOf()): List<JsonObject> {
            when (el) {
                is JsonObject -> {
                    (el[key] as? JsonObject)?.let { out += it }
                    el.values.forEach { findAll(it, key, out) }
                }
                is JsonArray -> el.forEach { findAll(it, key, out) }
                else -> {}
            }
            return out
        }

        private fun findFirstString(el: JsonElement?, key: String): String? {
            when (el) {
                is JsonObject -> {
                    el.str(key)?.takeIf { it.isNotBlank() }?.let { return it }
                    for (v in el.values) findFirstString(v, key)?.let { return it }
                }
                is JsonArray -> for (v in el) findFirstString(v, key)?.let { return it }
                else -> {}
            }
            return null
        }

        private fun bestThumbs(el: JsonElement?): Pair<String?, String?> {
            val list = el.objects()
            val best = list.maxByOrNull { (it.int("width") ?: 0) * (it.int("height") ?: 1) }?.str("url")
                ?: list.lastOrNull()?.str("url")
            return resizeThumb(best, 226) to resizeThumb(best, 800)
        }
    }

    override val loginResolver = YtmLoginResolver()
    override val nodeResolver = YtmNodeResolver(this, messages)

    override val possibleFormats = listOf(
        SourceFormat(Extension.OPUS, Bitrate.B_160, QualityTier.NORMAL_QUALITY, AVAILABLE),
        SourceFormat(Extension.M4A, Bitrate.B_128, QualityTier.NORMAL_QUALITY, AVAILABLE),
    )

    // Токены пагинации: ключ экрана + номер страницы → continuation
    private val continuations = ConcurrentHashMap<String, String>()

    private fun webContext() = buildJsonObject {
        putJsonObject("client") {
            put("clientName", "WEB_REMIX")
            put("clientVersion", WEB_VER)
            put("hl", "ru")
            put("gl", "US")
        }
    }

    private fun authHeaders(): Map<String, String> = buildMap {
        put("Origin", ORIGIN)
        put("Referer", "$ORIGIN/")
        put("X-Origin", ORIGIN)
        put("X-Youtube-Client-Name", "67")
        put("X-Youtube-Client-Version", WEB_VER)
        put("User-Agent", WEB_UA)
        loginResolver.sapisid?.let { sid ->
            put("Authorization", sapisidHash(sid))
            put("X-Goog-AuthUser", "0")
        }
        loginResolver.manualCookie?.let { put("Cookie", it) }
    }

    private suspend fun postApi(endpoint: String, body: JsonObject, extraParams: Map<String, Any?> = emptyMap()): JsonElement {
        val req = NetworkRequest.Builder("$API/$endpoint", "POST").apply {
            addParameter("prettyPrint", "false")
            extraParams.forEach { (k, v) -> if (v != null) addParameter(k, v) }
            authHeaders().forEach { (k, v) -> addHeader(k, v) }
            body(body.toString(), NetworkRequest.APPLICATION_JSON)
        }.build()
        val resp = network.execute(req, ResponseConverters.asString())
        check(resp.isSuccessful) { "YouTube Music HTTP ${resp.statusCode}" }
        return json.parseToJsonElement(resp.result)
    }

    private suspend fun browse(browseId: String, continuation: String? = null): JsonElement {
        val body = buildJsonObject {
            put("context", webContext())
            if (continuation != null) put("continuation", continuation) else put("browseId", browseId)
        }
        return postApi("browse", body, if (continuation != null) mapOf("ctoken" to continuation, "continuation" to continuation) else emptyMap())
    }

    private suspend fun searchRaw(query: String, params: String, continuation: String? = null): JsonElement {
        val body = buildJsonObject {
            put("context", webContext())
            if (continuation != null) put("continuation", continuation)
            else {
                put("query", query)
                put("params", params)
            }
        }
        return postApi("search", body, if (continuation != null) mapOf("ctoken" to continuation, "continuation" to continuation) else emptyMap())
    }

    private fun nextToken(el: JsonElement): String? =
        findAll(el, "nextContinuationData").firstOrNull()?.str("continuation")
            ?: findAll(el, "continuationEndpoint").firstOrNull()?.get("continuationCommand").str("token")

    private fun parseResponsiveTrack(o: JsonObject, fallbackAlbumId: String? = null, fallbackAlbumName: String? = null, fallbackThumbs: Pair<String?, String?>? = null): FTrack? {
        val videoId = o["playlistItemData"].str("videoId")
            ?: findFirstString(o["overlay"], "videoId")
            ?: findFirstString(o["flexColumns"], "videoId")
            ?: return null
        val cols = o["flexColumns"].objects().mapNotNull { it["musicResponsiveListItemFlexColumnRenderer"] as? JsonObject }
        val title = runsText(cols.getOrNull(0)?.get("text")).ifBlank { return null }
        val metaRuns = cols.drop(1).flatMap { it["text"]["runs"].objects() }
        val fixedRuns = o["fixedColumns"].objects().mapNotNull { it["musicResponsiveListItemFixedColumnRenderer"] as? JsonObject }
            .flatMap { it["text"]["runs"].objects() }

        val artistIds = mutableListOf<String>()
        val artistNames = mutableListOf<String>()
        var albumId = fallbackAlbumId
        var albumName = fallbackAlbumName
        var durationMs = 0L
        var year: Int? = null

        for (r in metaRuns) {
            val t = r.str("text")?.trim().orEmpty()
            if (t.isEmpty() || t == "•" || t == "·" || t == "," || t == "&") continue
            val bid = r["navigationEndpoint"]["browseEndpoint"].str("browseId")
            when {
                bid != null && bid.startsWith("UC") -> { artistIds += bid; artistNames += t }
                bid != null && (bid.startsWith("MPREb_") || bid.startsWith("OLAK5uy_")) -> { albumId = bid; albumName = t }
                DURATION_RE.matches(t) -> durationMs = parseDurationMs(t)
                YEAR_RE.matches(t) -> year = t.toIntOrNull()
            }
        }
        if (durationMs == 0L) {
            for (r in fixedRuns) {
                val t = r.str("text")?.trim().orEmpty()
                if (DURATION_RE.matches(t)) { durationMs = parseDurationMs(t); break }
            }
        }
        // Если у исполнителя нет ссылки на канал — берём первый осмысленный текстовый фрагмент второй колонки
        if (artistNames.isEmpty()) {
            val fallbackArtist = cols.getOrNull(1)?.get("text")?.get("runs").objects()
                .mapNotNull { it.str("text")?.trim() }
                .firstOrNull { it.isNotEmpty() && it != "•" && it != "·" && !DURATION_RE.matches(it) && it.lowercase() !in setOf("song", "песня", "трек", "video", "видео") }
            if (fallbackArtist != null) artistNames += fallbackArtist
        }

        val thumbs = bestThumbs(o["thumbnail"]["musicThumbnailRenderer"]["thumbnail"]["thumbnails"])
        val small = thumbs.first ?: fallbackThumbs?.first
        val big = thumbs.second ?: fallbackThumbs?.second
        val idx = runsText(o["index"]).toIntOrNull()
        val explicit = findAll(o["badges"], "musicInlineBadgeRenderer").any { it["icon"].str("iconType") == "MUSIC_EXPLICIT_BADGE" }

        return FTrack(
            id = videoId,
            title = title,
            artistIds = artistIds,
            artistNames = artistNames.ifEmpty { listOf("YouTube Music") },
            durationMs = durationMs,
            sources = listOf(
                source("opus-160", "ytm:$videoId", Extension.OPUS, Bitrate.B_160),
                source("m4a-128", "ytm:$videoId", Extension.M4A, Bitrate.B_128),
            ),
            mediaId = MediaId.build(this.id, videoId),
            albumId = albumId,
            albumName = albumName,
            smallCoverUrl = small,
            bigCoverUrl = big,
            serviceUrl = "$ORIGIN/watch?v=$videoId",
            explicit = explicit,
            indexInAlbum = idx,
            releaseDate = year?.let { LocalDate.of(it, 1, 1) },
        )
    }

    internal fun parsePanelTrack(o: JsonObject): FTrack? {
        val videoId = o.str("videoId")?.takeIf { it.isNotBlank() } ?: return null
        val title = runsText(o["title"]).ifBlank { return null }
        val runs = o["longBylineText"]["runs"].objects()
        val artistIds = mutableListOf<String>()
        val artistNames = mutableListOf<String>()
        var albumId: String? = null
        var albumName: String? = null
        var year: Int? = null
        for (r in runs) {
            val t = r.str("text")?.trim().orEmpty()
            if (t.isEmpty() || t == "•" || t == "·" || t == "," || t == "&") continue
            val bid = r["navigationEndpoint"]["browseEndpoint"].str("browseId")
            when {
                bid != null && bid.startsWith("UC") -> { artistIds += bid; artistNames += t }
                bid != null && (bid.startsWith("MPREb_") || bid.startsWith("OLAK5uy_")) -> { albumId = bid; albumName = t }
                YEAR_RE.matches(t) -> year = t.toIntOrNull()
            }
        }
        if (artistNames.isEmpty()) {
            runsText(o["shortBylineText"]).takeIf { it.isNotBlank() }?.let { artistNames += it }
        }
        val (small, big) = bestThumbs(o["thumbnail"]["thumbnails"])
        return FTrack(
            id = videoId,
            title = title,
            artistIds = artistIds,
            artistNames = artistNames.ifEmpty { listOf("YouTube Music") },
            durationMs = parseDurationMs(runsText(o["lengthText"])),
            sources = listOf(
                source("opus-160", "ytm:$videoId", Extension.OPUS, Bitrate.B_160),
                source("m4a-128", "ytm:$videoId", Extension.M4A, Bitrate.B_128),
            ),
            mediaId = MediaId.build(this.id, videoId),
            albumId = albumId,
            albumName = albumName,
            smallCoverUrl = small,
            bigCoverUrl = big,
            serviceUrl = "$ORIGIN/watch?v=$videoId",
            releaseDate = year?.let { LocalDate.of(it, 1, 1) },
        )
    }

    internal fun parseResponsiveAlbum(o: JsonObject): FAlbum? {
        val bid = o["navigationEndpoint"]["browseEndpoint"].str("browseId") ?: return null
        if (!bid.startsWith("MPREb_") && !bid.startsWith("OLAK5uy_")) return null
        val cols = o["flexColumns"].objects().mapNotNull { it["musicResponsiveListItemFlexColumnRenderer"] as? JsonObject }
        val title = runsText(cols.getOrNull(0)?.get("text")).ifBlank { return null }
        val runs = cols.drop(1).flatMap { it["text"]["runs"].objects() }
        val artistIds = mutableListOf<String>()
        val artistNames = mutableListOf<String>()
        var year: Int? = null
        var aType = AlbumType.ALBUM
        for (r in runs) {
            val t = r.str("text")?.trim().orEmpty()
            val id = r["navigationEndpoint"]["browseEndpoint"].str("browseId")
            when {
                id != null && id.startsWith("UC") -> { artistIds += id; artistNames += t }
                YEAR_RE.matches(t) -> year = t.toIntOrNull()
                t.equals("Single", true) || t.equals("Сингл", true) -> aType = AlbumType.SINGLE
                t.equals("EP", true) -> aType = AlbumType.EP
            }
        }
        val (small, big) = bestThumbs(o["thumbnail"]["musicThumbnailRenderer"]["thumbnail"]["thumbnails"])
        return FAlbum(bid, title, artistIds, artistNames, 0, year?.let { LocalDate.of(it, 1, 1) }, small, big, "$ORIGIN/browse/$bid", type = aType)
    }

    internal fun parseTwoRowAlbum(o: JsonObject): FAlbum? {
        val bid = o["navigationEndpoint"]["browseEndpoint"].str("browseId") ?: return null
        if (!bid.startsWith("MPREb_") && !bid.startsWith("OLAK5uy_")) return null
        val title = runsText(o["title"]).ifBlank { return null }
        val runs = o["subtitle"]["runs"].objects()
        val artistIds = mutableListOf<String>()
        val artistNames = mutableListOf<String>()
        var year: Int? = null
        var aType = AlbumType.ALBUM
        for (r in runs) {
            val t = r.str("text")?.trim().orEmpty()
            val id = r["navigationEndpoint"]["browseEndpoint"].str("browseId")
            when {
                id != null && id.startsWith("UC") -> { artistIds += id; artistNames += t }
                YEAR_RE.matches(t) -> year = t.toIntOrNull()
                t.equals("Single", true) || t.equals("Сингл", true) -> aType = AlbumType.SINGLE
                t.equals("EP", true) -> aType = AlbumType.EP
            }
        }
        if (artistNames.isEmpty()) {
            runs.mapNotNull { it.str("text")?.trim() }
                .firstOrNull { it.isNotEmpty() && it != "•" && it != "·" && !YEAR_RE.matches(it) && it.lowercase() !in setOf("album", "альбом", "single", "сингл", "ep") }
                ?.let { artistNames += it }
        }
        val (small, big) = bestThumbs(o["thumbnailRenderer"]["musicThumbnailRenderer"]["thumbnail"]["thumbnails"])
        return FAlbum(bid, title, artistIds, artistNames, 0, year?.let { LocalDate.of(it, 1, 1) }, small, big, "$ORIGIN/browse/$bid", type = aType)
    }

    internal fun parseResponsiveArtist(o: JsonObject): FArtist? {
        val bid = o["navigationEndpoint"]["browseEndpoint"].str("browseId") ?: return null
        if (!bid.startsWith("UC")) return null
        val cols = o["flexColumns"].objects().mapNotNull { it["musicResponsiveListItemFlexColumnRenderer"] as? JsonObject }
        val name = runsText(cols.getOrNull(0)?.get("text")).ifBlank { return null }
        val (small, big) = bestThumbs(o["thumbnail"]["musicThumbnailRenderer"]["thumbnail"]["thumbnails"])
        return FArtist(bid, name, small, big, "$ORIGIN/channel/$bid")
    }

    internal fun parseResponsivePlaylist(o: JsonObject): FPlaylist? {
        val bid = o["navigationEndpoint"]["browseEndpoint"].str("browseId") ?: return null
        val pid = bid.removePrefix("VL")
        if (pid.isBlank() || bid.startsWith("UC") || bid.startsWith("MPREb_")) return null
        val cols = o["flexColumns"].objects().mapNotNull { it["musicResponsiveListItemFlexColumnRenderer"] as? JsonObject }
        val title = runsText(cols.getOrNull(0)?.get("text")).ifBlank { return null }
        val sub = runsText(cols.getOrNull(1)?.get("text")).takeIf { it.isNotBlank() }
        val (small, big) = bestThumbs(o["thumbnail"]["musicThumbnailRenderer"]["thumbnail"]["thumbnails"])
        return FPlaylist(pid, title, sub, 0, small, big, "$ORIGIN/playlist?list=$pid")
    }

    internal fun parseTwoRowPlaylist(o: JsonObject): FPlaylist? {
        val bid = o["navigationEndpoint"]["browseEndpoint"].str("browseId") ?: return null
        val pid = bid.removePrefix("VL")
        if (pid.isBlank() || pid == "LM" || bid.startsWith("UC") || bid.startsWith("MPREb_")) return null
        val title = runsText(o["title"]).ifBlank { return null }
        val sub = runsText(o["subtitle"]).takeIf { it.isNotBlank() }
        val (small, big) = bestThumbs(o["thumbnailRenderer"]["musicThumbnailRenderer"]["thumbnail"]["thumbnails"])
        return FPlaylist(pid, title, sub, 0, small, big, "$ORIGIN/playlist?list=$pid")
    }

    private suspend fun pagedSearch(cacheKey: String, query: String, params: String, page: Int?): JsonElement? {
        val p = page ?: 0
        val res = if (p == 0) {
            searchRaw(query, params)
        } else {
            val tok = continuations["$cacheKey:$p"] ?: return null
            searchRaw(query, params, continuation = tok)
        }
        nextToken(res)?.let { continuations["$cacheKey:${p + 1}"] = it } ?: continuations.remove("$cacheKey:${p + 1}")
        return res
    }

    suspend fun searchTracks(q: String, page: Int?): List<FTrack> =
        pagedSearch("s:t:$q", q, PARAM_SONGS, page)?.let { el ->
            findAll(el, "musicResponsiveListItemRenderer").mapNotNull { parseResponsiveTrack(it) }.distinctBy { it.id }
        }.orEmpty()

    suspend fun searchAlbums(q: String, page: Int?): List<FAlbum> =
        pagedSearch("s:al:$q", q, PARAM_ALBUMS, page)?.let { el ->
            findAll(el, "musicResponsiveListItemRenderer").mapNotNull(::parseResponsiveAlbum).distinctBy { it.id }
        }.orEmpty()

    suspend fun searchArtists(q: String, page: Int?): List<FArtist> =
        pagedSearch("s:ar:$q", q, PARAM_ARTISTS, page)?.let { el ->
            findAll(el, "musicResponsiveListItemRenderer").mapNotNull(::parseResponsiveArtist).distinctBy { it.id }
        }.orEmpty()

    suspend fun searchPlaylists(q: String, page: Int?): List<FPlaylist> =
        pagedSearch("s:pl:$q", q, PARAM_PLAYLISTS, page)?.let { el ->
            findAll(el, "musicResponsiveListItemRenderer").mapNotNull(::parseResponsivePlaylist).distinctBy { it.id }
        }.orEmpty()

    suspend fun charts(): List<FTrack> {
        val res = browse("FEmusic_charts")
        val tracks = findAll(res, "musicResponsiveListItemRenderer").mapNotNull { parseResponsiveTrack(it) }.distinctBy { it.id }
        if (tracks.isNotEmpty()) return tracks
        return findAll(res, "musicTwoRowItemRenderer").mapNotNull { o ->
            val vid = o["navigationEndpoint"]["watchEndpoint"].str("videoId") ?: return@mapNotNull null
            val title = runsText(o["title"]).ifBlank { return@mapNotNull null }
            val sub = runsText(o["subtitle"]).substringBefore("•").trim().ifBlank { "YouTube Music" }
            val (small, big) = bestThumbs(o["thumbnailRenderer"]["musicThumbnailRenderer"]["thumbnail"]["thumbnails"])
            FTrack(
                id = vid, title = title, artistIds = emptyList(), artistNames = listOf(sub), durationMs = 0L,
                sources = listOf(source("opus-160", "ytm:$vid", Extension.OPUS, Bitrate.B_160), source("m4a-128", "ytm:$vid", Extension.M4A, Bitrate.B_128)),
                mediaId = MediaId.build(this.id, vid), smallCoverUrl = small, bigCoverUrl = big, serviceUrl = "$ORIGIN/watch?v=$vid",
            )
        }.distinctBy { it.id }
    }

    suspend fun newReleases(): List<FAlbum> {
        val res = browse("FEmusic_new_releases_albums")
        val albums = findAll(res, "musicTwoRowItemRenderer").mapNotNull(::parseTwoRowAlbum).distinctBy { it.id }
        if (albums.isNotEmpty()) return albums
        return findAll(browse("FEmusic_explore"), "musicTwoRowItemRenderer").mapNotNull(::parseTwoRowAlbum).distinctBy { it.id }
    }

    private suspend fun pagedBrowse(browseId: String, page: Int?): JsonElement? {
        val p = page ?: 0
        val res = if (p == 0) browse(browseId) else {
            val tok = continuations["b:$browseId:$p"] ?: return null
            browse(browseId, continuation = tok)
        }
        nextToken(res)?.let { continuations["b:$browseId:${p + 1}"] = it } ?: continuations.remove("b:$browseId:${p + 1}")
        return res
    }

    suspend fun myTracks(page: Int?): List<FTrack> =
        pagedBrowse("FEmusic_liked_videos", page)?.let { el ->
            findAll(el, "musicResponsiveListItemRenderer").mapNotNull { parseResponsiveTrack(it) }.distinctBy { it.id }
        }.orEmpty()

    suspend fun myPlaylists(page: Int?): List<FPlaylist> =
        pagedBrowse("FEmusic_liked_playlists", page)?.let { el ->
            (findAll(el, "musicTwoRowItemRenderer").mapNotNull(::parseTwoRowPlaylist) +
                findAll(el, "musicResponsiveListItemRenderer").mapNotNull(::parseResponsivePlaylist)).distinctBy { it.id }
        }.orEmpty()

    suspend fun myAlbums(page: Int?): List<FAlbum> =
        pagedBrowse("FEmusic_liked_albums", page)?.let { el ->
            (findAll(el, "musicTwoRowItemRenderer").mapNotNull(::parseTwoRowAlbum) +
                findAll(el, "musicResponsiveListItemRenderer").mapNotNull(::parseResponsiveAlbum)).distinctBy { it.id }
        }.orEmpty()

    suspend fun myArtists(): List<FArtist> =
        findAll(browse("FEmusic_library_corpus_track_artists"), "musicResponsiveListItemRenderer").mapNotNull(::parseResponsiveArtist).distinctBy { it.id }

    suspend fun history(): List<FTrack> =
        findAll(browse("FEmusic_history"), "musicResponsiveListItemRenderer").mapNotNull { parseResponsiveTrack(it) }.distinctBy { it.id }

    suspend fun getTrack(videoId: String): FTrack {
        val body = buildJsonObject {
            put("context", webContext())
            put("videoId", videoId)
            put("playlistId", "RDAMVM$videoId")
        }
        val res = postApi("next", body)
        findAll(res, "playlistPanelVideoRenderer").firstOrNull { it.str("videoId") == videoId }?.let {
            parsePanelTrack(it)?.let { t -> return t }
        }
        val pBody = buildJsonObject { put("context", webContext()); put("videoId", videoId) }
        val vd = postApi("player", pBody)["videoDetails"] as? JsonObject ?: error("Трек $videoId недоступен")
        val (small, big) = bestThumbs(vd["thumbnail"]["thumbnails"])
        return FTrack(
            id = videoId,
            title = vd.str("title") ?: videoId,
            artistIds = listOfNotNull(vd.str("channelId")),
            artistNames = listOf(vd.str("author") ?: "YouTube Music"),
            durationMs = (vd.str("lengthSeconds")?.toLongOrNull() ?: 0L) * 1000L,
            sources = listOf(source("opus-160", "ytm:$videoId", Extension.OPUS, Bitrate.B_160), source("m4a-128", "ytm:$videoId", Extension.M4A, Bitrate.B_128)),
            mediaId = MediaId.build(this.id, videoId),
            smallCoverUrl = small,
            bigCoverUrl = big,
            serviceUrl = "$ORIGIN/watch?v=$videoId",
        )
    }

    suspend fun albumWithTracks(browseId: String): Pair<FAlbum, List<FTrack>> {
        val res = browse(browseId)
        val header = findAll(res, "musicResponsiveHeaderRenderer").firstOrNull()
            ?: findAll(res, "musicDetailHeaderRenderer").firstOrNull()
        val title = runsText(header?.get("title")).ifBlank { "Альбом" }
        val thumbs = bestThumbs(header?.get("thumbnail")?.get("musicThumbnailRenderer")?.get("thumbnail")?.get("thumbnails")
            ?: header?.get("thumbnail")?.get("croppedSquareThumbnailRenderer")?.get("thumbnail")?.get("thumbnails"))
        val artistRuns = header?.get("straplineTextOne")?.get("runs").objects().ifEmpty { header?.get("subtitle")?.get("runs").objects() }
        val artistIds = mutableListOf<String>()
        val artistNames = mutableListOf<String>()
        for (r in artistRuns) {
            val bid = r["navigationEndpoint"]["browseEndpoint"].str("browseId")
            val t = r.str("text")?.trim().orEmpty()
            if (bid != null && bid.startsWith("UC")) { artistIds += bid; artistNames += t }
        }
        val year = header?.get("subtitle")?.get("runs").objects().mapNotNull { it.str("text")?.trim() }.firstOrNull { YEAR_RE.matches(it) }?.toIntOrNull()
        val tracks = findAll(res, "musicResponsiveListItemRenderer").mapNotNull {
            parseResponsiveTrack(it, fallbackAlbumId = browseId, fallbackAlbumName = title, fallbackThumbs = thumbs)
        }
        val album = FAlbum(
            browseId, title, artistIds, artistNames, tracks.size, year?.let { LocalDate.of(it, 1, 1) },
            thumbs.first, thumbs.second, "$ORIGIN/browse/$browseId",
        )
        return album to tracks
    }

    suspend fun playlistInfo(listId: String): FPlaylist {
        val bid = if (listId.startsWith("VL")) listId else "VL$listId"
        val res = browse(bid)
        val header = findAll(res, "musicResponsiveHeaderRenderer").firstOrNull()
            ?: findAll(res, "musicDetailHeaderRenderer").firstOrNull()
            ?: findAll(res, "musicEditablePlaylistDetailHeaderRenderer").firstOrNull()?.get("header")?.let {
                (it["musicResponsiveHeaderRenderer"] ?: it["musicDetailHeaderRenderer"]) as? JsonObject
            }
        val title = runsText(header?.get("title")).ifBlank { "Плейлист" }
        val sub = runsText(header?.get("straplineTextOne")).ifBlank { runsText(header?.get("subtitle")) }.takeIf { it.isNotBlank() }
        val thumbs = bestThumbs(header?.get("thumbnail")?.get("musicThumbnailRenderer")?.get("thumbnail")?.get("thumbnails")
            ?: header?.get("thumbnail")?.get("croppedSquareThumbnailRenderer")?.get("thumbnail")?.get("thumbnails"))
        val pid = bid.removePrefix("VL")
        return FPlaylist(pid, title, sub, 0, thumbs.first, thumbs.second, "$ORIGIN/playlist?list=$pid")
    }

    suspend fun playlistTracks(listId: String, page: Int?): List<FTrack> {
        val bid = if (listId.startsWith("VL")) listId else "VL$listId"
        return pagedBrowse(bid, page)?.let { el ->
            findAll(el, "musicResponsiveListItemRenderer").mapNotNull { parseResponsiveTrack(it) }.distinctBy { it.id }
        }.orEmpty()
    }

    suspend fun artistInfo(channelId: String): FArtist {
        val res = browse(channelId)
        val header = findAll(res, "musicImmersiveHeaderRenderer").firstOrNull()
            ?: findAll(res, "musicVisualHeaderRenderer").firstOrNull()
            ?: findAll(res, "musicHeaderRenderer").firstOrNull()
        val name = runsText(header?.get("title")).ifBlank { "Исполнитель" }
        val thumbs = bestThumbs(header?.get("thumbnail")?.get("musicThumbnailRenderer")?.get("thumbnail")?.get("thumbnails")
            ?: header?.get("foregroundThumbnail")?.get("musicThumbnailRenderer")?.get("thumbnail")?.get("thumbnails"))
        return FArtist(channelId, name, thumbs.first, thumbs.second, "$ORIGIN/channel/$channelId")
    }

    suspend fun artistPopular(channelId: String): List<FTrack> =
        findAll(browse(channelId), "musicResponsiveListItemRenderer").mapNotNull { parseResponsiveTrack(it) }.distinctBy { it.id }

    suspend fun artistAlbums(channelId: String): List<FAlbum> =
        findAll(browse(channelId), "musicTwoRowItemRenderer").mapNotNull(::parseTwoRowAlbum).distinctBy { it.id }

    suspend fun radioTracks(videoId: String): List<FTrack> {
        val body = buildJsonObject {
            put("context", webContext())
            put("videoId", videoId)
            put("playlistId", "RDAMVM$videoId")
            put("isAudioOnly", true)
        }
        return findAll(postApi("next", body), "playlistPanelVideoRenderer").mapNotNull(::parsePanelTrack).distinctBy { it.id }
    }

    suspend fun likeTrack(videoId: String, like: Boolean) {
        val body = buildJsonObject {
            put("context", webContext())
            putJsonObject("target") { put("videoId", videoId) }
        }
        postApi(if (like) "like/like" else "like/removelike", body)
    }

    suspend fun dislikeTrack(videoId: String, on: Boolean) {
        if (!loginResolver.isLogged) return
        val body = buildJsonObject {
            put("context", webContext())
            putJsonObject("target") { put("videoId", videoId) }
        }
        postApi(if (on) "like/dislike" else "like/removelike", body)
    }

    override fun hasLyrics(track: FTrack): Boolean = true

    override suspend fun getLyrics(track: FTrack): Lyrics {
        val next = postApi("next", buildJsonObject { put("context", webContext()); put("videoId", track.id) })
        val tabBrowseId = findAll(next, "tabRenderer")
            .mapNotNull { it["endpoint"]["browseEndpoint"].str("browseId") }
            .firstOrNull { it.startsWith("MPLYt_") } ?: error(messages.trackHasNoLyrics)
        val page = browse(tabBrowseId)
        val text = findAll(page, "musicDescriptionShelfRenderer").firstOrNull()?.get("description")?.let(::runsText)?.takeIf { it.isNotBlank() }
            ?: error(messages.trackHasNoLyrics)
        return Lyrics(text)
    }

    override suspend fun getTracksByMediaIds(mediaIds: List<String>): List<FTrack> = coroutineScope {
        mediaIds.map { MediaId.getIds(it).first() }.map { id ->
            async(Dispatchers.IO) { runCatching { getTrack(id) }.getOrNull() }
        }.awaitAll().filterNotNull()
    }

    // 1) прямой поток /youtubei/v1/player (IOS / ANDROID_VR / WEB_REMIX), 2) локальный yt-dlp (если установлен), 3) мост через площадки Melos.
    override suspend fun resolveSourceForUrl(track: FTrack, source: Source): Source {
        DownloadIndex.get(track.mediaId)?.let { e ->
            val f = File(e.path)
            if (f.isFile) {
                val ext = Extension.entries.firstOrNull { it.value.equals(f.extension, true) } ?: Extension.MP3
                return Source(source.id, f.toPath().toUri().toString(), ext.value, ext, Container.PROGRESSIVE, Bitrate.B_320, QualityTier.HIGH_QUALITY)
            }
        }
        resolveDirectPlayer(track.id)?.let { return it.copyWithId(source.id) }
        resolveViaYtDlp(track.id)?.let { return it.copyWithId(source.id) }
        return resolveViaMelosBridge(track, source)
    }

    private fun Source.copyWithId(newId: String) = Source(newId, url, tag, extension, container, bitrate, qualityTier)

    private suspend fun resolveDirectPlayer(videoId: String): Source? {
        data class ClientSpec(val name: String, val version: String, val ua: String, val clientId: String, val extra: Map<String, String> = emptyMap())
        val clients = listOf(
            ClientSpec("ANDROID_VR", "1.61.48", "com.google.android.apps.youtube.vr.oculus/1.61.48 (Linux; U; Android 12L; eureka-user Build/SQ3A.220605.009.A1) gzip", "28", mapOf("osName" to "Android", "osVersion" to "12L", "androidSdkVersion" to "32")),
            ClientSpec("IOS", "20.10.4", "com.google.ios.youtube/20.10.4 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)", "5", mapOf("deviceMake" to "Apple", "deviceModel" to "iPhone16,2", "osName" to "iPhone", "osVersion" to "18.3.2.22D82")),
            ClientSpec("WEB_REMIX", WEB_VER, WEB_UA, "67"),
        )
        val maxKbps = Player.quality.value.maxKbps
        for (c in clients) {
            val res = runCatching {
                val body = buildJsonObject {
                    putJsonObject("context") {
                        putJsonObject("client") {
                            put("clientName", c.name)
                            put("clientVersion", c.version)
                            put("hl", "ru")
                            put("gl", "US")
                            c.extra.forEach { (k, v) -> if (k == "androidSdkVersion") put(k, v.toInt()) else put(k, v) }
                        }
                    }
                    put("videoId", videoId)
                    put("contentCheckOk", true)
                    put("racyCheckOk", true)
                }
                val req = NetworkRequest.Builder("$API/player", "POST").apply {
                    addParameter("prettyPrint", "false")
                    addHeader("User-Agent", c.ua)
                    addHeader("X-Youtube-Client-Name", c.clientId)
                    addHeader("X-Youtube-Client-Version", c.version)
                    addHeader("Origin", ORIGIN)
                    body(body.toString(), NetworkRequest.APPLICATION_JSON)
                }.build()
                val resp = network.execute(req, ResponseConverters.asString())
                if (!resp.isSuccessful) return@runCatching null
                json.parseToJsonElement(resp.result)
            }.getOrNull() ?: continue

            val sd = res["streamingData"] ?: continue
            val audioFormats = sd["adaptiveFormats"].objects().filter { f ->
                val mime = f.str("mimeType").orEmpty()
                mime.startsWith("audio/") && !f.str("url").isNullOrBlank()
            }
            if (audioFormats.isNotEmpty()) {
                val best = audioFormats
                    .sortedWith(
                        compareBy<JsonObject> { if (((it.int("bitrate") ?: 0) / 1000) <= maxKbps) 0 else 1 }
                            .thenByDescending { it.int("bitrate") ?: 0 }
                    ).first()
                val url = best.str("url")!!
                val mime = best.str("mimeType").orEmpty()
                val ext = when {
                    "mp4" in mime || "aac" in mime -> Extension.M4A
                    "opus" in mime || "webm" in mime -> Extension.OPUS
                    else -> Extension.MP3
                }
                val kbps = ((best.int("bitrate") ?: 128_000) / 1000).coerceAtLeast(64)
                return source("ytm-direct", url, ext, bitrateOf(kbps), Container.PROGRESSIVE)
            }
            sd.str("hlsManifestUrl")?.takeIf { it.isNotBlank() }?.let { hls ->
                return source("ytm-hls", hls, Extension.M4A, Bitrate.B_128, Container.HLS)
            }
        }
        return null
    }

    private suspend fun resolveViaYtDlp(videoId: String): Source? = withContext(Dispatchers.IO) {
        val bins = listOf("/opt/homebrew/bin/yt-dlp", "/usr/local/bin/yt-dlp", "yt-dlp")
        val bin = bins.firstOrNull { p -> p == "yt-dlp" || File(p).canExecute() } ?: return@withContext null
        runCatching {
            val proc = ProcessBuilder(bin, "-f", "bestaudio[ext=m4a]/bestaudio", "-g", "--no-playlist", "--no-warnings", "$ORIGIN/watch?v=$videoId")
                .redirectErrorStream(false).start()
            val out = proc.inputStream.bufferedReader().readText().trim().lineSequence().firstOrNull { it.startsWith("http") }
            if (!proc.waitFor(12, TimeUnit.SECONDS)) { proc.destroyForcibly(); return@runCatching null }
            out?.let { url ->
                val ext = if ("mime=audio%2Fmp4" in url) Extension.M4A else Extension.OPUS
                source("yt-dlp", url, ext, Bitrate.B_160, Container.PROGRESSIVE)
            }
        }.getOrNull()
    }

    private suspend fun resolveViaMelosBridge(track: FTrack, source: Source): Source {
        val query = listOfNotNull(track.artists.takeIf { it.isNotBlank() && it != "YouTube Music" }, track.title).joinToString(" ")
        val backends = Services.all.value.filter { it.id in AUDIO_BACKENDS }
        val candidates = coroutineScope {
            backends.map { svc ->
                async(Dispatchers.IO) {
                    runCatching {
                        val r = svc.murglar.nodeResolver
                        val root = r.getRootNodes(true).firstOrNull { it.nodeParameters.isSearchable && it.nodeParameters.contentNodeType == NodeType.TRACK }
                            ?: return@runCatching emptyList<BaseTrack>()
                        val sn = r.specifySearchableNode(root, query)
                        r.getNodeContent(sn.nodePath, 0).filterIsInstance<BaseTrack>()
                    }.onFailure { Log.w("Ytm", "bridge ${svc.id}: ${it.message}") }.getOrDefault(emptyList())
                }
            }.awaitAll().flatten()
        }
        if (candidates.isEmpty()) error("Не удалось получить аудиопоток YouTube Music для «${track.title}»")
        val ref = Reference.Ref(track.artistNames, track.title, track.durationMs, rank = 0, source = "ytm")
        val matched = TrackMatch.group(query, candidates, listOf(ref)).firstOrNull()?.best?.track ?: candidates.first()
        val (resolvedUrl, extStr) = Player.resolveWithExt(matched)
        val ext = Extension.entries.firstOrNull { it.value.equals(extStr, true) } ?: Extension.MP3
        return Source(source.id, resolvedUrl, ext.value, ext, Container.PROGRESSIVE, Bitrate.B_320, QualityTier.HIGH_QUALITY)
    }

    inner class YtmLoginResolver : LoginResolver {
        private val kSapisid = "auth.sapisid"
        private val kName = "auth.name"
        private val kCookie = "auth.cookie"

        val sapisid: String?
            get() = preferences.getString<String?>(kSapisid, null)?.takeIf { it.isNotBlank() }
                ?: COOKIE_DOMAINS.firstNotNullOfOrNull { d -> SESSION_COOKIES.firstNotNullOfOrNull { HttpNetwork.getCookie(d, it)?.value } }

        val manualCookie: String?
            get() = preferences.getString<String?>(kCookie, null)?.takeIf { it.isNotBlank() }

        override val isLogged: Boolean get() = !sapisid.isNullOrBlank()
        override val loginInfo: String get() = if (isLogged) preferences.getString(kName, "").ifBlank { "Google" } else ""

        override val webLoginVariants = listOf(WebLoginVariant("web") { "Войти через Google" })

        override val credentialsLoginVariants = listOf(
            CredentialsLoginVariant("cookie", { "Cookie" }, listOf(
                CredentialsLoginVariant.Credential("cookie", { "Строка Cookie из music.youtube.com (с SAPISID)" }, secure = true),
            )),
        )

        private fun findWebSapisid(): String? =
            COOKIE_DOMAINS.firstNotNullOfOrNull { d -> SESSION_COOKIES.firstNotNullOfOrNull { EmbeddedWebView.webCookie(d, it) } }

        override suspend fun webLogin(loginVariantId: String, webViewProvider: WebViewProvider): Boolean {
            val embedded = webViewProvider as? EmbeddedWebView
            embedded?.finishWhen = { findWebSapisid() != null }
            val startUrl = "https://accounts.google.com/ServiceLogin?service=youtube&continue=https%3A%2F%2Fmusic.youtube.com%2F"
            val done = try {
                webViewProvider.startWebView(true, null, startUrl, COOKIE_DOMAINS, object : WebViewProvider.UrlLoadPolicyResolver {
                    override fun resolveUrlLoadPolicy(url: String) =
                        if (url.startsWith(ORIGIN) && findWebSapisid() != null) WebViewProvider.UrlLoadPolicy.ALLOW_LOAD_AND_FINISH
                        else WebViewProvider.UrlLoadPolicy.ALLOW_LOAD
                    override fun resolveResourceLoadPolicy(url: String) = WebViewProvider.UrlLoadPolicy.ALLOW_LOAD
                })
            } finally {
                embedded?.finishWhen = null
            }
            if (!done) return false
            val sid = findWebSapisid()
                ?: COOKIE_DOMAINS.firstNotNullOfOrNull { d -> SESSION_COOKIES.firstNotNullOfOrNull { HttpNetwork.getCookie(d, it)?.value } }
                ?: return false
            preferences.setString(kSapisid, sid)
            preferences.remove(kCookie)
            fetchAccountName()
            return true
        }

        override suspend fun credentialsLogin(loginVariantId: String, args: Map<String, String>): CredentialLoginStep {
            val raw = args["cookie"]?.trim().orEmpty()
            require(raw.isNotEmpty()) { "Вставьте строку Cookie" }
            val pairs = raw.split(';').mapNotNull { part ->
                val idx = part.indexOf('=')
                if (idx <= 0) null else part.substring(0, idx).trim() to part.substring(idx + 1).trim()
            }.toMap()
            val sid = pairs["SAPISID"] ?: pairs["__Secure-3PAPISID"] ?: error("В Cookie не найден SAPISID")
            pairs.forEach { (k, v) ->
                HttpNetwork.addCookie(HttpCookie(k, v).apply { domain = ".youtube.com"; path = "/"; secure = true })
            }
            preferences.setString(kSapisid, sid)
            preferences.setString(kCookie, raw)
            fetchAccountName()
            return SuccessfulLogin
        }

        private suspend fun fetchAccountName() {
            val name = runCatching {
                val res = postApi("account/account_menu", buildJsonObject { put("context", webContext()) })
                findAll(res, "activeAccountHeaderRenderer").firstOrNull()?.let { runsText(it["accountName"]) }
            }.getOrNull()?.takeIf { it.isNotBlank() } ?: "YouTube Music"
            preferences.setString(kName, name)
        }

        override fun logout() {
            listOf(kSapisid, kName, kCookie).forEach(preferences::remove)
            HttpNetwork.clearCookiesForDomains("youtube.com", "music.youtube.com")
        }
    }
}
