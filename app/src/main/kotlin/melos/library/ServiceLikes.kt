package melos.library

import com.badmanners.murglar.lib.core.model.node.NodeType
import com.badmanners.murglar.lib.core.model.track.BaseTrack
import melos.host.Log
import melos.host.Service
import melos.host.Services
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.debounce
import kotlinx.coroutines.flow.launchIn
import kotlinx.coroutines.flow.onEach
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

// Медиатека из сервисов, как в Murglar: после входа подтягиваем «Мне нравится» каждого сервиса,
// который умеет лайки (likesMapping[TRACK] — путь к списку лайков). Сердечки в списках показывают и их.
object ServiceLikes {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

    data class Liked(val service: Service, val tracks: List<BaseTrack>)

    private val _all = MutableStateFlow<List<Liked>>(emptyList()); val all = _all.asStateFlow()
    private val _ids = MutableStateFlow<Set<String>>(emptySet()); val ids = _ids.asStateFlow()
    private val _loading = MutableStateFlow(false); val loading = _loading.asStateFlow()

    // ключ кэша с составом аккаунтов: другой вход не должен видеть чужие лайки
    private fun accountKey() = Services.all.value
        .joinToString("|") { s -> s.id + if (s.murglar.loginResolver.isLogged) Integer.toHexString(s.murglar.loginResolver.loginInfo.hashCode()) else "anon" }
        .hashCode()

    /** Кэш с прошлого запуска показываем сразу, свежие лайки приходят фоном. */
    private fun loadCached() {
        val saved = melos.core.PageCache.get<List<Pair<String, List<BaseTrack>>>>("likes:${accountKey()}") ?: return
        val restored = saved.mapNotNull { (sid, tracks) -> Services.byId(sid)?.let { Liked(it, tracks) } }
        if (restored.isEmpty()) return
        _all.value = restored
        _ids.value = restored.flatMap { it.tracks.map { t -> t.mediaId } }.toSet()
        Log.i("Likes", "из кэша: ${restored.sumOf { it.tracks.size }} треков")
    }

    @Volatile private var refreshJob: Job? = null

    fun start() {
        scope.launch { loadCached() }
        Services.revision.debounce(600).onEach { refresh() }.launchIn(scope)
    }

    fun refresh(): Job {
        refreshJob?.cancel()
        val job = scope.launch {
            _loading.value = true
            try {
                val prevById = _all.value.associateBy { it.service.id }
                val result = coroutineScope {
                    Services.all.value.map { s ->
                        async {
                            try {
                                load(s)
                            } catch (e: CancellationException) {
                                throw e
                            } catch (e: Throwable) {
                                Log.w("Likes", "${s.id}: ${e.message}")
                                // временная ошибка сети не должна стирать уже известные лайки сервиса
                                if (s.murglar.loginResolver.isLogged) prevById[s.id] else null
                            }
                        }
                    }.awaitAll().filterNotNull()
                }
                _all.value = result
                _ids.value = result.flatMap { l -> l.tracks.map { it.mediaId } }.toSet()
                if (result.any { it.tracks.isNotEmpty() }) melos.core.PageCache.put("likes:${accountKey()}", result.map { it.service.id to it.tracks })
            } finally {
                _loading.value = false
            }
        }
        refreshJob = job
        return job
    }

    private suspend fun load(s: Service): Liked? {
        val r = s.murglar.nodeResolver
        if (!s.murglar.loginResolver.isLogged || !r.supportsLikes) return null
        val path = r.likesMapping[NodeType.TRACK] ?: return null
        val pageable = try { r.getNodeParameters(path).isPageable } catch (e: CancellationException) { throw e } catch (_: Throwable) { false }
        val tracks = mutableListOf<BaseTrack>()
        if (!pageable) tracks += r.getNodeContent(path, null).filterIsInstance<BaseTrack>()
        else for (page in 0 until 20) {                                // до 20 страниц — дальше подгрузит экран раздела
            val chunk = r.getNodeContent(path, page).filterIsInstance<BaseTrack>()
            if (chunk.isEmpty()) break
            tracks += chunk
        }
        Log.i("Likes", "${s.id}: ${tracks.size} liked tracks")
        return Liked(s, tracks)
    }

    fun isLiked(mediaId: String) = mediaId in _ids.value

    /** Лайк поставлен/снят в сервисе — держим локальную копию в актуальном виде без перезагрузки. */
    fun mark(track: BaseTrack, liked: Boolean) {
        _ids.update { if (liked) it + track.mediaId else it - track.mediaId }
        val svc = Services.forTrack(track) ?: return
        _all.update { cur ->
            val exists = cur.any { it.service.id == svc.id }
            when {
                exists -> cur.map { l ->
                    if (l.service.id != svc.id) l
                    else l.copy(tracks = if (liked) listOf(track) + l.tracks.filter { it.mediaId != track.mediaId } else l.tracks.filter { it.mediaId != track.mediaId })
                }
                liked -> cur + Liked(svc, listOf(track))
                else -> cur
            }
        }
    }
}
