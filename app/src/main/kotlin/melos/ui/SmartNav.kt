package melos.ui

import com.badmanners.murglar.lib.core.model.node.Node
import com.badmanners.murglar.lib.core.model.node.NodeType
import com.badmanners.murglar.lib.core.model.track.BaseTrack
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import melos.host.Service
import melos.host.Services
import melos.host.Toasts
import melos.player.Player
import melos.search.LyricSearch
import melos.search.TrackMatch
import kotlin.math.abs

/**
 * Централизованные умные переходы, зависящие от пользовательских настроек:
 *  - Look.preferredService (по умолчанию Яндекс Музыка) — целевая площадка для переходов на автора, альбом/трек и поиска по тексту;
 *  - Look.immersion — поведение клика на бренд «Melos» и обложку в плеере.
 */
object SmartNav {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val artistSplit = Regex("""\s*(?:,|&|\bfeat\.?|\bft\.?|\bпри участии)\s*""", RegexOption.IGNORE_CASE)

    /** Разбивает строку исполнителей на отдельные имена для независимых кликов. */
    fun splitArtists(artists: String): List<String> =
        artists.split(artistSplit).map { it.trim() }.filter { it.isNotEmpty() }.distinct()

    /** Название предпочитаемого сервиса для подсказок в интерфейсе. */
    fun preferredServiceName(): String =
        Services.byId(Look.preferredService)?.name
            ?: Services.all.value.firstOrNull { it.id !in HIDDEN_BUILTINS }?.name
            ?: "Яндекс Музыка"

    /** Порядок сервисов с учётом предпочитаемого в настройках. */
    private fun orderedServices(fallbackServiceId: String? = null): List<Service> {
        val all = Services.all.value.filter { it.id !in HIDDEN_BUILTINS }
        val pref = Look.preferredService
        val popOrder = listOf("ynd", "ytm", "vk", "sc")
        return all.sortedWith(
            compareBy<Service>(
                { if (it.id == pref) 0 else 1 },
                { if (it.id == fallbackServiceId) 0 else 1 },
                { if (it.murglar.loginResolver.isLogged) 0 else 1 },
                { popOrder.indexOf(it.id).let { idx -> if (idx < 0) 99 else idx } },
            ),
        )
    }

    /** Клик по бренду «Melos»: если не на Главной — переходим на Главную; если уже на Главной — входим в Иммерсивный режим. */
    fun onMelosBrandClick() {
        val alreadyOnHome = Nav.current is Screen.Home
        Nav.selectSection(MELOS_SECTION)
        if (alreadyOnHome) {
            if (Look.motion && Player.current.value != null) {
                Immersion.enterNow(force = true)
            }
        } else {
            Nav.go(Screen.Home)
        }
    }

    /** Клик по обложке в плеере: сразу на весь экран в Иммерсивный режим (даже если авто-вход выключен). */
    fun openCoverFullscreen() {
        val t = Player.current.value
        Nav.go(Screen.Home)
        if (t != null && Look.motion) {
            Immersion.enterNow(force = true)
        }
    }

    /**
     * Переход на страницу автора — предпочтительно на популярной/выбранной в настройках платформе.
     * Если текущий трек уже с предпочитаемого сервиса и имеет прямую ссылку на этого артиста — открывает мгновенно.
     */
    fun openArtist(artistName: String, fromTrack: BaseTrack? = null) {
        val clean = artistName.trim()
        if (clean.isEmpty()) return
        val fromSvc = fromTrack?.let { Services.forTrack(it) }
        val targetNorm = TrackMatch.norm(clean)

        // Быстрый путь: трек уже с предпочитаемого сервиса и у него есть прямой путь к этому артисту
        if (fromTrack != null && fromSvc?.id == Look.preferredService) {
            val rels = runCatching { fromSvc.murglar.nodeResolver.getRelatedNodePaths(fromTrack) }.getOrNull().orEmpty()
            val single = splitArtists(fromTrack.artists).size <= 1
            val direct = rels.firstOrNull { it.type == NodeType.ARTIST && TrackMatch.norm(it.name) == targetNorm }
                ?: rels.firstOrNull { it.type == NodeType.ARTIST && TrackMatch.norm(it.name).contains(targetNorm) }
                ?: if (single) rels.firstOrNull { it.type == NodeType.ARTIST } else null
            if (direct != null) {
                Nav.go(Screen.OpenPath(direct.path, direct.name))
                return
            }
        }

        scope.launch {
            val candidates = orderedServices(fromSvc?.id)
            for (s in candidates) {
                val found = findNode(s, clean, NodeType.ARTIST) { n ->
                    val nn = TrackMatch.norm(n.nodeName)
                    when {
                        nn == targetNorm -> 100
                        nn.contains(targetNorm) || targetNorm.contains(nn) -> 60
                        else -> 10
                    }
                }
                if (found != null) {
                    withContext(Dispatchers.Main) { Nav.go(Screen.Open(found)) }
                    return@launch
                }
            }
            // Если не нашли карточку артиста напрямую — fallback на прямую ссылку исходного трека или поиск на предпочитаемом
            if (fromTrack != null && fromSvc != null) {
                val rel = runCatching { fromSvc.murglar.nodeResolver.getRelatedNodePaths(fromTrack) }.getOrNull()
                    ?.firstOrNull { it.type == NodeType.ARTIST }
                if (rel != null) {
                    withContext(Dispatchers.Main) { Nav.go(Screen.OpenPath(rel.path, rel.name)) }
                    return@launch
                }
            }
            val pref = Services.byId(Look.preferredService)?.id
            withContext(Dispatchers.Main) { Nav.go(Screen.Search(clean, pref)) }
        }
    }

    /**
     * Переход по названию трека: открывает альбом с этим треком на предпочитаемом сервисе (или карточку трека, если альбома нет).
     */
    fun openTrackInAlbum(track: BaseTrack) {
        val fromSvc = Services.forTrack(track)
        val prefId = Look.preferredService

        // Если трек уже с предпочитаемого сервиса — сразу открываем его альбом (или экран трека, если нет альбома)
        if (fromSvc?.id == prefId) {
            val albumRel = runCatching { fromSvc.murglar.nodeResolver.getRelatedNodePaths(track) }.getOrNull()
                ?.firstOrNull { it.type == NodeType.ALBUM }
            if (albumRel != null) {
                Nav.go(Screen.OpenPath(albumRel.path, track.albumName?.takeIf { it.isNotBlank() } ?: albumRel.name))
            } else {
                Nav.go(Screen.Track(track))
            }
            return
        }

        // Трек с другой площадки — ищем оригинал на предпочитаемом сервисе и открываем его альбом
        scope.launch {
            val pref = Services.byId(prefId)
            val match = if (pref != null) findBestTrack(pref, track.artists, track.title, track.durationMs) else null
            if (match != null && pref != null) {
                val albumRel = runCatching { pref.murglar.nodeResolver.getRelatedNodePaths(match) }.getOrNull()
                    ?.firstOrNull { it.type == NodeType.ALBUM }
                withContext(Dispatchers.Main) {
                    if (albumRel != null) Nav.go(Screen.OpenPath(albumRel.path, match.albumName?.takeIf { it.isNotBlank() } ?: albumRel.name))
                    else Nav.go(Screen.Track(match))
                }
                return@launch
            }
            // Fallback: альбом на исходном сервисе или страница трека
            val ownAlbum = fromSvc?.let { s ->
                runCatching { s.murglar.nodeResolver.getRelatedNodePaths(track) }.getOrNull()?.firstOrNull { it.type == NodeType.ALBUM }
            }
            withContext(Dispatchers.Main) {
                if (ownAlbum != null) Nav.go(Screen.OpenPath(ownAlbum.path, track.albumName?.takeIf { it.isNotBlank() } ?: ownAlbum.name))
                else Nav.go(Screen.Track(track))
            }
        }
    }

    /** Воспроизводит трек, найденный по тексту песни, через предпочитаемый сервис (с fallback на остальные площадки). */
    fun playFromLyricHit(hit: LyricSearch.Hit) {
        scope.launch {
            val services = orderedServices()
            for (s in services) {
                val found = findBestTrack(s, hit.artist, hit.title, hit.durationMs)
                if (found != null) {
                    withContext(Dispatchers.Main) {
                        Player.playList(listOf(found), 0, "По тексту")
                        BrainBus.wave()
                    }
                    return@launch
                }
            }
            withContext(Dispatchers.Main) {
                Toasts.shortNotify("Не нашёл «${hit.artist} — ${hit.title}» на площадках — открываю поиск")
                Nav.go(Screen.Search("${hit.artist} ${hit.title}"))
            }
        }
    }

    /** Открывает трек из поиска по тексту в альбоме предпочитаемого сервиса. */
    fun openLyricHitInAlbum(hit: LyricSearch.Hit) {
        scope.launch {
            for (s in orderedServices()) {
                val found = findBestTrack(s, hit.artist, hit.title, hit.durationMs)
                if (found != null) {
                    val albumRel = runCatching { s.murglar.nodeResolver.getRelatedNodePaths(found) }.getOrNull()
                        ?.firstOrNull { it.type == NodeType.ALBUM }
                    withContext(Dispatchers.Main) {
                        if (albumRel != null) Nav.go(Screen.OpenPath(albumRel.path, found.albumName?.takeIf { it.isNotBlank() } ?: albumRel.name))
                        else Nav.go(Screen.Track(found))
                    }
                    return@launch
                }
            }
            withContext(Dispatchers.Main) { Nav.go(Screen.Search("${hit.artist} ${hit.title}")) }
        }
    }

    private suspend fun findNode(service: Service, query: String, type: String, scorer: (Node) -> Int): Node? {
        val resolver = service.murglar.nodeResolver
        val root = runCatching {
            resolver.getRootNodes(true).firstOrNull { it.nodeParameters.isSearchable && it.nodeParameters.contentNodeType == type }
        }.getOrNull() ?: return null
        val list = runCatching {
            val sn = resolver.specifySearchableNode(root, query)
            resolver.getNodeContent(sn.nodePath, 0)
        }.getOrNull().orEmpty()
        return list.filter { it !is BaseTrack }.maxByOrNull(scorer)?.takeIf { scorer(it) >= 50 }
    }

    private suspend fun findBestTrack(service: Service, artist: String, title: String, durationMs: Long): BaseTrack? {
        val resolver = service.murglar.nodeResolver
        val root = runCatching {
            resolver.getRootNodes(true).firstOrNull { it.nodeParameters.isSearchable && it.nodeParameters.contentNodeType == NodeType.TRACK }
        }.getOrNull() ?: return null
        val q = "$artist $title".trim()
        val list = runCatching {
            val sn = resolver.specifySearchableNode(root, q)
            resolver.getNodeContent(sn.nodePath, 0).filterIsInstance<BaseTrack>()
        }.getOrNull().orEmpty()
        if (list.isEmpty()) return null
        val tNorm = TrackMatch.norm(title)
        val aNorm = TrackMatch.norm(artist)
        return list.maxByOrNull { t ->
            var s = 0
            val tn = TrackMatch.norm(t.title)
            val an = TrackMatch.norm(t.artists)
            if (tn == tNorm) s += 80 else if (tn.contains(tNorm) || tNorm.contains(tn)) s += 40
            if (an == aNorm) s += 60 else if (an.contains(aNorm) || aNorm.contains(an)) s += 35
            if (durationMs > 0 && t.durationMs > 0 && abs(t.durationMs - durationMs) <= 6000) s += 25
            s
        }?.takeIf { t ->
            val tn = TrackMatch.norm(t.title)
            tn.contains(tNorm) || tNorm.contains(tn)
        }
    }
}
