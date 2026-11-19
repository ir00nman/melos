package melos.ui

import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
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
import androidx.compose.ui.text.font.FontWeight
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
import androidx.compose.ui.window.Popup
import kotlinx.coroutines.launch

// Постраничная загрузка содержимого узла, как в Murglar: страницы до пустой, следующая — сама, когда докрутили.
// Страница, уже лежащая в кэше, показывается мгновенно, свежие данные приходят фоном и тихо подменяют кэш.
class NodeContent(val node: Node) {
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

    private val pageSizes = mutableListOf<Int>()
    private val bg = kotlinx.coroutines.CoroutineScope(kotlinx.coroutines.SupervisorJob() + kotlinx.coroutines.Dispatchers.IO)
    private val revalidated = mutableSetOf<Int>()
    private var wantMore = false
    private var lastPageSize = 0

    /** Предзагрузка: следующая страница просится, когда докрутили до ~60% текущей. */
    val prefetchAt get() = if (lastPageSize > 8) (lastPageSize * 0.4f).toInt().coerceIn(6, 30) else 6

    private fun apply(list: List<Node>) {
        val known = items.map { it.nodePath }.toSet()
        val fresh = list.filter { it.nodePath !in known }
        items += fresh; page++
        pageSizes += fresh.size
        lastPageSize = fresh.size
        if (!pageable || fresh.isEmpty()) end = true
    }

    private suspend fun fetch(p: Int): List<Node>? =
        runCatching { resolver!!.getNodeContent(node.nodePath, if (pageable) p else null) }
            .onFailure { error = it.message ?: it.javaClass.simpleName }.getOrNull()

    suspend fun more() {
        val resolver = resolver ?: return
        if (end) return
        if (loading) { wantMore = true; return }                 // затянувшаяся загрузка — запросим и следующую пачкой
        loading = true; error = null
        val p = page
        val cached = PageCache.get<List<Node>>(pageKey(p))
        if (!cached.isNullOrEmpty()) {
            val start = items.size
            apply(cached)
            loading = false
            if (p !in revalidated) {                             // фон: сверяем кэш с сервисом, подмена без прыжков списка
                revalidated += p
                bg.launch(kotlinx.coroutines.Dispatchers.Main) {
                    val fresh = runCatching { resolver.getNodeContent(node.nodePath, if (pageable) p else null) }.getOrNull() ?: return@launch
                    val unique = fresh.distinctBy { it.nodePath }
                    if (unique.isEmpty() || start + unique.size > items.size + 500) return@launch
                    val old = minOf(cached.size, items.size - start).coerceAtLeast(0)
                    repeat(old) { items.removeAt(start) }
                    items.addAll(start, unique)
                }
            }
            if (wantMore && !end) { wantMore = false; more() }
            return
        }
        val list = fetch(p)
        list?.let { PageCache.put(pageKey(p), it); apply(it) }
        loading = false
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
    val content = remember(node.nodePath) { NodeContent(node) }
    val scope = rememberCoroutineScope()
    val service = Services.forNode(node)
    val related = remember(node.nodePath) { runCatching { service?.murglar?.nodeResolver?.getRelatedNodePaths(node) }.getOrNull().orEmpty() }
    LaunchedEffect(node.nodePath) { content.more() }
    // сортировка ≠ «как в сервисе»: фоном собираем все страницы (до 5000 треков), сортируем локально
    val sort = rememberTrackSort("node:${node.nodePath}")
    var collecting by remember { mutableStateOf(false) }
    LaunchedEffect(sort.value.key, content) {
        if (sort.value.key == SortKey.SERVICE) return@LaunchedEffect
        collecting = true
        var guard = 0
        while (content.canAutoLoad && content.tracks.size < 5000 && guard++ < 200) content.more()
        collecting = false
    }
    val tracks = remember(content.items.size, sort.value) {
        if (sort.value.key == SortKey.SERVICE) content.tracks else content.tracks.sortedWith(trackComparator(sort.value))
    }
    val dirs = content.dirs
    val context = node.nodeName

    // фильтр: по загруженным трекам мгновенно; совпадений мало — дополняем серверным поиском сервиса (450 мс, от 2 символов)
    var filter by remember(node.nodePath) { mutableStateOf("") }
    val q = filter.trim()
    val filteredTracks = remember(tracks, q) { if (q.isEmpty()) tracks else tracks.filter { trackMatches(it, q) } }
    val filteredDirs = remember(dirs, q) { if (q.isEmpty()) dirs else dirs.filter { nodeMatches(it, q) } }
    var supplement by remember(node.nodePath) { mutableStateOf<List<BaseTrack>>(emptyList()) }
    var supplementOn by remember(node.nodePath) { mutableStateOf(false) }
    LaunchedEffect(q, node.nodePath) {
        supplement = emptyList()
        if (q.length < 2) return@LaunchedEffect
        kotlinx.coroutines.delay(450)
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

    ScrollList(Modifier.fillMaxSize(), onNearEnd = { if (content.canAutoLoad) scope.launch { content.more() } }, nearEndItems = content.prefetchAt) {
        item(key = "filter") {
            FilterField(filter, { filter = it; ListFilter.text = it }, Modifier.padding(bottom = 8.dp),
                placeholder = "Фильтр по названию, исполнителю, альбому")
        }
        item {
            androidx.compose.foundation.ContextMenuArea(items = {
                listOf(
                    if (melos.host.Pins.pinned(node)) androidx.compose.foundation.ContextMenuItem("Открепить") { melos.host.Pins.toggle(node) }
                    else androidx.compose.foundation.ContextMenuItem("Закрепить") { melos.host.Pins.toggle(node); Toasts.shortNotify("Закреплено на Главной") }
                )
            }) {
            Row(Modifier.fillMaxWidth().padding(bottom = 14.dp).enter(0, node.nodePath), horizontalArrangement = Arrangement.spacedBy(18.dp), verticalAlignment = Alignment.Bottom) {
                Cover(node.bestCoverUrl, 140.dp, shape = R.lg, round = node.nodeType == NodeType.ARTIST,
                    fallback = if (node.nodeType == NodeType.ARTIST) Ic.user else Ic.disc)
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Row2 { Cap(typeLabel(node.nodeType)); service?.let { ServiceLogo(it.id, 14.dp); Txt(it.name, color = p.muted, style = T.small) } }
                    Txt(node.nodeName, style = T.h1, maxLines = 2)
                    node.nodeSummary?.takeIf { it.isNotBlank() }?.let { Txt(it, color = p.muted, style = T.body, maxLines = 3) }
                    Spacer(Modifier.height(4.dp))
                    Row2 {
                        if (filteredTracks.isNotEmpty()) {
                            PrimaryButton("Слушать", { Player.playList(filteredTracks, 0, context); BrainBus.wave() }, icon = Ic.play)
                            Btn("Перемешать", { Player.shuffle.value = true; Player.playList(filteredTracks.shuffled(), 0, context); BrainBus.wave() }, icon = Ic.shuffle)
                            Btn("В очередь", { Player.enqueue(filteredTracks) }, icon = Ic.plus)
                            Btn("Сохранить на устройство", { saveToDevice(filteredTracks) }, icon = Ic.download)
                        }
                        val likeable = runCatching { node.nodeParameters.isLikeable && service!!.murglar.nodeResolver.supportsLikes }.getOrDefault(false)
                        if (likeable) RoundButton(Ic.heart, {
                            scope.launch {
                                runCatching { service!!.murglar.nodeResolver.likeNode(node, true) }
                                    .onSuccess { Toasts.shortNotify("Добавлено в медиатеку ${service!!.name}"); BrainBus.flash(p.acc) }
                                    .onFailure { Toasts.error(it.message ?: "Не вышло") }
                            }
                        }, size = 36.dp)
                    }
                    if (tracks.isNotEmpty()) Row2 {
                        SortPill(sort)
                        if (collecting) Txt("собираю все треки…", Modifier.padding(start = 6.dp), p.muted, T.small)
                    }
                    if (related.isNotEmpty()) FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                        related.forEach { r -> Pill(r.name, icon = relIcon(r)) { Nav.go(Screen.OpenPath(r.path, r.name)) } }
                    }
                }
            }
        }
            }
        if (filteredDirs.isEmpty() && filteredTracks.isEmpty() && content.loading) item(key = "skeleton") { SkeletonRows(10) }
        if (filteredDirs.isNotEmpty()) item {
            FlowRow(Modifier.fillMaxWidth().padding(bottom = 8.dp), horizontalArrangement = Arrangement.spacedBy(4.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                filteredDirs.forEachIndexed { i, d ->
                    if (d.bestCoverUrl == null && d.nodeType == NodeType.NODE) Box(Modifier.width(300.dp)) { DirRow(d) { openNode(d) } }
                    else NodeCard(d, index = i) { openNode(d) }
                }
            }
        }
        itemsIndexed(filteredTracks, key = { _, t -> t.nodePath.toString() }) { i, t ->
            TrackRow(t, i, { Player.playList(filteredTracks, i, context) }, Modifier.enter(i, t.nodePath), showCover = node.nodeType != NodeType.ALBUM, query = q)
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
                TrackRow(t, i, { Player.playList(supplement, i, "Поиск: $q") }, Modifier.enter(i, t.mediaId), query = q)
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
    LaunchedEffect(track.mediaId) {
        lists.clear()
        // сначала похожие, потом альбом — как на страницах треков в сервисах
        for (r in related.filter { it.type == NodeType.TRACK } + related.filter { it.type == NodeType.ALBUM }) {
            val node = runCatching { resolver!!.getNode(r.path) }.onFailure { melos.host.Log.w("Track", "${r.name}: ${it.message}") }.getOrNull() ?: continue
            val c = NodeContent(node)
            lists += r to c
            c.more()
        }
    }
    val similar = lists.firstOrNull { it.first.type == NodeType.TRACK }?.second?.tracks.orEmpty()

    ScrollList(Modifier.fillMaxSize()) {
        item {
            Row(Modifier.fillMaxWidth().padding(bottom = 8.dp).enter(0, track.mediaId), horizontalArrangement = Arrangement.spacedBy(24.dp), verticalAlignment = Alignment.Top) {
                Cover(track.bigCoverUrl ?: track.smallCoverUrl, 240.dp, shape = R.lg)
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Row2 { Cap("Трек"); service?.let { ServiceLogo(it.id, 14.dp); Txt(it.name, color = p.muted, style = T.small) } }
                    Txt(track.fullTitle, style = T.h1.copy(fontSize = 24.sp, lineHeight = 28.sp), maxLines = 2)
                    val meta = listOfNotNull(track.artists.ifEmpty { null }, track.albumName, track.albumReleaseDate?.year?.toString()).joinToString(" · ")
                    FlowRow(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                        HoverTip(meta) {
                            Txt(meta, Modifier.widthIn(max = 520.dp), color = p.muted, maxLines = 1)
                        }
                        track.genre?.takeIf { it.isNotBlank() }?.let { g ->
                            Box(Modifier.clip(R.sm).background(p.chip).border(1.dp, p.bd, R.sm).padding(horizontal = 8.dp, vertical = 3.dp)) { Txt(g, color = p.muted, style = T.small, maxLines = 2) }
                        }
                        if (track.durationMs > 0) Box(Modifier.clip(R.sm).background(p.chip).border(1.dp, p.bd, R.sm).padding(horizontal = 8.dp, vertical = 3.dp)) {
                            Txt(fmt(track.durationMs), color = p.muted, style = T.num, maxLines = 2)
                        }
                    }
                    track.subtitle?.takeIf { it.isNotBlank() }?.let { Txt(it, color = p.warn, style = T.small) }
                    // дублей с плеером нет: у играющего трека — только метка и «⋯», лайк/дизлайк/очередь — там
                    val st by Player.status.collectAsState()
                    val playingNow = current?.mediaId == track.mediaId && st == Status.PLAYING
                    Column(Modifier.padding(top = 4.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                            if (playingNow) {
                                Box(Modifier.heightIn(min = 44.dp).clip(R.pill).background(p.acc.copy(alpha = .14f)).border(1.dp, p.acc.copy(alpha = .5f), R.pill)
                                    .padding(horizontal = 16.dp, vertical = 11.dp), contentAlignment = Alignment.Center) {
                                    Row2(gap = 8.dp) { Bars(true, p.acc); Txt("Играет", color = p.acc, style = T.body.copy(fontWeight = FontWeight.SemiBold, fontSize = 15.sp)) }
                                }
                                var more by remember { mutableStateOf(false) }
                                Box {
                                    IconBtn(Ic.more, { more = true })
                                    if (more) Popup(alignment = Alignment.BottomStart, onDismissRequest = { more = false },
                                        properties = androidx.compose.ui.window.PopupProperties(focusable = true)) {
                                        val disliked = Library.dislikes.items.collectAsState().value.let { Library.isDisliked(track) }
                                        Card(Modifier.widthIn(min = 200.dp), color = p.card2, pad = 6.dp) {
                                            MenuItem(if (disliked) "Убрать из «Не нравится»" else "Не нравится", on = disliked) {
                                                Player.toggleDislike(track); more = false
                                            }
                                        }
                                    }
                                }
                            } else {
                                PrimaryButton("Слушать", { Player.playList(listOf(track) + similar.filter { it.mediaId != track.mediaId }, 0, track.title); BrainBus.wave() }, icon = Ic.play)
                                HoverTip("Следующим") { IconBtn(Ic.playNext, { Player.playNext(track) }) }
                                HoverTip("В очередь") { IconBtn(Ic.plus, { Player.enqueue(listOf(track)) }) }
                                RoundButton(if (liked) Ic.heartOn else Ic.heart, { Player.toggleLike(track); if (!liked) BrainBus.heart() }, size = 44.dp, active = liked)
                                // дизлайк — в «⋯», чтобы не дублировать плеер
                                var more by remember { mutableStateOf(false) }
                                Box {
                                    IconBtn(Ic.more, { more = true })
                                    if (more) Popup(alignment = Alignment.BottomStart, onDismissRequest = { more = false },
                                        properties = androidx.compose.ui.window.PopupProperties(focusable = true)) {
                                        val disliked = Library.dislikes.items.collectAsState().value.let { Library.isDisliked(track) }
                                        Card(Modifier.widthIn(min = 200.dp), color = p.card2, pad = 6.dp) {
                                            MenuItem(if (disliked) "Убрать из «Не нравится»" else "Не нравится", on = disliked) {
                                                Player.toggleDislike(track); more = false
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                            Btn("Сохранить на устройство", { saveToDevice(listOf(track)) }, icon = Ic.download, wrap = true)
                            track.serviceUrl?.takeIf { it.startsWith("http") }?.let { url ->
                                Btn("Открыть в ${service?.let { svc -> serviceNameIn[svc.name] ?: svc.name } ?: "сервисе"}", { melos.core.Browse.url(url) }, icon = Ic.link, wrap = true)
                            }
                        }
                        val links = related.filter { it.type != NodeType.TRACK }
                        if (links.isNotEmpty()) FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                            links.forEach { r -> Pill(r.name, icon = relIcon(r)) { Nav.go(Screen.OpenPath(r.path, r.name)) } }
                        }
                    }
                }
            }
        }
        lists.forEach { (r, c) ->
            val album = r.type == NodeType.ALBUM
            val title = if (album) "Из альбома «${r.name}»" else r.name
            stickyHeader(key = "h${r.path}") {
                Row2(Modifier.fillMaxWidth().background(p.card).padding(start = 8.dp, top = 4.dp, bottom = 8.dp)) {
                    Cap(title)
                    Spacer(Modifier.weight(1f))
                    if (c.items.isNotEmpty()) Pill(if (album) "Открыть альбом" else "Все", icon = Ic.right) { Nav.go(Screen.Open(c.node)) }
                }
            }
            val tracks = c.tracks
            val shown = if (album) tracks else tracks.take(10)
            itemsIndexed(shown, key = { _, t -> "${r.path}/${t.nodePath}" }) { i, t ->
                TrackRow(t, i, { Player.playList(tracks, i, title) }, Modifier.enter(i, t.nodePath), showCover = !album)
            }
            if (c.loading && c.items.isEmpty()) item(key = "l${r.path}") { SkeletonRows(5) }
            c.error?.let { e -> item(key = "e${r.path}") { Txt(e, Modifier.padding(8.dp), p.critical, T.small, maxLines = 3) } }
        }
    }
}

// «Открыть в Яндекс Музыке / VK Музыке» — родительный падеж для кнопки страницы трека
private val serviceNameIn = mapOf("Яндекс Музыка" to "Яндекс Музыке", "VK Музыка" to "VK Музыке")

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
@Composable
fun SnapScreen(title: String, hint: String, snaps: List<Snap>, onRemove: (Snap) -> Unit, onClear: (() -> Unit)? = null) {
    val p = pal
    val scope = rememberCoroutineScope()
    // «дата добавления» — исходный порядок (новые сверху); остальное сортируем локально
    val sort = rememberTrackSort("history:$title")
    val sorted = remember(snaps.size, sort.value) {
        if (sort.value.key == SortKey.SERVICE) snaps else snaps.sortedWith(snapComparator(sort.value))
    }
    var filter by remember(title) { mutableStateOf("") }
    val q = filter.trim()
    val shown = remember(sorted, q) { if (q.isEmpty()) sorted else sorted.filter { Library.matches(it, q) } }
    fun play(from: Int) = scope.launch {
        val tracks = Library.resolve(shown)
        if (tracks.isEmpty()) { Toasts.error("Сервисы этих треков сейчас недоступны"); return@launch }
        val start = tracks.indexOfFirst { it.mediaId == shown[from].mediaId }.coerceAtLeast(0)
        Player.playList(tracks, start, title); BrainBus.wave()
    }
    ScrollList(Modifier.fillMaxSize()) {
        item {
            Column(Modifier.padding(bottom = 12.dp).enter(0, title), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                Cap("Библиотека")
                Txt(title, style = T.h1)
                Txt(if (snaps.isEmpty()) hint else "${snaps.size} треков из всех сервисов", color = p.muted)
                if (snaps.isNotEmpty()) Row2(Modifier.padding(top = 6.dp)) {
                    PrimaryButton("Слушать", { play(0) }, icon = Ic.play)
                    Btn("Перемешать", { Player.shuffle.value = true; play((snaps.indices).random()) }, icon = Ic.shuffle)
                    onClear?.let { Btn("Очистить", it, danger = true) }
                    SortPill(sort)
                }
                if (snaps.isNotEmpty()) FilterField(filter, { filter = it }, Modifier.padding(top = 4.dp))
            }
        }
        itemsIndexed(shown, key = { _, s -> s.mediaId }) { i, s -> SnapRow(s, i, { play(i) }, { onRemove(s) }, query = q) }
    }
}

@Composable
fun SnapRow(s: Snap, i: Int, onPlay: () -> Unit, onRemove: () -> Unit, query: String = "") {
    val p = pal
    val current by Player.current.collectAsState()
    val isCur = current?.mediaId == s.mediaId
    Row(Modifier.fillMaxWidth().enter(i, s.mediaId).clip(R.md).lux(onPlay, R.md, bloom = false).padding(horizontal = 8.dp, vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
        Cover(s.cover, 40.dp)
        Column(Modifier.weight(1f)) {
            Txt(highlighted(s.title, query, p.acc), color = if (isCur) p.acc else p.txt, style = T.body.copy(fontWeight = FontWeight.Medium))
            Txt(highlighted(listOfNotNull(s.artists, Services.byId(s.service)?.name).joinToString(" · "), query, p.acc), color = p.muted, style = T.small)
        }
        IconBtn(Ic.x, onRemove, size = 14.dp)
        Txt(if (s.durationMs > 0) fmt(s.durationMs) else "LIVE", color = p.muted, style = T.num)
    }
}

@Composable
fun DownloadsScreen() {
    val p = pal
    val states by Downloads.states.collectAsState()
    ScrollList(Modifier.fillMaxSize()) {
        item {
            Column(Modifier.padding(bottom = 12.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                Cap("Библиотека"); Txt("Загрузки", style = T.h1)
                Txt("Папка: ${Downloads.folder.path}", color = p.muted, style = T.num)
                Row2 {
                    Btn("Открыть папку", { Downloads.folder.mkdirs(); melos.core.Browse.dir(Downloads.folder) }, icon = Ic.folder)
                }
            }
        }
        if (states.isEmpty()) item { Empty("Скачанное появится здесь") }
        states.entries.reversed().forEachIndexed { i, (id, st) ->
            item(key = id) {
                Row(Modifier.fillMaxWidth().enter(i, id).padding(8.dp), horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.CenterVertically) {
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
    val sources = liked.filter { it.tracks.isNotEmpty() }.map { it.service.name to it.tracks } +
        listOfNotNull(favTracks.takeIf { it.isNotEmpty() }?.let { "Избранное Melos" to it })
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
        val snaps = if (offline) {
            melos.download.DownloadIndex.all().map { it.snap } + offlineSnaps.filter { c ->
                melos.download.DownloadIndex.get(c.mediaId) == null
            }.distinctBy { it.mediaId }
        } else mix.map { it.snap() }
        snaps.distinctBy { it.mediaId }.map { snap ->
            val track = when {
                !offline -> mix.firstOrNull { it.mediaId == snap.mediaId }
                else -> Library.offlineTrackBuilder?.invoke(snap)
            }
            Row(snap, track)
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
                Column(Modifier.padding(bottom = 8.dp).enter(0, "lib"), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Cap("Библиотека")
                    Txt("Медиатека", style = T.h1)
                    Txt(if (offline) "Нет сети — доступны скачанные треки" else if (sources.isEmpty()) "Лайки появятся здесь после входа в сервис"
                        else "${mix.size} треков · " + sources.joinToString(" · ") { (name, list) -> "$name ${list.size}" },
                        color = p.muted, maxLines = 3)
                    if (offline) Row(Modifier.fillMaxWidth().clip(R.md).background(p.warn.copy(alpha = .1f)).border(1.dp, p.warn.copy(alpha = .4f), R.md).padding(10.dp),
                        horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                        Icon(Ic.wave, p.warn, size = 16.dp)
                        Txt("Нет сети — показаны скачанные", color = p.txt.copy(alpha = .9f), style = T.small)
                    }
                    FilterField(query, { query = it }, Modifier.fillMaxWidth(), placeholder = "Поиск по названию, исполнителю, альбому")
                    Seg(listOf(false to "Все", true to "Скачано"), onlyDownloaded, { onlyDownloaded = it }, small = true)
                    Row2 {
                        val playable = visible.mapNotNull { it.track }
                        if (playable.isNotEmpty()) {
                            PrimaryButton("Слушать", { Player.playList(playable, 0, "Медиатека"); BrainBus.wave() }, icon = Ic.play)
                            Btn("Перемешать", { Player.shuffle.value = true; Player.playList(playable.shuffled(), 0, "Медиатека"); BrainBus.wave() }, icon = Ic.shuffle)
                        }
                        if (!offline && mix.isNotEmpty()) Btn("Сохранить на устройство", { saveToDevice(mix) }, icon = Ic.download)
                        if (!offline) Btn(if (loading) "Обновляю…" else "Обновить", { melos.library.ServiceLikes.refresh() }, icon = Ic.refresh)
                        SortPill(sort)
                    }
                }
            }
            if (loading && mix.isEmpty() && !offline) item { SkeletonRows(8) }
            itemsIndexed(visible, key = { _, r -> r.snap.mediaId }) { i, r ->
                if (r.track != null) TrackRow(r.track, i, {
                    val playable = visible.mapNotNull { it.track }
                    Player.playList(playable, playable.indexOfFirst { it.mediaId == r.track!!.mediaId }.coerceAtLeast(0), "Медиатека")
                }, Modifier.enter(i, r.snap.mediaId), query = q2)
                else Row(Modifier.fillMaxWidth().enter(i, r.snap.mediaId).padding(horizontal = 8.dp, vertical = 6.dp).alpha(0.45f),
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
