package melos.download

import com.badmanners.murglar.lib.core.model.track.BaseTrack
import melos.core.Paths
import melos.core.Settings
import melos.host.Log
import melos.host.Services
import melos.library.snap
import melos.host.Toasts
import melos.lyrics.LyricsService
import melos.player.Player
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Semaphore
import kotlinx.coroutines.sync.withPermit
import org.jaudiotagger.audio.AudioFileIO
import org.jaudiotagger.tag.FieldKey
import org.jaudiotagger.tag.images.ArtworkFactory
import java.io.File
import java.net.URI
import java.net.http.HttpClient
import java.net.http.HttpRequest
import java.net.http.HttpResponse
import java.time.Duration

// Скачивание с тегами, обложкой и текстом — как в Murglar. Все треки — прямо в папку с музыкой, без подпапок,
// «Исполнитель - Название», в лучшем качестве, какое отдаёт сервис (настройка качества потока на загрузки не влияет).
object Downloads {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val gate = Semaphore(3)
    private val http = HttpClient.newBuilder().followRedirects(HttpClient.Redirect.NORMAL).connectTimeout(Duration.ofSeconds(15)).build()

    sealed interface State { data class Running(val progress: Float) : State; data class Done(val file: File) : State; data class Failed(val reason: String) : State }

    private val _states = MutableStateFlow<Map<String, State>>(emptyMap()); val states = _states.asStateFlow()

    var folder: File
        get() = Settings.store.string("downloads.folder")?.let(::File) ?: Paths.defaultDownloads
        set(v) {
            Settings.store.put("downloads.folder", v.path)
            runCatching { (melos.host.Services.byId("local")?.murglar as? melos.builtin.local.LocalMurglar)?.invalidate() }   // новая папка должна попасть в скан
        }

    private val targetLock = Any()
    private val inFlightPaths = HashSet<String>()
    private val winReserved = setOf("CON", "PRN", "AUX", "NUL") + (1..9).flatMap { listOf("COM$it", "LPT$it") }

    private fun set(id: String, s: State) { _states.update { it + (id to s) } }

    /** Сохранить на устройство: треки в папку [to] (её же запоминаем), субтитры в подпапку lyrics/. */
    fun download(tracks: List<BaseTrack>, to: File? = null) {
        if (to != null) folder = to
        val dir = to ?: folder
        tracks.forEach { download(it, dir) }
    }

    fun download(track: BaseTrack, to: File? = null) {
        if (_states.value[track.mediaId] is State.Running) return
        val dir = to ?: folder
        // тот же трек уже лежит в этой папке — не качаем повторно
        DownloadIndex.get(track.mediaId)?.let {
            if (File(it.path).parentFile == dir) {
                set(track.mediaId, State.Done(File(it.path)))
                Toasts.shortNotify("«${track.title}» уже скачан")
                return
            }
        }
        set(track.mediaId, State.Running(0f))
        scope.launch {
            gate.withPermit {
                try {
                    val out = fetch(track, dir)
                    set(track.mediaId, State.Done(out))
                    Toasts.shortNotify("Скачано: ${track.title}")
                } catch (e: kotlinx.coroutines.CancellationException) {
                    _states.update { it - track.mediaId }
                    throw e
                } catch (e: Throwable) {
                    Log.e("Downloads", track.tag, e)
                    set(track.mediaId, State.Failed(e.message ?: "ошибка"))
                    Toasts.error("Не скачалось «${track.title}»: ${e.message}")
                }
            }
        }
    }

    private fun clean(s: String): String {
        val base = s.replace(Regex("""[\\/:*?"<>|\u0000-\u001f]"""), "_").take(120).trim().trimEnd('.').ifEmpty { "_" }
        return if (base.uppercase() in winReserved) "_$base" else base
    }

    private fun cleanExt(ext: String?): String =
        ext?.filter { it.isLetterOrDigit() }?.lowercase()?.take(10)?.ifEmpty { null } ?: "mp3"

    private fun target(track: BaseTrack, ext: String, dir: File): File = targetFile(dir, clean(
        listOfNotNull(track.artists.ifBlank { null }, track.fullTitle).joinToString(" - ")), ext, track.mediaId)

    /** Имя без коллизий: свой mediaId — то же имя, чужой файл (или не из индекса) — суффикс « (2)». */
    internal fun targetFile(folder: File, base: String, ext: String, mediaId: String): File {
        var f = File(folder, "$base.$ext")
        var i = 2
        while ((f.exists() && DownloadIndex.ownerOf(f.path) != mediaId) || f.path in inFlightPaths) {
            f = File(folder, "$base ($i).$ext"); i++
        }
        return f
    }

    private suspend fun fetch(track: BaseTrack, dir: File): File {
        val (url, srcExt) = Player.resolveWithExt(track, forDownload = true)
        if (url.contains(".m3u8")) error("сервис отдаёт только HLS-поток")
        val ext = cleanExt(if (url.startsWith("file:")) File(URI(url)).extension else srcExt)
        val out = synchronized(targetLock) {
            target(track, ext, dir).also { it.parentFile?.mkdirs(); inFlightPaths += it.path }
        }
        val tmp = File(out.parentFile, out.name + ".part")
        try {
            if (url.startsWith("file:")) File(URI(url)).copyTo(tmp, overwrite = true)
            else {
                val req = HttpRequest.newBuilder(URI(url)).header("User-Agent", "Mozilla/5.0 Melos").timeout(Duration.ofMinutes(15)).build()
                val resp = http.send(req, HttpResponse.BodyHandlers.ofInputStream())
                resp.body().use { input ->
                    check(resp.statusCode() in 200..299) { "HTTP ${resp.statusCode()}" }
                    val total = resp.headers().firstValueAsLong("content-length").orElse(-1)
                    tmp.outputStream().use { o ->
                        val buf = ByteArray(64 * 1024); var done = 0L; var n: Int; var lastUi = 0L
                        while (input.read(buf).also { n = it } >= 0) {
                            o.write(buf, 0, n); done += n
                            val now = System.currentTimeMillis()
                            if (total > 0 && now - lastUi >= 100) { lastUi = now; set(track.mediaId, State.Running(done.toFloat() / total)) }
                        }
                    }
                }
            }
            try {
                java.nio.file.Files.move(tmp.toPath(), out.toPath(), java.nio.file.StandardCopyOption.REPLACE_EXISTING)
            } catch (_: Exception) {
                tmp.copyTo(out, overwrite = true)
                tmp.delete()
            }
            try { tag(track, out) } catch (e: kotlinx.coroutines.CancellationException) { throw e } catch (e: Throwable) { Log.w("Downloads", "tags: ${e.message}") }
            DownloadIndex.add(track.mediaId, out, track.snap())
            runCatching { (Services.byId("local")?.murglar as? melos.builtin.local.LocalMurglar)?.invalidate() }
            return out
        } finally {
            if (tmp.exists()) tmp.delete()
            synchronized(targetLock) { inFlightPaths -= out.path }
        }
    }

    private suspend fun tag(track: BaseTrack, file: File) {
        val murglar = Services.forTrack(track)?.murglar ?: return
        val tags = try { murglar.getTags(track, null) } catch (e: kotlinx.coroutines.CancellationException) { throw e } catch (_: Throwable) { null }
        val lyrics = try { LyricsService.find(track) } catch (e: kotlinx.coroutines.CancellationException) { throw e } catch (_: Throwable) { null }
        val cover = (track.bigCoverUrl ?: track.smallCoverUrl)?.takeIf { it.startsWith("http") }?.let { u ->
            runCatching {
                val r = http.send(HttpRequest.newBuilder(URI(u)).timeout(Duration.ofSeconds(15)).build(), HttpResponse.BodyHandlers.ofByteArray())
                r.body().takeIf { r.statusCode() in 200..299 && it.isNotEmpty() }
            }.getOrNull()
        }
        val audio = AudioFileIO.read(file)
        val t = audio.tagOrCreateAndSetDefault
        fun put(k: FieldKey, v: String?) { if (!v.isNullOrBlank()) runCatching { t.setField(k, v) } }
        put(FieldKey.TITLE, tags?.title ?: track.fullTitle)
        put(FieldKey.ARTIST, tags?.artists?.joinToString(", ") ?: track.artists)
        put(FieldKey.ALBUM, tags?.album ?: track.albumName)
        put(FieldKey.ALBUM_ARTIST, tags?.albumArtist)
        put(FieldKey.TRACK, (tags?.trackNumber ?: track.indexInAlbum)?.toString())
        put(FieldKey.YEAR, (tags?.releaseDate ?: track.albumReleaseDate)?.year?.toString())
        put(FieldKey.GENRE, tags?.genre ?: track.genre)
        put(FieldKey.URL_OFFICIAL_ARTIST_SITE, track.serviceUrl)
        lyrics?.let { put(FieldKey.LYRICS, it.synced?.buildAsLrc() ?: it.plain) }
        cover?.let { bytes ->
            val tmp = File.createTempFile("cover", ".jpg")
            try {
                tmp.writeBytes(bytes)
                runCatching { t.deleteArtworkField(); t.setField(ArtworkFactory.createArtworkFromFile(tmp)) }
            } finally {
                tmp.delete()
            }
        }
        audio.commit()
        lyrics?.synced?.let { synced ->
            val lrcDir = File(file.parentFile, "lyrics").apply { mkdirs() }
            File(lrcDir, file.nameWithoutExtension + ".lrc").writeText(synced.buildAsLrcWithHeader())
        }
    }
}
