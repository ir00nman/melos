package melos.library

import com.badmanners.murglar.lib.core.model.track.BaseTrack
import com.badmanners.murglar.lib.core.utils.MediaId
import melos.core.Paths
import melos.core.json
import melos.host.Log
import melos.host.Services
import melos.search.TrackMatch
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.serialization.Serializable
import kotlinx.serialization.builtins.ListSerializer
import java.util.concurrent.Executors

// Лёгкий слепок трека: чтобы показать список без сети, а играть — после getTracksByMediaIds у сервиса.
@Serializable
data class Snap(
    val mediaId: String,
    val service: String,
    val title: String,
    val artists: String,
    val album: String? = null,
    val cover: String? = null,
    val durationMs: Long = 0,
    val at: Long = System.currentTimeMillis(),
)

fun BaseTrack.snap(service: String = Services.forTrack(this)?.id ?: MediaId.getServiceId(mediaId)) =
    Snap(mediaId, service, fullTitle, artists, albumName, smallCoverUrl ?: bigCoverUrl, durationMs)

class SnapList(name: String, private val limit: Int, private val onChange: ((List<Snap>) -> Unit)? = null) {
    private val file = Paths.file("$name.json")
    private val lock = Any()
    private val initial = runCatching {
        json.decodeFromString(ListSerializer(Snap.serializer()), file.readText())
    }.getOrDefault(emptyList())
    private val _items = MutableStateFlow(initial)
    val items: StateFlow<List<Snap>> = _items.asStateFlow()
    @Volatile private var idSet: Set<String> = initial.mapTo(HashSet()) { it.mediaId }

    operator fun contains(mediaId: String) = mediaId in idSet

    fun addFirst(s: Snap) = update { (listOf(s) + it.filter { o -> o.mediaId != s.mediaId }).take(limit) }
    fun remove(mediaId: String) = update { it.filter { o -> o.mediaId != mediaId } }
    fun clear() = update { emptyList() }

    private fun update(f: (List<Snap>) -> List<Snap>) {
        val next = synchronized(lock) {
            val v = f(_items.value)
            _items.value = v
            idSet = v.mapTo(HashSet(v.size)) { it.mediaId }
            onChange?.invoke(v)
            v
        }
        val text = json.encodeToString(ListSerializer(Snap.serializer()), next)
        writer.execute { runCatching { melos.core.atomicWriteText(file, text) } }
    }

    companion object {
        private val writer = Executors.newSingleThreadExecutor { Thread(it, "melos-library").apply { isDaemon = true } }
    }
}

object Library {
    val favorites = SnapList("favorites", 5000)

    // последний удачный состав Медиатеки (лайки + избранное) — чтобы без сети показать хоть что-то
    private val offlineFile = Paths.file("library-offline.json")
    val offlineSnaps = MutableStateFlow(runCatching {
        json.decodeFromString(ListSerializer(Snap.serializer()), offlineFile.readText())
    }.getOrDefault(emptyList()))

    fun cacheOffline(snaps: List<Snap>) {
        if (snaps.isEmpty()) return
        offlineSnaps.value = snaps
        val text = json.encodeToString(ListSerializer(Snap.serializer()), snaps)
        runCatching { melos.core.atomicWriteText(offlineFile, text) }
    }

    /** Кто может собрать играемый трек из скачанного файла (LocalMurglar на десктопе). */
    var offlineTrackBuilder: ((Snap) -> BaseTrack?)? = null

    /** Строка Медиатеки отвечает запросу: все слова — в названии, исполнителе или альбоме. */
    fun matches(snap: Snap, query: String): Boolean =
        wordsMatch(query, snap.title, snap.artists, snap.album.orEmpty())

    /** Все слова запроса должны найтись в одном из полей. */
    fun wordsMatch(query: String, vararg fields: String): Boolean {
        val words = query.trim().split(' ').filter { it.isNotEmpty() }
        if (words.isEmpty()) return true
        val hay = TrackMatch.norm(fields.joinToString(" "))
        return words.all { TrackMatch.norm(it) in hay }
    }
    val history = SnapList("history", 300)

    @Volatile private var dislikeKeys: Set<String> = emptySet()

    /** «Не нравится»: такие треки пропускаются в волнах и при переходе по очереди. */
    val dislikes = SnapList("dislikes", 5000) { list ->
        dislikeKeys = list.mapTo(HashSet(list.size)) { songKey(it.artists, it.title) }
    }.also { d ->
        dislikeKeys = d.items.value.mapTo(HashSet()) { songKey(it.artists, it.title) }
    }

    fun isFavorite(mediaId: String) = mediaId in favorites

    /** Тот же трек на любой площадке: по исполнителям и названию (дизлайк в VK — и в Яндексе, и в SoundCloud). */
    internal fun songKey(artists: String, title: String) = melos.search.TrackMatch.norm(artists) + "|" + melos.search.TrackMatch.norm(title)

    fun isDisliked(track: BaseTrack): Boolean {
        if (track.mediaId in dislikes) return true
        val keys = dislikeKeys
        if (keys.isEmpty()) return false
        return songKey(track.artists, track.fullTitle) in keys
    }

    /** Слепки → живые треки, по сервисам, в исходном порядке. Недоступные молча пропускаются. */
    suspend fun resolve(snaps: List<Snap>): List<BaseTrack> = coroutineScope {
        val found = java.util.concurrent.ConcurrentHashMap<String, BaseTrack>()
        snaps.groupBy { it.service }.map { (service, list) ->
            async {
                val s = Services.byId(service) ?: return@async
                try {
                    s.murglar.nodeResolver.getTracksByMediaIds(list.map { it.mediaId }).forEach { found[it.mediaId] = it }
                } catch (e: kotlinx.coroutines.CancellationException) {
                    throw e
                } catch (e: Throwable) {
                    Log.w("Library", "resolve $service: ${e.message}")
                }
            }
        }.awaitAll()
        snaps.mapNotNull { found[it.mediaId] }
    }
}
