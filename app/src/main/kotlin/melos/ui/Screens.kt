package melos.ui

import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.hoverable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsHoveredAsState
import androidx.compose.ui.input.pointer.PointerIcon
import androidx.compose.ui.input.pointer.pointerHoverIcon
import androidx.compose.foundation.text.ClickableText
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.badmanners.murglar.lib.core.model.node.NamedPath
import com.badmanners.murglar.lib.core.model.node.Node
import com.badmanners.murglar.lib.core.model.node.Node.Companion.bestCoverUrl
import com.badmanners.murglar.lib.core.model.node.NodeType
import com.badmanners.murglar.lib.core.model.radio.BaseRadio
import com.badmanners.murglar.lib.core.model.track.BaseTrack
import melos.core.PageCache
import melos.download.Downloads
import melos.host.Services
import melos.host.Toasts
import melos.library.Library
import melos.library.Snap
import melos.library.snap
import melos.player.Player
import melos.player.Status
import kotlinx.coroutines.launch

// Постраничная загрузка содержимого узла, как в Murglar: страницы до пустой, следующие 1–2 страницы предзагружаются фоном заранее,
// поэтому при скролле треки подставляются мгновенно из памяти без пауз и спиннеров.
class NodeContent(val node: Node, private val prefetchPages: Int = 1) {
    val items = mutableStateListOf<Node>()
    var loading by mutableStateOf(false)
    var error by mutableStateOf<String?>(null)
    var page = 0
    var end by mutableStateOf(false)
    private val service = Services.forNode(node)
    private val resolver = service?.murglar?.nodeResolver
    val pageable = runCatching { node.nodeParameters.isPageable }.getOrDefault(false)

    // ключ кэша: сервис + узел + страница + аккаунт (аккаунт — хеш логина, чтобы чужой вход не читал чужой кэш)
    private val account = service?.murglar?.loginResolver?.let {
        if (!it.isLogged) "anon" else Integer.toHexString(it.loginInfo.hashCode())
    } ?: "anon"
    private fun pageKey(p: Int) = "page:${service?.id ?: "local"}:${node.nodePath}:${if (pageable) p else 0}:$account"

    private val knownPaths = HashSet<Any>()
    private val pageStarts = mutableMapOf<Int, Int>()
    private val pageSizes = mutableMapOf<Int, Int>()
    private val bgJob = kotlinx.coroutines.SupervisorJob()
    private val bg = kotlinx.coroutines.CoroutineScope(bgJob + kotlinx.coroutines.Dispatchers.IO)
    private val revalidated = java.util.concurrent.ConcurrentHashMap.newKeySet<Int>()
    private val prefetched = java.util.concurrent.ConcurrentHashMap<Int, List<Node>>()
    private val inFlight = java.util.concurrent.ConcurrentHashMap<Int, kotlinx.coroutines.CompletableDeferred<List<Node>?>>()
    private val prefetchRunning = java.util.concurrent.atomic.AtomicBoolean(false)
    @Volatile private var prefetchWoke = false
    private var wantMore = false
    private var lastPageSize = 0

    fun cancel() { bgJob.cancel() }

    /** Предзагрузка: просим следующую страницу заранее, чтобы скролл никогда не упирался в конец. */
    val prefetchAt get() = maxOf(20, (lastPageSize * 0.75f).toInt().coerceIn(20, 60))

    private fun apply(p: Int, list: List<Node>) {
        pageStarts[p] = items.size
        val fresh = ArrayList<Node>(list.size)
        for (it in list) if (knownPaths.add(it.nodePath)) fresh += it
        items += fresh; page++
        pageSizes[p] = fresh.size
        lastPageSize = fresh.size
        if (!pageable || fresh.isEmpty()) end = true
    }

    private fun revalidateInBackground(p: Int) {
        val resolver = resolver ?: return
        if (!revalidated.add(p)) return
        bg.launch {
            val fresh = runCatching { resolver.getNodeContent(node.nodePath, if (pageable) p else null) }.getOrNull() ?: return@launch
            val unique = fresh.distinctBy { it.nodePath }
            if (unique.isEmpty()) return@launch
            PageCache.put(pageKey(p), unique)
            if (prefetched.containsKey(p)) {
                prefetched[p] = unique
                return@launch
            }
            kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.Main) {
                val start = pageStarts[p] ?: return@withContext
                val addedCount = pageSizes[p] ?: return@withContext
                if (start > items.size || start + unique.size > items.size + 500) return@withContext
                val old = minOf(addedCount, items.size - start).coerceAtLeast(0)
                repeat(old) { items.removeAt(start) }
                items.addAll(start, unique)
                pageSizes[p] = unique.size
                for (it in unique) knownPaths.add(it.nodePath)
            }
        }
    }

    /** Загрузка страницы p на IO с дедупликацией параллельных запросов (кэш с диска -> сеть). */
    private suspend fun loadPageIo(p: Int, recordError: Boolean): List<Node>? {
        val resolver = resolver ?: return null
        prefetched[p]?.let { return it }
        val mine = kotlinx.coroutines.CompletableDeferred<List<Node>?>()
        val existing = inFlight.putIfAbsent(p, mine)
        if (existing != null) return existing.await()
        return try {
            val result = kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) {
                val cached = PageCache.get<List<Node>>(pageKey(p))
                if (!cached.isNullOrEmpty()) {
                    revalidateInBackground(p)
                    return@withContext cached
                }
                val fetched = runCatching { resolver.getNodeContent(node.nodePath, if (pageable) p else null) }
                    .onFailure { if (recordError) kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.Main) { error = it.message ?: it.javaClass.simpleName } }
                    .getOrNull()
                if (!fetched.isNullOrEmpty()) PageCache.put(pageKey(p), fetched)
                fetched
            }
            mine.complete(result)
            result
        } catch (e: kotlinx.coroutines.CancellationException) {
            mine.cancel(e)
            throw e
        } catch (t: Throwable) {
            mine.complete(null)
            if (recordError) error = t.message ?: t.javaClass.simpleName
            null
        } finally {
            inFlight.remove(p, mine)
        }
    }

    /** Последовательно подгружает следующие prefetchPages страниц в RAM на IO — безопасно для курсорных API и без пауз при скролле. */
    private fun schedulePrefetch() {
        if (!pageable || end || error != null || prefetchPages <= 0 || resolver == null) return
        prefetchWoke = true
        if (!prefetchRunning.compareAndSet(false, true)) return
        bg.launch {
            try {
                while (true) {
                    prefetchWoke = false
                    var target = page
                    val limit = page + prefetchPages
                    while (target < limit && !end && error == null) {
                        if (!prefetched.containsKey(target)) {
                            val list = loadPageIo(target, recordError = false) ?: break
                            prefetched[target] = list
                            if (list.isEmpty()) break
                        }
                        target++
                    }
                    if (!prefetchWoke) break
                }
            } finally {
                prefetchRunning.set(false)
                if (prefetchWoke && !end && error == null) schedulePrefetch()
            }
        }
    }

    suspend fun more() {
        if (resolver == null || end) return
        if (loading) { wantMore = true; return }
        val p = page
        // Быстрый путь (0 мс): страница уже предзагружена в памяти
        val ready = prefetched.remove(p)
        if (ready != null) {
            apply(p, ready)
            schedulePrefetch()
            if (wantMore && !end) { wantMore = false; more() }
            return
        }
        loading = true; error = null
        val list = loadPageIo(p, recordError = true)
        prefetched.remove(p)
        list?.let { apply(p, it) }
        loading = false
        if (error == null) schedulePrefetch()
        if (wantMore && !end && error == null) { wantMore = false; more() }
    }

    /** Ошибка не глушит автодогрузку: повтор — по кнопке или после её сброса. */
    val canAutoLoad get() = !end && error == null

    val tracks get() = items.filterIsInstance<BaseTrack>()
    val dirs get() = items.filter { it !is BaseTrack }
}

private fun typeLabel(t: String) = when (t) {
    NodeType.ALBUM -> "Альбом"; NodeType.ARTIST -> "Исполнитель"; NodeType.PLAYLIST -> "Плейлист"; NodeType.RADIO -> "Волна"
    NodeType.PODCAST -> "Подкаст"; NodeType.AUDIOBOOK -> "Аудиокнига"; else -> "Раздел"
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun NodeScreen(node: Node) {
    val p = pal
    val content = remember(node.nodePath) { NodeContent(node, prefetchPages = 2) }
    androidx.compose.runtime.DisposableEffect(content) { onDispose { content.cancel() } }
    val scope = rememberCoroutineScope()
    val service = Services.forNode(node)
    val related = remember(node.nodePath) { runCatching { service?.murglar?.nodeResolver?.getRelatedNodePaths(node) }.getOrNull().orEmpty() }
    LaunchedEffect(node.nodePath) { content.more() }
    // сортировка ≠ «как в сервисе»: фоном собираем все страницы (до 5000 треков), сортируем локально
    val sort = rememberTrackSort("node:${node.nodePath}")
    var collecting by remember { mutableStateOf(false) }
    val tracks = remember(content.items.size, sort.value) {
        if (sort.value.key == SortKey.SERVICE) content.tracks else content.tracks.sortedWith(trackComparator(sort.value))
    }
    val dirs = remember(content.items.size) { content.dirs }
    // На странице исполнителя автоматом подгружаем и показываем раздел «Популярные треки» без лишнего клика
    val artistPopularDir = remember(node.nodePath, dirs.size) {
        if (node.nodeType != NodeType.ARTIST || tracks.isNotEmpty()) null
        else dirs.firstOrNull { d ->
            val n = d.nodeName.lowercase()
            d.nodeParameters.contentNodeType == NodeType.TRACK && ("популяр" in n || "popular" in n || "топ" in n || "top" in n)
        } ?: dirs.firstOrNull { it.nodeParameters.contentNodeType == NodeType.TRACK }
    }
    val popularContent = remember(artistPopularDir?.nodePath) { artistPopularDir?.let { NodeContent(it, prefetchPages = 2) } }
    androidx.compose.runtime.DisposableEffect(popularContent) { onDispose { popularContent?.cancel() } }
    LaunchedEffect(popularContent) { popularContent?.more() }
    val activeTrackContent = popularContent ?: content
    LaunchedEffect(sort.value.key, activeTrackContent) {
        if (sort.value.key == SortKey.SERVICE) return@LaunchedEffect
        collecting = true
        var guard = 0
        while (activeTrackContent.canAutoLoad && activeTrackContent.tracks.size < 5000 && guard++ < 200) activeTrackContent.more()
        collecting = false
    }
    val popularTracks = remember(popularContent?.items?.size, sort.value) {
        val raw = popularContent?.tracks.orEmpty()
        if (sort.value.key == SortKey.SERVICE) raw else raw.sortedWith(trackComparator(sort.value))
    }
    val shownDirs = remember(dirs, artistPopularDir) {
        if (artistPopularDir == null) dirs else dirs.filter { it.nodePath != artistPopularDir.nodePath }
    }
    val context = node.nodeName

    // фильтр: по загруженным трекам мгновенно; совпадений мало — ждём паузу ввода (850 мс) и дополняем серверным поиском
    var filter by remember(node.nodePath) { mutableStateOf("") }
    val q = filter.trim()
    val allTracks = if (tracks.isNotEmpty()) tracks else popularTracks
    val filteredTracks = remember(allTracks, q) { if (q.isEmpty()) allTracks else allTracks.filter { trackMatches(it, q) } }
    val filteredDirs = remember(shownDirs, q) { if (q.isEmpty()) shownDirs else shownDirs.filter { nodeMatches(it, q) } }
    var supplement by remember(node.nodePath) { mutableStateOf<List<BaseTrack>>(emptyList()) }
    var supplementOn by remember(node.nodePath) { mutableStateOf(false) }
    LaunchedEffect(q, node.nodePath) {
        supplement = emptyList()
        if (q.length < 2) return@LaunchedEffect
        kotlinx.coroutines.delay(850)
        if (filteredTracks.size > 3) return@LaunchedEffect
        val s = service ?: return@LaunchedEffect
        val root = runCatching { s.murglar.nodeResolver.getRootNodes(true)
            .firstOrNull { it.nodeParameters.isSearchable && it.nodeParameters.contentNodeType == NodeType.TRACK } }.getOrNull() ?: return@LaunchedEffect
        supplementOn = true
        val found = runCatching {
            val sn = s.murglar.nodeResolver.specifySearchableNode(root, q)
            s.murglar.nodeResolver.getNodeContent(sn.nodePath, null).filterIsInstance<BaseTrack>()
        }.getOrDefault(emptyList())
        supplement = found.filter { t -> filteredTracks.none { it.mediaId == t.mediaId } }.take(10)
        supplementOn = false
    }

    val clipboard = LocalClipboardManager.current
    val directUrl = node.serviceUrl?.takeIf { it.startsWith("http") }
    var resolvedUrl by remember(node.nodePath, directUrl) { mutableStateOf(directUrl) }
    // «Мне нравится» в Яндекс Музыке — корневой узел без serviceUrl, подтягиваем его реальную ссылку (kind = 3)
    LaunchedEffect(node.nodePath, directUrl, service) {
        if (directUrl == null && node.nodeId == "myTracks" && service?.murglar is melos.builtin.yandex.YandexMurglar) {
            resolvedUrl = (service.murglar as melos.builtin.yandex.YandexMurglar).likedPlaylistUrl()
        }
    }
    val shareUrl = resolvedUrl
    val isPlaylistLike = node.nodeType == NodeType.PLAYLIST || (node.nodeId == "myTracks" && shareUrl != null)
    var copied by remember(node.nodePath) { mutableStateOf(false) }
    LaunchedEffect(copied) { if (copied) { kotlinx.coroutines.delay(1800); copied = false } }
    fun copyShareLink() {
        val u = shareUrl ?: return
        clipboard.setText(AnnotatedString(u))
        copied = true
        Toasts.shortNotify(if (isPlaylistLike) "Ссылка на плейлист скопирована" else "Ссылка скопирована")
    }

    ScrollList(
        Modifier.fillMaxSize(),
        onNearEnd = {
            scope.launch {
                if (content.canAutoLoad) content.more()
                if (popularContent != null && popularContent.canAutoLoad) popularContent.more()
            }
        },
        nearEndItems = activeTrackContent.prefetchAt,
    ) {
        item {
            androidx.compose.foundation.ContextMenuArea(items = {
                buildList {
                    if (filteredTracks.isNotEmpty()) {
                        add(androidx.compose.foundation.ContextMenuItem("Сохранить на устройство…") { saveToDevice(filteredTracks) })
                    }
                    if (shareUrl != null) {
                        add(androidx.compose.foundation.ContextMenuItem("Поделиться ссылкой") { copyShareLink() })
                        service?.let { s ->
                            add(androidx.compose.foundation.ContextMenuItem("Открыть в ${serviceNameIn[s.name] ?: s.name}") { melos.core.Browse.url(shareUrl) })
                        }
                    }
                    add(
                        if (melos.host.Pins.pinned(node)) androidx.compose.foundation.ContextMenuItem("Открепить") { melos.host.Pins.toggle(node) }
                        else androidx.compose.foundation.ContextMenuItem("Закрепить") { melos.host.Pins.toggle(node); Toasts.shortNotify("Закреплено на Главной") }
                    )
                }
            }) {
                BoxWithConstraints(Modifier.fillMaxWidth().padding(bottom = 16.dp).enter(0, node.nodePath)) {
                    val narrow = maxWidth < 460.dp
                    // Обложка занимает всю высоту левой части шапки; лишние дублирующие кнопки плеера убраны
                    val coverSize = when {
                        narrow -> 168.dp
                        maxWidth < 680.dp -> 184.dp
                        else -> 208.dp
                    }
                    val headerInfo: @Composable (Modifier) -> Unit = { colMod ->
                        Column(colMod, verticalArrangement = Arrangement.spacedBy(8.dp)) {
                            Row2(gap = 6.dp) {
                                Cap(typeLabel(node.nodeType))
                                service?.let { s ->
                                    Row2(
                                        Modifier
                                            .clip(R.sm)
                                            .clickable(shareUrl != null) { shareUrl?.let { melos.core.Browse.url(it) } }
                                            .then(if (shareUrl != null) Modifier.pointerHoverIcon(PointerIcon.Hand) else Modifier)
                                            .padding(horizontal = 4.dp, vertical = 2.dp),
                                        gap = 4.dp,
                                    ) {
                                        ServiceLogo(s.id, 14.dp); Txt(s.name, color = p.muted, style = T.small)
                                    }
                                }
                            }
                            Txt(node.nodeName, style = if (narrow) T.h1.copy(fontSize = 24.sp, lineHeight = 28.sp) else T.h1, maxLines = 2)
                            node.nodeSummary?.takeIf { it.isNotBlank() }?.let { Txt(it, color = p.muted, style = T.body, maxLines = 3) }
                            if (filteredTracks.isNotEmpty() || related.isNotEmpty() || shareUrl != null) FlowRow(
                                Modifier.padding(top = 4.dp),
                                horizontalArrangement = Arrangement.spacedBy(6.dp),
                                verticalArrangement = Arrangement.spacedBy(6.dp),
                            ) {
                                if (filteredTracks.isNotEmpty()) {
                                    Pill("Скачать", icon = Ic.download) { saveToDevice(filteredTracks) }
                                }
                                if (shareUrl != null) {
                                    Pill(
                                        text = if (copied) "Ссылка скопирована" else "Поделиться",
                                        on = copied,
                                        icon = if (copied) Ic.check else Ic.share,
                                        onClick = ::copyShareLink,
                                    )
                                }
                                related.forEach { r -> Pill(r.name, icon = relIcon(r)) { Nav.go(Screen.OpenPath(r.path, r.name)) } }
                            }
                            if (collecting) Txt("собираю все треки…", color = p.muted, style = T.small)
                        }
                    }
                    if (narrow) {
                        Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(14.dp)) {
                            Cover(node.bestCoverUrl, coverSize, shape = R.lg, round = node.nodeType == NodeType.ARTIST,
                                fallback = if (node.nodeType == NodeType.ARTIST) Ic.user else Ic.disc)
                            headerInfo(Modifier.fillMaxWidth())
                        }
                    } else {
                        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(20.dp), verticalAlignment = Alignment.CenterVertically) {
                            Cover(node.bestCoverUrl, coverSize, shape = R.lg, round = node.nodeType == NodeType.ARTIST,
                                fallback = if (node.nodeType == NodeType.ARTIST) Ic.user else Ic.disc)
                            headerInfo(Modifier.weight(1f))
                        }
                    }
                }
            }
        }
        val showFilter = allTracks.size + shownDirs.size > 4 || filter.isNotEmpty()
        val showSort = allTracks.isNotEmpty() && node.nodeType != NodeType.ALBUM
        if (showFilter || showSort) item(key = "filter") {
            Row(Modifier.fillMaxWidth().padding(bottom = 10.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                if (showFilter) FilterField(filter, { filter = it; ListFilter.text = it }, Modifier.weight(1f), placeholder = "Фильтр по названию, исполнителю, альбому")
                else Spacer(Modifier.weight(1f))
                if (showSort) SortPill(sort, alignEnd = true)
            }
        }
        if (filteredDirs.isEmpty() && filteredTracks.isEmpty() && (content.loading || popularContent?.loading == true)) item(key = "skeleton") { SkeletonRows(10) }
        if (filteredDirs.isNotEmpty()) item {
            FlowRow(Modifier.fillMaxWidth().padding(bottom = 10.dp), horizontalArrangement = Arrangement.spacedBy(6.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                filteredDirs.forEachIndexed { i, d ->
                    if (d.bestCoverUrl == null && d.nodeType == NodeType.NODE) Pill(d.nodeName, icon = if (d.nodeParameters.contentNodeType == NodeType.ALBUM) Ic.disc else Ic.user) { openNode(d) }
                    else NodeCard(d, index = i) { openNode(d) }
                }
            }
        }
        if (artistPopularDir != null && (filteredTracks.isNotEmpty() || popularContent?.loading == true)) {
            item(key = "artist-pop-h") { Cap(artistPopularDir.nodeName, Modifier.padding(top = 4.dp, bottom = 6.dp)) }
            if (popularContent?.loading == true && filteredTracks.isEmpty()) item(key = "artist-pop-sk") { SkeletonRows(6) }
        }
        itemsIndexed(filteredTracks, key = { _, t -> t.nodePath.toString() }) { i, t ->
            TrackRow(t, i, { Player.playList(filteredTracks, i, context) }, showCover = node.nodeType != NodeType.ALBUM, query = q)
        }
        // мало совпадений в списке — серверное дополнение из поиска этого сервиса
        if (q.length >= 2 && (supplementOn || supplement.isNotEmpty())) {
            item(key = "sup-h") {
                Row2(Modifier.padding(top = 12.dp, bottom = 4.dp)) {
                    Cap("Похоже, из поиска ${service?.name ?: ""}")
                }
            }
            if (supplement.isEmpty()) item(key = "sup-l") { Txt("Ищу на ${service?.name ?: "сервисе"}…", Modifier.padding(8.dp), p.muted, T.small) }
            itemsIndexed(supplement, key = { _, t -> "sup${t.mediaId}" }) { i, t ->
                TrackRow(t, i, { Player.playList(supplement, i, "Поиск: $q") }, query = q)
            }
        }
        item { Footer(content) { scope.launch { content.more() } } }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun TrackScreen(track: BaseTrack) {
    val p = pal
    val current by Player.current.collectAsState()
    val service = Services.forTrack(track)
    val resolver = service?.murglar?.nodeResolver
    val related = remember(track.mediaId) { runCatching { resolver?.getRelatedNodePaths(track) }.getOrNull().orEmpty() }
    val lists = remember(track.mediaId) { mutableStateListOf<Pair<NamedPath, NodeContent>>() }
    val favs by Library.favorites.items.collectAsState()
    val serviceLikes by melos.library.ServiceLikes.ids.collectAsState()
    val liked = track.mediaId in serviceLikes || favs.any { it.mediaId == track.mediaId }
    androidx.compose.runtime.DisposableEffect(track.mediaId) {
        onDispose { lists.forEach { it.second.cancel() } }
    }
    LaunchedEffect(track.mediaId) {
        lists.forEach { it.second.cancel() }
        lists.clear()
        // сначала похожие, потом альбом — как на страницах треков в сервисах
        for (r in related.filter { it.type == NodeType.TRACK } + related.filter { it.type == NodeType.ALBUM }) {
            val node = runCatching { resolver!!.getNode(r.path) }.onFailure { melos.host.Log.w("Track", "${r.name}: ${it.message}") }.getOrNull() ?: continue
            val c = NodeContent(node, prefetchPages = 0)
            lists += r to c
            c.more()
        }
    }
    val similar = lists.firstOrNull { it.first.type == NodeType.TRACK }?.second?.tracks.orEmpty()

    ScrollList(Modifier.fillMaxSize()) {
        item {
            BoxWithConstraints(Modifier.fillMaxWidth().padding(bottom = 12.dp).enter(0, track.mediaId)) {
                val narrow = maxWidth < 500.dp
                val coverSize = when {
                    narrow -> 176.dp
                    maxWidth < 640.dp -> 176.dp
                    else -> 212.dp
                }
                val infoBlock: @Composable (Modifier) -> Unit = { colMod ->
                    Column(colMod, verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        val svcUrl = track.serviceUrl?.takeIf { it.startsWith("http") }
                        Row2(gap = 6.dp) {
                            Cap("Трек")
                            service?.let { s ->
                                // бейдж сервиса кликабелен — это и есть «открыть в сервисе», отдельной кнопки не нужно
                                Row2(Modifier.clip(R.sm).clickable(svcUrl != null) { svcUrl?.let { u -> melos.core.Browse.url(u) } }.padding(horizontal = 4.dp, vertical = 2.dp), gap = 4.dp) {
                                    ServiceLogo(s.id, 14.dp); Txt(s.name, color = p.muted, style = T.small)
                                }
                            }
                        }
                        Txt(track.fullTitle, style = T.h1.copy(fontSize = if (narrow) 22.sp else 26.sp, lineHeight = if (narrow) 27.sp else 31.sp), maxLines = 2)
                        val artists = remember(track.mediaId, track.artists) { SmartNav.splitArtists(track.artists) }
                        val albumName = track.albumName?.takeIf { it.isNotBlank() }
                        val albumRel = related.firstOrNull { it.type == NodeType.ALBUM }
                        val yearStr = track.albumReleaseDate?.year?.toString()
                        FlowRow(
                            Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                            verticalArrangement = Arrangement.spacedBy(6.dp),
                            itemVerticalAlignment = Alignment.CenterVertically,
                        ) {
                            artists.forEachIndexed { idx, name ->
                                if (idx > 0) Txt("·", color = p.muted, style = T.small)
                                val aSrc = remember(track.mediaId, name) { MutableInteractionSource() }
                                val aHover by aSrc.collectIsHoveredAsState()
                                Txt(
                                    name,
                                    color = if (aHover) p.acc else p.txt,
                                    style = T.small.copy(fontWeight = FontWeight.Medium),
                                    modifier = Modifier
                                        .clip(R.sm)
                                        .hoverable(aSrc)
                                        .clickable(aSrc, null) { SmartNav.openArtist(name, track) }
                                        .pointerHoverIcon(PointerIcon.Hand),
                                )
                            }
                            if (albumName != null) {
                                if (artists.isNotEmpty()) Txt("·", color = p.muted, style = T.small)
                                val alSrc = remember(track.mediaId, albumName) { MutableInteractionSource() }
                                val alHover by alSrc.collectIsHoveredAsState()
                                Txt(
                                    albumName,
                                    color = if (alHover) p.acc else p.muted,
                                    style = T.small,
                                    modifier = Modifier
                                        .clip(R.sm)
                                        .hoverable(alSrc)
                                        .clickable(alSrc, null) {
                                            if (albumRel != null) Nav.go(Screen.OpenPath(albumRel.path, albumName))
                                            else SmartNav.openTrackInAlbum(track)
                                        }
                                        .pointerHoverIcon(PointerIcon.Hand),
                                )
                            }
                            if (yearStr != null) {
                                Txt("·", color = p.muted, style = T.small)
                                Txt(yearStr, color = p.muted, style = T.small)
                            }
                            track.genre?.takeIf { it.isNotBlank() }?.let { g -> MetaTag(g) }
                            if (track.durationMs > 0) MetaTag(fmt(track.durationMs), num = true)
                        }
                        track.subtitle?.takeIf { it.isNotBlank() }?.let { Txt(it, color = p.warn, style = T.small) }
                        // Единая строка действий: акцентная кнопка «Слушать» + ровный ряд круглых иконочных кнопок
                        val st by Player.status.collectAsState()
                        val playingNow = current?.mediaId == track.mediaId && st == Status.PLAYING
                        FlowRow(
                            Modifier.padding(top = 4.dp),
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            verticalArrangement = Arrangement.spacedBy(8.dp),
                            itemVerticalAlignment = Alignment.CenterVertically,
                        ) {
                            if (playingNow) {
                                Box(Modifier.heightIn(min = 42.dp).padding(end = 4.dp), contentAlignment = Alignment.CenterStart) {
                                    Row2(gap = 8.dp) { Bars(true, p.acc); Txt("Играет", color = p.acc, style = T.body.copy(fontWeight = FontWeight.SemiBold, fontSize = 15.sp)) }
                                }
                            } else {
                                PrimaryButton("Слушать", { Player.playList(listOf(track) + similar.filter { it.mediaId != track.mediaId }, 0, track.title); BrainBus.wave() }, icon = Ic.play)
                                RoundButton(Ic.playNext, { Player.playNext(track) }, size = 42.dp, iconSize = 18.dp)
                                RoundButton(Ic.plus, { Player.enqueue(listOf(track)) }, size = 42.dp, iconSize = 18.dp)
                                RoundButton(if (liked) Ic.heartOn else Ic.heart, { Player.toggleLike(track); if (!liked) BrainBus.heart() }, size = 42.dp, iconSize = 18.dp, active = liked, shape = androidx.compose.foundation.shape.CircleShape)
                            }
                            Btn("Скачать", { saveToDevice(listOf(track)) }, icon = Ic.download)
                        }
                        val links = related.filter { it.type != NodeType.TRACK && it.type != NodeType.ALBUM }
                        if (links.isNotEmpty()) FlowRow(
                            Modifier.padding(top = 2.dp),
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            verticalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            links.forEach { r -> Pill(r.name, icon = relIcon(r)) { Nav.go(Screen.OpenPath(r.path, r.name)) } }
                        }
                    }
                }
                if (narrow) {
                    Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(14.dp)) {
                        Cover(track.bigCoverUrl ?: track.smallCoverUrl, coverSize, shape = R.lg)
                        infoBlock(Modifier.fillMaxWidth())
                    }
                } else {
                    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(22.dp), verticalAlignment = Alignment.CenterVertically) {
                        Cover(track.bigCoverUrl ?: track.smallCoverUrl, coverSize, shape = R.lg)
                        infoBlock(Modifier.weight(1f))
                    }
                }
            }
        }
        lists.forEach { (r, c) ->
            val album = r.type == NodeType.ALBUM
            val title = if (album) "Из альбома «${r.name}»" else r.name
            item(key = "h${r.path}") {
                // Без двойного полупрозрачного p.card: тонкий разделитель и чистый заголовок секции
                Column(Modifier.fillMaxWidth().padding(top = 10.dp, bottom = 6.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    Box(Modifier.fillMaxWidth().height(1.dp).background(p.bd.copy(alpha = if (p.dark) 0.28f else 0.55f)))
                    Row2(Modifier.fillMaxWidth().padding(horizontal = 4.dp)) {
                        Cap(title)
                        Spacer(Modifier.weight(1f))
                        if (c.items.isNotEmpty()) Pill(if (album) "Открыть альбом" else "Все", icon = Ic.right) { Nav.go(Screen.Open(c.node)) }
                    }
                }
            }
            val tracks = c.tracks
            val shown = if (album) tracks else tracks.take(10)
            itemsIndexed(shown, key = { _, t -> "${r.path}/${t.nodePath}" }) { i, t ->
                TrackRow(t, i, { Player.playList(tracks, i, title) }, showCover = !album)
            }
            if (c.loading && c.items.isEmpty()) item(key = "l${r.path}") { SkeletonRows(5) }
            c.error?.let { e -> item(key = "e${r.path}") { Txt(e, Modifier.padding(8.dp), p.critical, T.small, maxLines = 3) } }
        }
    }
}

// «Открыть в Яндекс Музыке / VK Музыке» — предложный падеж для кнопок и подсказок
internal val serviceNameIn = mapOf("Яндекс Музыка" to "Яндекс Музыке", "VK Музыка" to "VK Музыке")

private fun relIcon(r: NamedPath) = when (r.type) { NodeType.ARTIST -> Ic.user; NodeType.ALBUM -> Ic.disc; NodeType.RADIO -> Ic.wave; else -> Ic.link }

@Composable
fun Footer(content: NodeContent, onRetry: () -> Unit) {
    val p = pal
    Box(Modifier.fillMaxWidth().padding(vertical = 14.dp), contentAlignment = Alignment.Center) {
        when {
            content.loading -> Txt("Загружаю…", color = p.muted, style = T.small)
            content.error != null -> Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Txt(content.error!!, color = p.critical, style = T.small, maxLines = 4)
                val s = Services.forNode(content.node)
                if (s != null && !s.murglar.loginResolver.isLogged && s.murglar.loginResolver.credentialsLoginVariants.isNotEmpty())
                    Btn("Войти в ${s.name}", { Nav.loginFor = s.id; Nav.sheet = Sheet.SETTINGS })
                Btn("Повторить", onRetry, icon = Ic.refresh)
            }
            content.items.isEmpty() && content.end -> Txt("Здесь пусто", color = p.muted, style = T.small)
            // конец списка без пустоты — ничего лишнего: следующая страница подгружается сама
        }
    }
}

// Узел по пути (из «Похожие», ссылок на альбом/исполнителя): сначала getNode, потом как обычно.
@Composable
fun PathScreen(s: Screen.OpenPath) {
    var node by remember(s.path) { mutableStateOf<Node?>(null) }
    var err by remember(s.path) { mutableStateOf<String?>(null) }
    LaunchedEffect(s.path) {
        runCatching { Services.forPath(s.path)!!.murglar.nodeResolver.getNode(s.path) }
            .onSuccess {
                if (it is BaseRadio) { Player.playRadio(it); BrainBus.wave(1.2f); Nav.drop() } else node = it
            }
            .onFailure { err = it.message ?: "Не открылось" }
    }
    when {
        node != null -> NodeScreen(node!!)
        err != null -> Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { Empty(err!!) }
        else -> Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { Txt("Открываю «${s.title}»…", color = pal.muted) }
    }
}

// Избранное и история: слепки показываем сразу, живые треки получаем при запуске.
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun SnapScreen(title: String, hint: String, snaps: List<Snap>, onRemove: (Snap) -> Unit, onClear: (() -> Unit)? = null) {
    val p = pal
    val scope = rememberCoroutineScope()
    // «дата добавления» — исходный порядок (новые сверху); остальное сортируем локально
    val sort = rememberTrackSort("history:$title")
    val sorted = remember(snaps, sort.value) {
        if (sort.value.key == SortKey.SERVICE) snaps else snaps.sortedWith(snapComparator(sort.value))
    }
    var filter by remember(title) { mutableStateOf("") }
    val q = filter.trim()
    val shown = remember(sorted, q) { if (q.isEmpty()) sorted else sorted.filter { Library.matches(it, q) } }
    fun play(from: Int) {
        if (from !in shown.indices) return
        val targetId = shown[from].mediaId
        val list = shown
        scope.launch {
            val tracks = Library.resolve(list)
            if (tracks.isEmpty()) { Toasts.error("Сервисы этих треков сейчас недоступны"); return@launch }
            val start = tracks.indexOfFirst { it.mediaId == targetId }.coerceAtLeast(0)
            Player.playList(tracks, start, title); BrainBus.wave()
        }
    }
    ScrollList(Modifier.fillMaxSize()) {
        item {
            Column(Modifier.padding(bottom = 12.dp).enter(0, title), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        Txt(title, style = T.h1)
                        Txt(if (snaps.isEmpty()) hint else tracksCount(snaps.size), color = p.muted, style = T.small)
                    }
                    if (snaps.isNotEmpty()) {
                        SortPill(sort, alignEnd = true)
                        if (shown.isNotEmpty()) {
                            Btn("Скачать", {
                                val list = shown
                                scope.launch {
                                    val tracks = Library.resolve(list)
                                    if (tracks.isEmpty()) Toasts.error("Сервисы этих треков сейчас недоступны")
                                    else saveToDevice(tracks)
                                }
                            }, icon = Ic.download)
                        }
                        onClear?.let { RoundButton(Ic.x, it, size = 38.dp, iconSize = 16.dp, tint = p.critical) }
                    }
                }
                if (snaps.size > 4 || filter.isNotEmpty()) FilterField(filter, { filter = it }, placeholder = "Поиск")
            }
        }
        itemsIndexed(shown, key = { _, s -> s.mediaId }) { i, s ->
            SnapRow(s, i, { play(i) }, { onRemove(s) }, onDownload = {
                scope.launch {
                    val tracks = Library.resolve(listOf(s))
                    if (tracks.isEmpty()) Toasts.error("Сервис этого трека сейчас недоступен")
                    else saveToDevice(tracks)
                }
            }, query = q)
        }
    }
}

@Composable
fun SnapRow(s: Snap, i: Int, onPlay: () -> Unit, onRemove: () -> Unit, onDownload: (() -> Unit)? = null, query: String = "") {
    val p = pal
    val current by Player.current.collectAsState()
    val isCur = current?.mediaId == s.mediaId
    val src = remember { MutableInteractionSource() }
    val hovered by src.collectIsHoveredAsState()
    Row(Modifier.fillMaxWidth().heightIn(min = 56.dp).clip(R.md)
        .background(when { isCur -> p.acc.copy(alpha = .10f); hovered -> p.txt.copy(alpha = .05f); else -> androidx.compose.ui.graphics.Color.Transparent })
        .hoverable(src).clickable(onClick = onPlay).pointerHoverIcon(PointerIcon.Hand).padding(horizontal = 8.dp, vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
        Cover(s.cover, 40.dp)
        Column(Modifier.weight(1f)) {
            Txt(highlighted(s.title, query, p.acc), color = if (isCur) p.acc else p.txt, style = T.body.copy(fontWeight = FontWeight.Medium))
            Txt(highlighted(listOfNotNull(s.artists.ifEmpty { null }, Services.byId(s.service)?.name).joinToString(" · "), query, p.acc), color = p.muted, style = T.small)
        }
        if (hovered) Row2(gap = 0.dp) {
            if (onDownload != null && !melos.download.DownloadIndex.has(s.mediaId)) {
                IconBtn(Ic.download, onDownload, size = 15.dp)
            }
            IconBtn(Ic.x, onRemove, size = 14.dp)
        } else Box(Modifier.width(40.dp))
        Box(Modifier.width(44.dp), contentAlignment = Alignment.CenterEnd) {
            Txt(if (s.durationMs > 0) fmt(s.durationMs) else "LIVE", color = p.muted, style = T.num)
        }
    }
}

@Composable
fun DownloadsScreen() {
    val p = pal
    val states by Downloads.states.collectAsState()
    ScrollList(Modifier.fillMaxSize()) {
        item {
            Column(Modifier.padding(bottom = 12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Txt("Загрузки", style = T.h1)
                Txt(Downloads.folder.path, color = p.muted, style = T.num)
                Row2 {
                    Btn("Открыть папку", { Downloads.folder.mkdirs(); melos.core.Browse.dir(Downloads.folder) }, icon = Ic.folder)
                }
            }
        }
        if (states.isEmpty()) item { Empty("Скачанное появится здесь") }
        states.entries.reversed().forEachIndexed { i, (id, st) ->
            item(key = id) {
                Row(Modifier.fillMaxWidth().padding(8.dp), horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.CenterVertically) {
                    Icon(Ic.download, p.muted, size = 15.dp)
                    Txt(when (st) { is Downloads.State.Done -> st.file.name; else -> id }, Modifier.weight(1f))
                    when (st) {
                        is Downloads.State.Running -> Txt("${(st.progress * 100).toInt()}%", color = p.acc, style = T.num)
                        is Downloads.State.Done -> Txt("готово", color = p.ok, style = T.small)
                        is Downloads.State.Failed -> Txt(st.reason, color = p.critical, style = T.small)
                    }
                }
            }
        }
    }
}

// медиатека — микс лайков сервисов и избранного Melos, повторы убраны; разделы сервисов — в их меню
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun LibraryScreen() {
    val p = pal
    val liked by melos.library.ServiceLikes.all.collectAsState()
    val loading by melos.library.ServiceLikes.loading.collectAsState()
    val favs by Library.favorites.items.collectAsState()
    val offline by melos.host.NetStatus.offline.collectAsState()
    val offlineSnaps by Library.offlineSnaps.collectAsState()
    var favTracks by remember { mutableStateOf<List<BaseTrack>>(emptyList()) }
    LaunchedEffect(favs, offline) { if (!offline) favTracks = runCatching { Library.resolve(favs) }.getOrDefault(emptyList()) }
    val sources = remember(liked, favTracks) {
        liked.filter { it.tracks.isNotEmpty() }.map { it.service.name to it.tracks } +
            listOfNotNull(favTracks.takeIf { it.isNotEmpty() }?.let { "Избранное Melos" to it })
    }
    val mix = remember(sources) {
        val seen = HashSet<String>(); val out = ArrayList<BaseTrack>()
        val its = sources.map { it.second.iterator() }
        while (its.any { it.hasNext() }) for (it in its) if (it.hasNext()) { val t = it.next(); if (seen.add(t.mediaId)) out += t }
        out
    }
    LaunchedEffect(mix) { if (!offline) Library.cacheOffline(mix.map { it.snap() }) }

    // строка Медиатеки: с сетью — трек из сервисов; без сети — скачанное живым файлом, остальное серым
    data class Row(val snap: Snap, val track: BaseTrack?)
    val rows = remember(offline, mix, offlineSnaps) {
        if (!offline) {
            mix.map { t -> Row(t.snap(), t) }
        } else {
            val downloaded = melos.download.DownloadIndex.all()
            val dlIds = downloaded.mapTo(HashSet(downloaded.size)) { it.snap.mediaId }
            val snaps = downloaded.map { it.snap } + offlineSnaps.filter { it.mediaId !in dlIds }.distinctBy { it.mediaId }
            snaps.distinctBy { it.mediaId }.map { snap -> Row(snap, Library.offlineTrackBuilder?.invoke(snap)) }
        }
    }
    // поиск: от 2 символов, короткий дебаунс — список локальный, фильтр бесплатный
    var query by remember { mutableStateOf("") }
    var q2 by remember { mutableStateOf("") }
    var onlyDownloaded by remember { mutableStateOf(false) }
    LaunchedEffect(query) { kotlinx.coroutines.delay(150); q2 = query.trim() }
    val shown = remember(rows, q2) {
        if (q2.length < 2) rows else rows.filter { Library.matches(it.snap, q2) }
    }
    val sort = rememberTrackSort("library")
    val visible = remember(shown, onlyDownloaded, sort.value) {
        val base = if (onlyDownloaded) shown.filter { it.track != null } else shown
        if (sort.value.key == SortKey.SERVICE) base else base.sortedWith { x, y -> snapComparator(sort.value).compare(x.snap, y.snap) }
    }

    Column(Modifier.fillMaxSize()) {
        ScrollList(Modifier.weight(1f)) {
            item {
                Column(Modifier.padding(bottom = 12.dp).enter(0, "lib"), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
                            Txt("Медиатека", style = T.h1)
                            if (!offline) {
                                val sub = if (sources.isEmpty()) "Войдите в сервис, чтобы загрузить медиатеку"
                                else "${tracksCount(mix.size)} · " + sources.joinToString(" · ") { (name, list) -> "$name ${list.size}" }
                                Txt(sub, color = p.muted, style = T.small, maxLines = 2)
                            }
                        }
                        SortPill(sort, alignEnd = true)
                        if (!offline && visible.any { it.track != null }) {
                            Btn("Скачать", { saveToDevice(visible.mapNotNull { it.track }) }, icon = Ic.download)
                        }
                        if (!offline) RoundButton(Ic.refresh, { melos.library.ServiceLikes.refresh() }, size = 38.dp, iconSize = 17.dp)
                    }
                    if (offline) {
                        Row(Modifier.fillMaxWidth().clip(R.md).background(p.warn.copy(alpha = .12f)).padding(horizontal = 12.dp, vertical = 9.dp),
                            horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                            Icon(Ic.wave, p.warn, size = 16.dp)
                            Txt("Нет сети — показаны скачанные", color = p.txt.copy(alpha = .9f), style = T.small)
                        }
                    }
                    // Поиск и фильтр «Все / Скачано» в одной ровной строке
                    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        if (rows.size > 4 || query.isNotEmpty()) {
                            FilterField(query, { query = it }, Modifier.weight(1f), placeholder = "Поиск в медиатеке")
                        } else {
                            Spacer(Modifier.weight(1f))
                        }
                        Seg(listOf(false to "Все", true to "Скачано"), onlyDownloaded, { onlyDownloaded = it }, small = true)
                    }
                }
            }
            if (loading && mix.isEmpty() && !offline) item { SkeletonRows(8) }
            itemsIndexed(visible, key = { _, r -> r.snap.mediaId }) { i, r ->
                if (r.track != null) TrackRow(r.track, i, {
                    val playable = visible.mapNotNull { it.track }
                    Player.playList(playable, playable.indexOfFirst { it.mediaId == r.track!!.mediaId }.coerceAtLeast(0), "Медиатека")
                }, query = q2)
                else Row(Modifier.fillMaxWidth().padding(horizontal = 8.dp, vertical = 6.dp).alpha(0.45f),
                    horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.CenterVertically) {
                    Cover(r.snap.cover, 40.dp)
                    Column(Modifier.weight(1f)) {
                        Txt(highlighted(r.snap.title, q2, p.acc), style = T.body.copy(fontWeight = FontWeight.Medium))
                        Txt(highlighted(r.snap.artists, q2, p.acc), color = p.muted, style = T.small)
                    }
                    Txt("не скачано", color = p.muted, style = T.small)
                }
            }
        }
    }
}
