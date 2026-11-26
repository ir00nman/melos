package melos.builtin.spotify

import com.badmanners.murglar.lib.core.log.LoggerMiddleware
import com.badmanners.murglar.lib.core.login.CredentialLoginStep
import com.badmanners.murglar.lib.core.login.CredentialsLoginVariant
import com.badmanners.murglar.lib.core.login.LoginResolver
import com.badmanners.murglar.lib.core.login.SuccessfulLogin
import com.badmanners.murglar.lib.core.login.WebLoginVariant
import com.badmanners.murglar.lib.core.model.album.AlbumType
import com.badmanners.murglar.lib.core.model.node.NodeType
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
import com.badmanners.murglar.lib.core.preference.Preference
import com.badmanners.murglar.lib.core.preference.PreferenceMiddleware
import com.badmanners.murglar.lib.core.service.BaseMurglar
import com.badmanners.murglar.lib.core.utils.MediaId
import com.badmanners.murglar.lib.core.webview.WebViewProvider
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import melos.builtin.BuiltinMessages
import melos.builtin.FAlbum
import melos.builtin.FArtist
import melos.builtin.FPlaylist
import melos.builtin.FTrack
import melos.builtin.bool
import melos.builtin.builtinMessages
import melos.builtin.get
import melos.builtin.getJson
import melos.builtin.int
import melos.builtin.long
import melos.builtin.objects
import melos.builtin.source
import melos.builtin.str
import melos.download.DownloadIndex
import melos.host.EmbeddedWebView
import melos.host.Log
import melos.host.Services
import melos.library.Library
import melos.player.Player
import melos.search.Reference
import melos.search.TrackMatch
import org.threeten.bp.LocalDate
import java.io.File
import java.net.URLDecoder
import java.net.URLEncoder
import java.security.MessageDigest
import java.security.SecureRandom
import java.util.Base64

// Spotify через официальный Web API (OAuth 2.0 PKCE); первичная регистрация приложения и вход проходят прямо в окне Chromium.
class SpotifyMurglar(
    id: String,
    preferences: PreferenceMiddleware,
    network: NetworkMiddleware,
    notifications: NotificationMiddleware,
    logger: LoggerMiddleware,
) : BaseMurglar<FTrack, BuiltinMessages>(id, MESSAGES, preferences, network, notifications, logger) {

    companion object {
        private val MESSAGES = builtinMessages("Spotify", "Spotify")
        private const val API = "https://api.spotify.com/v1"
        private const val ACCOUNTS = "https://accounts.spotify.com"
        private const val DASHBOARD_CREATE = "https://developer.spotify.com/dashboard/create"
        const val CALLBACK_PORT = 4304
        const val REDIRECT_URI = "http://127.0.0.1:$CALLBACK_PORT/callback"
        private const val SCOPES =
            "user-read-private user-library-read user-library-modify playlist-read-private playlist-read-collaborative user-follow-read user-follow-modify user-top-read user-read-recently-played"

        const val PAGE = 50
        const val SEARCH_PAGE = 10   // в Development Mode лимит /v1/search ограничен 10 элементами на страницу
        private val AUDIO_BACKENDS = setOf("ynd", "vk", "sc")

        private const val K_CLIENT_ID = "spotify.client_id"
        private const val K_CLIENT_SECRET = "spotify.client_secret"

        private val DASHBOARD_APP_REGEX =
            Regex("""^https://developer\.spotify\.com/dashboard/([0-9a-f]{32})/?$""", RegexOption.IGNORE_CASE)

        internal fun extractDashboardClientId(url: String): String? =
            DASHBOARD_APP_REGEX.find(url.substringBefore('?').substringBefore('#'))?.groupValues?.get(1)
        private val WEB_URL_REGEX =
            Regex("""https?://open\.spotify\.com/(?:intl-[a-zA-Z-]+/)?(?:embed/)?(track|album|playlist|artist)/([A-Za-z0-9]+)""")
        private val URI_REGEX =
            Regex("""^spotify:(track|album|playlist|artist):([A-Za-z0-9]+)$""")

        // Помощник внутри окна Chromium: автозаполняет форму создания приложения Spotify и ведёт до получения токена без копирования ключей.
        private val SPOTIFY_HELPER_JS = """
            (function() {
              const REDIRECT = '$REDIRECT_URI';
              function setReactVal(el, val) {
                if (!el) return false;
                const proto = el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
                const setter = Object.getOwnPropertyDescriptor(proto, 'value')?.set;
                if (setter) setter.call(el, val); else el.value = val;
                el.dispatchEvent(new Event('input', { bubbles: true }));
                el.dispatchEvent(new Event('change', { bubbles: true }));
                return true;
              }
              function fillRedirect() {
                const inputs = [...document.querySelectorAll('input:not([type="checkbox"]):not([type="radio"]):not([type="hidden"])')];
                const redir = inputs.find(i => /redirect|callback|uri/i.test((i.name||'')+(i.id||'')+(i.placeholder||'')) && !/website/i.test((i.name||'')+(i.id||'')))
                  || inputs.find(i => /http/i.test(i.placeholder||'') && !/website/i.test((i.name||'')+(i.id||'')));
                if (redir) {
                  setReactVal(redir, REDIRECT);
                  setTimeout(() => {
                    const addBtn = [...document.querySelectorAll('button')].find(b => /^(add|добавить)$/i.test((b.textContent||'').trim()));
                    if (addBtn) addBtn.click();
                  }, 90);
                  return true;
                }
                return false;
              }
              function fillCreateForm() {
                const inputs = [...document.querySelectorAll('input:not([type="checkbox"]):not([type="radio"]):not([type="hidden"])')];
                const nameIn = inputs.find(i => /name/i.test((i.name||'')+(i.id||''))) || inputs[0];
                if (nameIn && !nameIn.value) setReactVal(nameIn, 'Melos');
                const descIn = document.querySelector('textarea') || inputs.find(i => /desc/i.test((i.name||'')+(i.id||'')));
                if (descIn && !descIn.value) setReactVal(descIn, 'Melos music player');
                fillRedirect();
                setTimeout(() => {
                  const boxes = [...document.querySelectorAll('input[type="checkbox"]')];
                  for (const cb of boxes) {
                    const lbl = (cb.closest('label')?.textContent || cb.parentElement?.textContent || '');
                    if (/web\s*api/i.test(lbl) && !cb.checked) cb.click();
                  }
                  const saveBtn = [...document.querySelectorAll('button[type="submit"], button')].find(b => /^(save|create|сохранить|создать)$/i.test((b.textContent||'').trim()));
                  if (saveBtn) saveBtn.scrollIntoView({ behavior: 'smooth', block: 'center' });
                  const hint = document.getElementById('melos-sp-hint');
                  if (hint) hint.innerHTML = '<b>Шаг 1/2 · Готово!</b> Отметьте согласие внизу и нажмите <b>Save</b>';
                }, 180);
              }
              function copyUri(btn) {
                if (navigator.clipboard) navigator.clipboard.writeText(REDIRECT).catch(() => {});
                if (btn) { const old = btn.textContent; btn.textContent = 'Скопировано'; setTimeout(() => { btn.textContent = old; }, 1400); }
              }
              function ensureBar() {
                const host = location.hostname;
                if (host !== 'developer.spotify.com' && host !== 'accounts.spotify.com') return;
                let bar = document.getElementById('melos-sp-bar');
                const path = location.pathname;
                let html = '';
                if (host === 'developer.spotify.com') {
                  if (path.startsWith('/dashboard/create')) {
                    html = '<span id="melos-sp-hint"><b>Шаг 1/2:</b> нажмите «Автозаполнить», отметьте согласие внизу и нажмите <b>Save</b></span>' +
                      '<div style="display:flex;gap:6px;flex-shrink:0">' +
                      '<button id="melos-fill" style="background:#1DB954;color:#000;border:0;border-radius:999px;padding:6px 12px;font-weight:700;cursor:pointer">Автозаполнить</button>' +
                      '<button id="melos-copy" style="background:#2a2a2a;color:#eee;border:1px solid #444;border-radius:999px;padding:6px 10px;font-weight:600;cursor:pointer">URI</button></div>';
                  } else if (/^\/dashboard\/[0-9a-f]{32}\/settings/i.test(path)) {
                    html = '<span><b>Melos:</b> добавьте Redirect URI и нажмите <b>Save</b> внизу страницы</span>' +
                      '<div style="display:flex;gap:6px;flex-shrink:0">' +
                      '<button id="melos-redir" style="background:#1DB954;color:#000;border:0;border-radius:999px;padding:6px 12px;font-weight:700;cursor:pointer">Добавить URI</button>' +
                      '<button id="melos-copy" style="background:#2a2a2a;color:#eee;border:1px solid #444;border-radius:999px;padding:6px 10px;font-weight:600;cursor:pointer">URI</button></div>';
                  } else if (path === '/dashboard' || path === '/dashboard/' || path === '/' || path === '') {
                    html = '<span><b>Шаг 1/2:</b> выберите приложение ниже или нажмите «Создать»</span>' +
                      '<button id="melos-go-create" style="background:#1DB954;color:#000;border:0;border-radius:999px;padding:6px 12px;font-weight:700;cursor:pointer;flex-shrink:0">Создать</button>';
                  }
                } else if (host === 'accounts.spotify.com') {
                  const txt = document.body?.innerText || '';
                  if (/invalid[_\s]+redirect[_\s]+uri|INVALID_CLIENT/i.test(txt)) {
                    html = '<span><b>Melos:</b> у этого приложения не добавлен Redirect URI Melos</span>' +
                      '<div style="display:flex;gap:6px;flex-shrink:0">' +
                      '<button id="melos-fix-uri" style="background:#1DB954;color:#000;border:0;border-radius:999px;padding:6px 12px;font-weight:700;cursor:pointer">Исправить</button>' +
                      '<button id="melos-new-app" style="background:#2a2a2a;color:#eee;border:1px solid #444;border-radius:999px;padding:6px 10px;font-weight:600;cursor:pointer">Новое</button></div>';
                  } else if (path.includes('/authorize')) {
                    html = '<span><b>Шаг 2/2:</b> нажмите <b>Agree</b> внизу — окно закроется само</span>';
                  }
                }
                if (!html) { if (bar) { bar.remove(); if (document.body) document.body.style.paddingTop = ''; } return; }
                if (!bar && document.body) {
                  bar = document.createElement('div');
                  bar.id = 'melos-sp-bar';
                  bar.style.cssText = 'position:fixed;top:0;left:0;right:0;z-index:2147483647;background:#121212;color:#f5f5f5;border-bottom:2px solid #1DB954;padding:9px 14px;font:13px/1.35 -apple-system,BlinkMacSystemFont,sans-serif;display:flex;align-items:center;justify-content:space-between;gap:10px;box-shadow:0 4px 16px rgba(0,0,0,.45)';
                  document.body.appendChild(bar);
                }
                if (bar && bar.dataset.lastHtml !== html) {
                  bar.innerHTML = html;
                  bar.dataset.lastHtml = html;
                  document.body.style.paddingTop = '56px';
                  document.getElementById('melos-fill')?.addEventListener('click', fillCreateForm);
                  document.getElementById('melos-redir')?.addEventListener('click', fillRedirect);
                  document.getElementById('melos-copy')?.addEventListener('click', (e) => copyUri(e.currentTarget));
                  document.getElementById('melos-go-create')?.addEventListener('click', () => { location.href = '/dashboard/create'; });
                  document.getElementById('melos-fix-uri')?.addEventListener('click', () => {
                    const cid = new URLSearchParams(location.search).get('client_id');
                    location.href = cid ? ('https://developer.spotify.com/dashboard/' + cid + '/settings') : 'https://developer.spotify.com/dashboard/create';
                  });
                  document.getElementById('melos-new-app')?.addEventListener('click', () => { location.href = 'https://developer.spotify.com/dashboard/create'; });
                }
              }
              setInterval(ensureBar, 450);
              window.addEventListener('DOMContentLoaded', ensureBar);
            })();
        """.trimIndent()

        fun parseSpotifyUrl(raw: String): Pair<String, String>? {
            val s = raw.trim()
            URI_REGEX.find(s)?.let { return it.groupValues[1] to it.groupValues[2] }
            WEB_URL_REGEX.find(s)?.let { return it.groupValues[1] to it.groupValues[2] }
            return null
        }

        fun parseSpotifyDate(s: String?): LocalDate? {
            if (s.isNullOrBlank()) return null
            return runCatching {
                when {
                    s.length >= 10 -> LocalDate.parse(s.take(10))
                    s.length == 7 && s[4] == '-' -> LocalDate.of(s.substring(0, 4).toInt(), s.substring(5, 7).toInt(), 1)
                    s.length == 4 -> LocalDate.of(s.toInt(), 1, 1)
                    else -> null
                }
            }.getOrNull()
        }
    }

    val clientId: String
        get() = preferences.getString<String?>(K_CLIENT_ID, null)?.trim()?.takeIf { it.isNotEmpty() }
            ?: System.getenv("SPOTIFY_CLIENT_ID")?.trim().orEmpty()

    fun setClientId(id: String) = preferences.setString(K_CLIENT_ID, id.trim())
    fun resetClientId() = preferences.remove(K_CLIENT_ID)

    override val loginResolver = SpotifyLoginResolver()
    override val nodeResolver = SpotifyNodeResolver(this, messages)

    val isUserLogged: Boolean get() = loginResolver.isUserMode

    override val possibleFormats = listOf(
        SourceFormat(Extension.MP3, Bitrate.B_320, QualityTier.HIGH_QUALITY, AVAILABLE),
    )

    override val murglarPreferences: List<Preference> = emptyList()

    private val tokenMutex = Mutex()

    private suspend fun ensureToken(forceRefresh: Boolean = false): String = tokenMutex.withLock {
        val cur = loginResolver.token
        if (!forceRefresh && !cur.isNullOrEmpty() && !loginResolver.expired) return@withLock cur
        if (loginResolver.refresh()) return@withLock loginResolver.token ?: error("Нужен вход в Spotify")
        if (!forceRefresh && !cur.isNullOrEmpty()) return@withLock cur
        error("Сессия Spotify истекла — войдите заново")
    }

    private suspend fun api(path: String, params: Map<String, Any?> = emptyMap(), method: String = "GET", bodyJson: String? = null): JsonElement {
        suspend fun call(tok: String): NetworkRequest {
            val url = if (path.startsWith("http")) path else API + path
            return NetworkRequest.Builder(url, method).apply {
                params.forEach { (k, v) -> if (v != null) addParameter(k, v) }
                addHeader("Authorization", "Bearer $tok")
                if (bodyJson != null) body(bodyJson, NetworkRequest.APPLICATION_JSON)
            }.build()
        }
        var resp = network.execute(call(ensureToken()), ResponseConverters.asString())
        if (resp.statusCode == 401) {
            resp = network.execute(call(ensureToken(forceRefresh = true)), ResponseConverters.asString())
        }
        check(resp.isSuccessful) {
            val msg = runCatching { melos.core.json.parseToJsonElement(resp.result)["error"].str("message") }.getOrNull()
            "Spotify HTTP ${resp.statusCode}${if (!msg.isNullOrBlank()) ": $msg" else ""}"
        }
        return if (resp.result.isBlank()) JsonObject(emptyMap()) else melos.core.json.parseToJsonElement(resp.result)
    }

    private fun images(el: JsonElement?): Pair<String?, String?> {
        val sorted = el.objects().sortedByDescending { it.int("width") ?: 0 }
        val big = sorted.firstOrNull()?.str("url")
        val small = sorted.firstOrNull { (it.int("width") ?: 0) in 120..360 }?.str("url") ?: big
        return small to big
    }

    fun track(o: JsonObject, fallbackAlbum: JsonObject? = null): FTrack? {
        if (o.bool("is_local")) return null
        val type = o.str("type")
        if (type != null && type != "track") return null
        val id = o.str("id")?.takeIf { it.isNotBlank() } ?: return null
        val title = o.str("name") ?: return null
        val artists = o["artists"].objects()
        val album = (o["album"] as? JsonObject) ?: fallbackAlbum
        val (small, big) = images(album?.get("images") ?: o["images"])
        return FTrack(
            id = id,
            title = title,
            artistIds = artists.mapNotNull { it.str("id") },
            artistNames = artists.mapNotNull { it.str("name") },
            durationMs = o.long("duration_ms") ?: 0L,
            sources = listOf(source("bridge", "spotify:track:$id", Extension.MP3, Bitrate.B_320)),
            mediaId = MediaId.build(this.id, id),
            albumId = album.str("id"),
            albumName = album.str("name"),
            smallCoverUrl = small,
            bigCoverUrl = big,
            serviceUrl = o["external_urls"].str("spotify") ?: "https://open.spotify.com/track/$id",
            explicit = o.bool("explicit"),
            indexInAlbum = o.int("track_number"),
            releaseDate = parseSpotifyDate(album.str("release_date")),
        )
    }

    fun album(o: JsonObject): FAlbum? {
        val id = o.str("id")?.takeIf { it.isNotBlank() } ?: return null
        val artists = o["artists"].objects()
        val (small, big) = images(o["images"])
        val aType = when (o.str("album_type")?.lowercase()) {
            "single" -> AlbumType.SINGLE
            "compilation" -> AlbumType.COMPILATION
            else -> AlbumType.ALBUM
        }
        return FAlbum(
            id = id,
            title = o.str("name") ?: "?",
            artistIds = artists.mapNotNull { it.str("id") },
            artistNames = artists.mapNotNull { it.str("name") },
            tracksCount = o.int("total_tracks") ?: (o["tracks"] as? JsonObject).int("total") ?: 0,
            releaseDate = parseSpotifyDate(o.str("release_date")),
            smallCoverUrl = small,
            bigCoverUrl = big,
            serviceUrl = o["external_urls"].str("spotify") ?: "https://open.spotify.com/album/$id",
            type = aType,
        )
    }

    fun artist(o: JsonObject): FArtist? {
        val id = o.str("id")?.takeIf { it.isNotBlank() } ?: return null
        val (small, big) = images(o["images"])
        return FArtist(
            id = id,
            name = o.str("name") ?: "?",
            smallCoverUrl = small,
            bigCoverUrl = big,
            serviceUrl = o["external_urls"].str("spotify") ?: "https://open.spotify.com/artist/$id",
        )
    }

    fun playlist(o: JsonObject): FPlaylist? {
        val id = o.str("id")?.takeIf { it.isNotBlank() } ?: return null
        val meta = (o["items"] as? JsonObject) ?: (o["tracks"] as? JsonObject)
        val count = meta.int("total") ?: 0
        val (small, big) = images(o["images"])
        val owner = o["owner"].str("display_name") ?: o["owner"].str("id")
        return FPlaylist(
            id = id,
            title = o.str("name") ?: "?",
            description = owner,
            tracksCount = count,
            smallCoverUrl = small,
            bigCoverUrl = big,
            serviceUrl = o["external_urls"].str("spotify") ?: "https://open.spotify.com/playlist/$id",
            ownerId = o["owner"].str("id").orEmpty(),
        )
    }

    private fun searchPage(page: Int?) = mapOf("limit" to SEARCH_PAGE, "offset" to (page ?: 0) * SEARCH_PAGE)
    private fun listPage(page: Int?) = mapOf("limit" to PAGE, "offset" to (page ?: 0) * PAGE)

    suspend fun searchTracks(q: String, page: Int?): List<FTrack> =
        api("/search", mapOf("q" to q, "type" to "track") + searchPage(page))["tracks"]["items"].objects().mapNotNull { track(it) }

    suspend fun searchAlbums(q: String, page: Int?): List<FAlbum> =
        api("/search", mapOf("q" to q, "type" to "album") + searchPage(page))["albums"]["items"].objects().mapNotNull(::album)

    suspend fun searchArtists(q: String, page: Int?): List<FArtist> =
        api("/search", mapOf("q" to q, "type" to "artist") + searchPage(page))["artists"]["items"].objects().mapNotNull(::artist)

    suspend fun searchPlaylists(q: String, page: Int?): List<FPlaylist> =
        api("/search", mapOf("q" to q, "type" to "playlist") + searchPage(page))["playlists"]["items"].objects().mapNotNull(::playlist)

    suspend fun myTracks(page: Int?): List<FTrack> =
        api("/me/tracks", listPage(page))["items"].objects()
            .mapNotNull { ((it["track"] ?: it["item"]) as? JsonObject)?.let { t -> track(t) } }

    suspend fun myPlaylists(page: Int?): List<FPlaylist> =
        api("/me/playlists", listPage(page))["items"].objects().mapNotNull(::playlist)

    suspend fun myAlbums(page: Int?): List<FAlbum> =
        api("/me/albums", listPage(page))["items"].objects()
            .mapNotNull { ((it["album"] ?: it["item"]) as? JsonObject)?.let(::album) }

    suspend fun myArtists(): List<FArtist> =
        api("/me/following", mapOf("type" to "artist", "limit" to PAGE))["artists"]["items"].objects().mapNotNull(::artist)

    suspend fun topTracks(): List<FTrack> =
        api("/me/top/tracks", mapOf("limit" to PAGE, "time_range" to "short_term"))["items"].objects().mapNotNull { track(it) }

    suspend fun recentTracks(): List<FTrack> =
        api("/me/player/recently-played", mapOf("limit" to PAGE))["items"].objects()
            .mapNotNull { (it["track"] as? JsonObject)?.let { t -> track(t) } }
            .distinctBy { it.id }

    suspend fun getTrack(id: String): FTrack =
        track(api("/tracks/$id") as JsonObject) ?: error("Трек $id недоступен")

    suspend fun albumRaw(id: String): JsonObject = api("/albums/$id") as JsonObject

    suspend fun albumInfo(id: String): FAlbum = album(albumRaw(id)) ?: error("Альбом $id недоступен")

    suspend fun albumTracks(id: String, page: Int?): List<FTrack> {
        val p = page ?: 0
        val raw = albumRaw(id)
        if (p == 0) {
            val first = raw["tracks"]["items"].objects()
            if (first.isNotEmpty() && (raw["tracks"].int("limit") ?: first.size) >= first.size && (raw["tracks"].int("total") ?: 0) <= first.size) {
                return first.mapNotNull { track(it, fallbackAlbum = raw) }
            }
        }
        return api("/albums/$id/tracks", listPage(p))["items"].objects().mapNotNull { track(it, fallbackAlbum = raw) }
    }

    suspend fun playlistInfo(id: String): FPlaylist =
        playlist(api("/playlists/$id") as JsonObject) ?: error("Плейлист $id недоступен")

    suspend fun playlistTracks(id: String, page: Int?): List<FTrack> {
        val params = listPage(page)
        val res = runCatching { api("/playlists/$id/items", params) }
            .recoverCatching { api("/playlists/$id/tracks", params) }
            .getOrThrow()
        return res["items"].objects().mapNotNull { entry ->
            ((entry["item"] ?: entry["track"]) as? JsonObject)?.let { track(it) }
        }
    }

    suspend fun artistInfo(id: String): FArtist =
        artist(api("/artists/$id") as JsonObject) ?: error("Исполнитель $id недоступен")

    suspend fun artistPopular(id: String): List<FTrack> {
        val top = runCatching { api("/artists/$id/top-tracks", mapOf("market" to "from_token"))["tracks"].objects().mapNotNull { track(it) } }.getOrNull()
        if (!top.isNullOrEmpty()) return top
        val name = artistInfo(id).name
        return searchTracks("artist:\"$name\"", 0)
    }

    suspend fun artistAlbums(id: String, page: Int?): List<FAlbum> =
        api("/artists/$id/albums", mapOf("include_groups" to "album,single") + listPage(page))["items"].objects().mapNotNull(::album)

    suspend fun likeTrack(id: String, like: Boolean) {
        val method = if (like) "PUT" else "DELETE"
        runCatching { api("/me/library", mapOf("uris" to "spotify:track:$id"), method = method) }
            .recoverCatching { api("/me/tracks", mapOf("ids" to id), method = method) }
            .getOrThrow()
    }

    suspend fun likeAlbum(id: String, like: Boolean) {
        val method = if (like) "PUT" else "DELETE"
        runCatching { api("/me/library", mapOf("uris" to "spotify:album:$id"), method = method) }
            .recoverCatching { api("/me/albums", mapOf("ids" to id), method = method) }
            .getOrThrow()
    }

    suspend fun likeArtist(id: String, like: Boolean) {
        val method = if (like) "PUT" else "DELETE"
        runCatching { api("/me/library", mapOf("uris" to "spotify:artist:$id"), method = method) }
            .recoverCatching { api("/me/following", mapOf("type" to "artist", "ids" to id), method = method) }
            .getOrThrow()
    }

    override suspend fun getTracksByMediaIds(mediaIds: List<String>): List<FTrack> {
        val ids = mediaIds.map { MediaId.getIds(it).first() }
        return ids.chunked(50).flatMap { chunk ->
            runCatching {
                val byId = api("/tracks", mapOf("ids" to chunk.joinToString(",")))["tracks"].objects()
                    .mapNotNull { track(it) }.associateBy { it.id }
                chunk.mapNotNull(byId::get)
            }.getOrElse {
                coroutineScope {
                    chunk.map { id -> async { runCatching { getTrack(id) }.getOrNull() } }.awaitAll().filterNotNull()
                }
            }
        }
    }

    // Аудиопоток Spotify закрыт DRM Widevine — подбираем идентичный полный трек на подключённых площадках Melos по эталону TrackMatch.
    override suspend fun resolveSourceForUrl(track: FTrack, source: Source): Source {
        DownloadIndex.get(track.mediaId)?.let { e ->
            val f = File(e.path)
            if (f.isFile) {
                val ext = Extension.entries.firstOrNull { it.value.equals(f.extension, true) } ?: Extension.MP3
                return Source(source.id, f.toPath().toUri().toString(), ext.value, ext, Container.PROGRESSIVE, Bitrate.B_320, QualityTier.HIGH_QUALITY)
            }
        }
        val key = Library.songKey(track.artists, track.title)
        (Services.byId("local")?.murglar as? melos.builtin.local.LocalMurglar)?.entries()
            ?.firstOrNull { Library.songKey(it.artist, it.title) == key }
            ?.let { e ->
                val f = File(e.path)
                if (f.isFile) {
                    val ext = Extension.entries.firstOrNull { it.value.equals(f.extension, true) } ?: Extension.MP3
                    return Source(source.id, f.toPath().toUri().toString(), ext.value, ext, Container.PROGRESSIVE, Bitrate.B_320, QualityTier.HIGH_QUALITY)
                }
            }

        val query = listOfNotNull(track.artists.takeIf { it.isNotBlank() }, track.title).joinToString(" ")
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
                    }.onFailure { Log.w("Spotify", "bridge ${svc.id}: ${it.message}") }.getOrDefault(emptyList())
                }
            }.awaitAll().flatten()
        }
        if (candidates.isEmpty()) error("Не удалось найти аудиопоток для «${track.title}» на подключённых площадках")

        val ref = Reference.Ref(track.artistNames, track.title, track.durationMs, rank = 0, source = "spotify")
        val groups = TrackMatch.group(query, candidates, listOf(ref))
        val matched = groups.firstOrNull()?.best?.track ?: candidates.first()
        val (resolvedUrl, extStr) = Player.resolveWithExt(matched)
        val ext = Extension.entries.firstOrNull { it.value.equals(extStr, true) } ?: Extension.MP3
        return Source(source.id, resolvedUrl, ext.value, ext, Container.PROGRESSIVE, Bitrate.B_320, QualityTier.HIGH_QUALITY)
    }

    private class ForeignAppException(msg: String) : IllegalStateException(msg)

    inner class SpotifyLoginResolver : LoginResolver {
        private val kToken = "auth.token"
        private val kRefresh = "auth.refresh"
        private val kExpires = "auth.expires"
        private val kUid = "auth.uid"
        private val kName = "auth.name"
        private val kPkce = "auth.pkce"
        private val kMode = "auth.mode"

        val token: String? get() = preferences.getString<String?>(kToken, null)
        val isUserMode: Boolean get() = isLogged && preferences.getString<String?>(kMode, null) != "app"
        val expired: Boolean
            get() = (preferences.getString<String?>(kExpires, null)?.toLongOrNull() ?: Long.MAX_VALUE) < System.currentTimeMillis() / 1000 + 60

        override val isLogged: Boolean get() = !token.isNullOrEmpty()
        override val loginInfo: String
            get() = if (isLogged) preferences.getString(kName, "").ifBlank { preferences.getString(kUid, "") } else ""

        override val webLoginVariants = listOf(
            WebLoginVariant("web") { "Войти через Spotify" },
        )

        override val credentialsLoginVariants = listOf(
            CredentialsLoginVariant("token", { "OAuth-токен" }, listOf(
                CredentialsLoginVariant.Credential("token", { "Bearer-токен Spotify" }, secure = true),
            )),
            CredentialsLoginVariant("app", { "Client Secret" }, listOf(
                CredentialsLoginVariant.Credential("client_id", { "Client ID" }),
                CredentialsLoginVariant.Credential("client_secret", { "Client Secret" }, secure = true),
            )),
        )

        private fun buildPkceAuthUrl(cid: String): String {
            val rnd = SecureRandom()
            fun b64url(b: ByteArray) = Base64.getUrlEncoder().withoutPadding().encodeToString(b)
            val verifier = b64url(ByteArray(48).also(rnd::nextBytes))
            val challenge = b64url(MessageDigest.getInstance("SHA-256").digest(verifier.toByteArray()))
            preferences.setString(kPkce, verifier)
            fun enc(v: String) = URLEncoder.encode(v, Charsets.UTF_8)
            return "$ACCOUNTS/authorize?client_id=${enc(cid)}&response_type=code&redirect_uri=${enc(REDIRECT_URI)}" +
                "&code_challenge=${enc(challenge)}&code_challenge_method=S256&scope=${enc(SCOPES)}"
        }

        private fun extractCode(url: String): String? {
            Regex("[?&]error=([^&#\\s]+)").find(url)?.groupValues?.get(1)?.let { err ->
                error("Spotify отклонил вход: ${URLDecoder.decode(err, Charsets.UTF_8)}")
            }
            return Regex("[?&]code=([^&#\\s]+)").find(url)?.groupValues?.get(1)?.let { URLDecoder.decode(it, Charsets.UTF_8) }
        }

        override suspend fun webLogin(loginVariantId: String, webViewProvider: WebViewProvider): Boolean =
            runChromiumFlow(webViewProvider, forceCreate = false)

        private suspend fun runChromiumFlow(webViewProvider: WebViewProvider, forceCreate: Boolean): Boolean {
            val initialCid = if (forceCreate) "" else clientId
            val targetUrl = java.util.concurrent.atomic.AtomicReference(
                if (initialCid.isNotEmpty()) buildPkceAuthUrl(initialCid) else DASHBOARD_CREATE
            )
            var code: String? = null
            val embedded = webViewProvider as? EmbeddedWebView
            embedded?.nextUrl = { targetUrl.get() }
            embedded?.initScript = SPOTIFY_HELPER_JS
            val done = try {
                webViewProvider.startWebView(true, null, targetUrl.get(), emptyList(), object : WebViewProvider.UrlLoadPolicyResolver {
                    override fun resolveUrlLoadPolicy(url: String): WebViewProvider.UrlLoadPolicy {
                        if (url.startsWith(REDIRECT_URI)) {
                            code = extractCode(url)
                            return WebViewProvider.UrlLoadPolicy.ALLOW_LOAD_AND_FINISH
                        }
                        extractDashboardClientId(url)?.let { capturedCid ->
                            preferences.setString(K_CLIENT_ID, capturedCid)
                            targetUrl.set(buildPkceAuthUrl(capturedCid))
                            return WebViewProvider.UrlLoadPolicy.DISCARD_LOAD
                        }
                        return WebViewProvider.UrlLoadPolicy.ALLOW_LOAD
                    }
                    override fun resolveResourceLoadPolicy(url: String) = WebViewProvider.UrlLoadPolicy.ALLOW_LOAD
                })
            } finally {
                embedded?.nextUrl = null
                embedded?.initScript = null
            }
            val c = code ?: return false
            if (!done) return false
            return try {
                exchangeCode(c)
                true
            } catch (e: ForeignAppException) {
                resetClientId()
                if (!forceCreate) runChromiumFlow(webViewProvider, forceCreate = true) else throw e
            }
        }

        private suspend fun exchangeCode(code: String) {
            val cid = clientId.takeIf { it.isNotEmpty() } ?: error("Client ID Spotify не найден — повторите вход")
            val verifier: String = preferences.getString<String?>(kPkce, null) ?: error("Начните вход заново")
            val r = network.getJson(
                "$ACCOUNTS/api/token",
                mapOf(
                    "client_id" to cid,
                    "grant_type" to "authorization_code",
                    "code" to code,
                    "redirect_uri" to REDIRECT_URI,
                    "code_verifier" to verifier,
                ),
                method = "POST",
            )
            preferences.remove(kPkce)
            val access = r.str("access_token") ?: error("Spotify не выдал токен")
            r.str("refresh_token")?.let { preferences.setString(kRefresh, it) }
            val expiresIn = r.long("expires_in") ?: 3600L
            preferences.setString(kExpires, (System.currentTimeMillis() / 1000 + expiresIn).toString())
            preferences.setString(kMode, "user")
            saveUserToken(access)
        }

        private suspend fun saveUserToken(access: String) {
            val req = NetworkRequest.Builder("$API/me", "GET").addHeader("Authorization", "Bearer $access").build()
            val resp = network.execute(req, ResponseConverters.asString())
            if (resp.statusCode == 403) throw ForeignAppException("Spotify HTTP 403: приложение привязано к другому аккаунту или нет подписки Premium")
            check(resp.isSuccessful) { "Spotify HTTP ${resp.statusCode}: проверьте токен" }
            val me = melos.core.json.parseToJsonElement(resp.result)
            val uid = me.str("id") ?: error("Spotify не вернул id профиля")
            val name = me.str("display_name")?.takeIf { it.isNotBlank() } ?: uid
            preferences.setString(kToken, access)
            preferences.setString(kUid, uid)
            preferences.setString(kName, name)
        }

        suspend fun refresh(): Boolean = runCatching {
            val mode = preferences.getString<String?>(kMode, null)
            if (mode == "app") {
                val cid = clientId.takeIf { it.isNotEmpty() } ?: return false
                val secret = preferences.getString<String?>(K_CLIENT_SECRET, null)?.takeIf { it.isNotEmpty() } ?: return false
                val basic = Base64.getEncoder().encodeToString("$cid:$secret".toByteArray(Charsets.UTF_8))
                val r = network.getJson("$ACCOUNTS/api/token", mapOf("grant_type" to "client_credentials"), mapOf("Authorization" to "Basic $basic"), method = "POST")
                val access = r.str("access_token") ?: return false
                val expiresIn = r.long("expires_in") ?: 3600L
                preferences.setString(kToken, access)
                preferences.setString(kExpires, (System.currentTimeMillis() / 1000 + expiresIn).toString())
                return true
            }
            val cid = clientId.takeIf { it.isNotEmpty() } ?: return false
            val refreshTok = preferences.getString<String?>(kRefresh, null)?.takeIf { it.isNotEmpty() } ?: return false
            val r = network.getJson(
                "$ACCOUNTS/api/token",
                mapOf("grant_type" to "refresh_token", "refresh_token" to refreshTok, "client_id" to cid),
                method = "POST",
            )
            val access = r.str("access_token") ?: return false
            r.str("refresh_token")?.let { preferences.setString(kRefresh, it) }
            val expiresIn = r.long("expires_in") ?: 3600L
            preferences.setString(kToken, access)
            preferences.setString(kExpires, (System.currentTimeMillis() / 1000 + expiresIn).toString())
            true
        }.onFailure { Log.w("Spotify", "refresh: ${it.message}") }.getOrDefault(false)

        override suspend fun credentialsLogin(loginVariantId: String, args: Map<String, String>): CredentialLoginStep {
            if (loginVariantId == "app") {
                val cid = args["client_id"]?.trim().orEmpty().ifEmpty { clientId }
                val secret = args["client_secret"]?.trim().orEmpty()
                require(cid.isNotEmpty() && secret.isNotEmpty()) { "Введите Client ID и Client Secret" }
                val basic = Base64.getEncoder().encodeToString("$cid:$secret".toByteArray(Charsets.UTF_8))
                val r = network.getJson("$ACCOUNTS/api/token", mapOf("grant_type" to "client_credentials"), mapOf("Authorization" to "Basic $basic"), method = "POST")
                val access = r.str("access_token") ?: error("Spotify не выдал токен")
                val expiresIn = r.long("expires_in") ?: 3600L
                preferences.setString(K_CLIENT_ID, cid)
                preferences.setString(K_CLIENT_SECRET, secret)
                preferences.setString(kToken, access)
                preferences.setString(kExpires, (System.currentTimeMillis() / 1000 + expiresIn).toString())
                preferences.setString(kMode, "app")
                preferences.setString(kUid, "catalog")
                preferences.setString(kName, "Каталог Spotify")
                return SuccessfulLogin
            }
            val raw = args["token"]?.trim().orEmpty()
            require(raw.isNotEmpty()) { "Поле пустое" }
            val code = extractCode(raw)
            if (code != null) {
                exchangeCode(code)
                return SuccessfulLogin
            }
            val access = raw.removePrefix("Bearer ").trim()
            preferences.setString(kMode, "user")
            preferences.remove(kRefresh)
            preferences.remove(kExpires)
            saveUserToken(access)
            return SuccessfulLogin
        }

        override fun logout() {
            listOf(kToken, kRefresh, kExpires, kUid, kName, kPkce, kMode, K_CLIENT_SECRET).forEach(preferences::remove)
        }
    }
}
