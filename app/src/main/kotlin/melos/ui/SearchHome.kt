package melos.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.foundation.border
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.hoverable
import androidx.compose.foundation.interaction.collectIsHoveredAsState
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.input.pointer.pointerHoverIcon
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.badmanners.murglar.lib.core.model.node.Node
import com.badmanners.murglar.lib.core.model.node.Node.Companion.bestCoverUrl
import com.badmanners.murglar.lib.core.model.node.NodeType
import com.badmanners.murglar.lib.core.model.track.BaseTrack
import melos.host.Pins
import melos.host.Service
import melos.host.Services
import melos.host.Toasts
import melos.library.Library
import melos.player.Player
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch


// «Продолжить» — последние ~50 треков истории (Главная и палитра ⌘K).
private val ioScope = kotlinx.coroutines.CoroutineScope(kotlinx.coroutines.SupervisorJob() + kotlinx.coroutines.Dispatchers.IO)

fun continueHistory() = ioScope.launch {
    val tr = Library.resolve(Library.history.items.value.take(50))
    if (tr.isNotEmpty()) { Player.playList(tr, 0, "История"); BrainBus.wave() } else Toasts.error("Слушанных треков ещё нет")
}

/** Случайный микс из медиатеки: лайки сервисов + избранное, перемешать и играть 50. */
fun randomMix() = ioScope.launch {
    val favs = Library.resolve(Library.favorites.items.value.take(150))
    val mix = (melos.library.ServiceLikes.all.value.flatMap { it.tracks } + favs).distinctBy { it.mediaId }.shuffled().take(50)
    if (mix.isEmpty()) Toasts.error("Медиатека пуста — добавьте треки в избранное")
    else { Player.playList(mix, 0, "Случайный микс"); BrainBus.wave() }
}

private val strList = kotlinx.serialization.builtins.ListSerializer(kotlinx.serialization.serializer<String>())

/** Последние поисковые запросы — чипы на Главной. */
fun recentSearches(): List<String> = melos.core.Settings.store.string("search.recent")
    ?.let { runCatching { melos.core.json.decodeFromString(strList, it) }.getOrNull() } ?: emptyList()

fun rememberSearch(q: String) {
    if (q.length < 2) return
    melos.core.Settings.store.put("search.recent", melos.core.json.encodeToString(strList, (listOf(q) + recentSearches().filter { !it.equals(q, true) }).take(8)))
}

private class SearchSection(val service: Service, val root: Node, val content: NodeContent)

private fun searchRoots(s: Service) = runCatching { s.murglar.nodeResolver.getRootNodes(true).filter { it.nodeParameters.isSearchable } }.getOrDefault(emptyList())

/** Вкладка поиска сервиса — по тому, что ищет раздел, как на сайтах: Треки, Альбомы, Исполнители, Плейлисты. */
internal fun tabLabel(root: Node) = when (root.nodeParameters.contentNodeType) {
    NodeType.TRACK -> "Треки"; NodeType.ALBUM -> "Альбомы"; NodeType.ARTIST -> "Исполнители"; NodeType.PLAYLIST -> "Плейлисты"
    NodeType.PODCAST -> "Подкасты"; NodeType.AUDIOBOOK -> "Аудиокниги"; else -> root.nodeName.substringBefore(':')
}

/**
 * Поиск. serviceId == null — общий поиск Melos: сразу во всех сервисах, переключатель сервисов сверху.
 * Иначе — поиск одного сервиса (из его меню): без переключателя, вкладками его разделов поиска.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun SearchScreen(initial: String, serviceId: String? = null) {
    val p = pal
    var query by remember { mutableStateOf(initial) }
    var activeQuery by remember { mutableStateOf(initial.trim()) }               // зафиксированный запрос после паузы ввода или Enter
    var searchedQuery by remember { mutableStateOf("") }                         // запрос, которому принадлежат текущие sections/refs
    var searchedScope by remember { mutableStateOf("") }
    var searchedDone by remember { mutableStateOf(false) }
    var filter by remember { mutableStateOf(serviceId) }
    var tab by remember { mutableStateOf<String?>(null) }                       // nodeId раздела поиска сервиса
    var sections by remember { mutableStateOf<List<SearchSection>>(emptyList()) }
    var refs by remember { mutableStateOf<List<melos.search.Reference.Ref>>(emptyList()) }     // эталон из каталогов лейблов
    var extra by remember { mutableStateOf<List<SearchSection>>(emptyList()) }                // поиск «исполнитель + название»
    var lyricHits by remember { mutableStateOf<List<melos.search.LyricSearch.Hit>>(emptyList()) }
    var lyricLoading by remember { mutableStateOf(false) }
    var measured by remember { mutableStateOf(0) }                                             // сколько треков VK уже измерено
    val services by Services.all.collectAsState()
    Services.revision.collectAsState().value
    val scoped = serviceId?.let { id -> services.firstOrNull { it.id == id } }
// локальные файлы ищутся без сети и без неё идут первыми
    LaunchedEffect(Unit) { melos.host.NetStatus.recheck() }
    val all = if (serviceId != null) listOfNotNull(scoped) else services.sortedBy { if (melos.host.NetStatus.offline.value && it.id == "local") 0 else 1 }
    val searchable = all.filter { searchRoots(it).isNotEmpty() }
    val tabs = scoped?.let(::searchRoots).orEmpty()
    val curTab = tabs.firstOrNull { it.nodeId == tab } ?: tabs.firstOrNull()
    val focus = remember { FocusRequester() }
    val scope = rememberCoroutineScope()
    LaunchedEffect(Unit) { runCatching { focus.requestFocus() } }

    // Пока пользователь печатает, ждём паузу 850 мс и не запускаем поиск на полслове; Enter или клик по подсказке запускают сразу
    val trimmed = query.trim()
    val typing = trimmed != activeQuery
    val scopeKey = "${filter ?: "*"}:${searchable.size}:${curTab?.nodeId ?: ""}"
    fun submitNow(override: String = query) {
        val q = override.trim()
        query = override
        activeQuery = if (q.length >= 2) q else ""
    }
    LaunchedEffect(query) {
        val q = query.trim()
        if (q.length < 2) {
            activeQuery = ""
            return@LaunchedEffect
        }
        if (q == activeQuery) return@LaunchedEffect
        delay(if (q.startsWith("http")) 250L else 850L)
        activeQuery = q
    }

    androidx.compose.runtime.DisposableEffect(Unit) {
        onDispose {
            sections.forEach { it.content.cancel() }
            extra.forEach { it.content.cancel() }
        }
    }

    LaunchedEffect(activeQuery, typing, scopeKey) {
        if (typing) return@LaunchedEffect
        val q = activeQuery
        if (q.length < 2) {
            sections.forEach { it.content.cancel() }
            extra.forEach { it.content.cancel() }
            sections = emptyList(); refs = emptyList(); extra = emptyList()
            lyricHits = emptyList(); lyricLoading = false
            searchedQuery = ""; searchedScope = ""; searchedDone = false
            return@LaunchedEffect
        }
        if (searchedDone && searchedQuery == q && searchedScope == scopeKey) return@LaunchedEffect
        if (q.startsWith("http")) {                         // ссылка из сервиса — открываем, как Murglar
            val s = services.firstOrNull { runCatching { it.murglar.nodeResolver.canGetNodeFromUrl(q) }.getOrDefault(false) }
            if (s != null) {
                runCatching { s.murglar.nodeResolver.getNodeFromUrl(q) }
                    .onSuccess { if (it is BaseTrack) { Player.playList(listOf(it)); BrainBus.wave() } else openNode(it) }
                    .onFailure { Toasts.error("Ссылка: ${it.message}") }
                return@LaunchedEffect
            }
        }
        val list = searchable.filter { filter == null || it.id == filter }.flatMap { s ->
            val roots = searchRoots(s)
            val use = if (scoped != null) listOfNotNull(curTab)
            else if (filter == null) roots.filter { it.nodeParameters.contentNodeType == NodeType.TRACK }.take(1).ifEmpty { roots.take(1) } +
                roots.filter { it.nodeParameters.contentNodeType == NodeType.ARTIST || it.nodeParameters.contentNodeType == NodeType.ALBUM }.take(1)
            else roots
            use.mapNotNull { r ->
                val depth = if (r.nodeParameters.contentNodeType == NodeType.TRACK) 1 else 0
                runCatching { SearchSection(s, r, NodeContent(s.murglar.nodeResolver.specifySearchableNode(r, q), prefetchPages = depth)) }.getOrNull()
            }
        }.sortedBy { if (it.service.id == "local") 0 else 1 }   // офлайн-треки — вверху выдачи
        sections.forEach { it.content.cancel() }
        extra.forEach { it.content.cancel() }
        sections = list
        refs = emptyList()
        extra = emptyList()
        lyricHits = emptyList()
        lyricLoading = false
        searchedQuery = q
        searchedScope = scopeKey
        searchedDone = false
        rememberSearch(q)
        val wordCount = q.split(Regex("\\s+")).count { it.isNotEmpty() }
        coroutineScope {
            // Автопоиск по тексту песни: срабатывает сам, если вписано больше 4 слов
            if (scoped == null && filter == null && wordCount > 4) {
                launch {
                    lyricLoading = true
                    lyricHits = melos.search.LyricSearch.search(q, limit = 8)
                    lyricLoading = false
                }
            }
            launch {
                refs = melos.search.Reference.lookup(q)                          // эталон и подсказки «чья песня»
                // ввели только название — ищем ещё и «самый популярный исполнитель + название»: так оригинал попадёт в выдачу
                val author = if (scoped == null && filter == null) melos.search.TrackMatch.likelyAuthor(q, refs) else null
                if (author != null) {
                    val more = list.filter { it.root.nodeParameters.contentNodeType == NodeType.TRACK }.mapNotNull { sec ->
                        runCatching { SearchSection(sec.service, sec.root, NodeContent(sec.service.murglar.nodeResolver.specifySearchableNode(sec.root, "$author $q"))) }.getOrNull()
                    }
                    extra = more
                    more.map { async { it.content.more() } }.awaitAll()
                }
            }
            list.map { async { it.content.more() } }.awaitAll()
        }
        searchedDone = true
    }

    // Выдачу показываем только когда ввод завершён и результаты принадлежат текущему запросу — ничего не прыгает на ходу
    val ready = !typing && activeQuery.length >= 2 && searchedQuery == activeQuery
    // «Все»: один трек со всех площадок — одной строкой, в лучшем качестве; подделки и чужие версии — вниз
    val everywhere = scoped == null && filter == null
    val trackSecs = if (ready) sections.filter { it.root.nodeParameters.contentNodeType == NodeType.TRACK } else emptyList()
    val merged = if (!everywhere || !ready) emptyList() else remember(activeQuery, (trackSecs + extra).map { it.content.items.size }, refs, measured) {
        melos.search.TrackMatch.group(activeQuery, (trackSecs + extra).flatMap { it.content.tracks }.distinctBy { it.mediaId }, refs)
    }
    // VK качество не сообщает: меряем файлы у верхних строк (по 6 сразу), строки пересчитываются по мере замеров
    val vk = (Services.byId("vk")?.murglar as? melos.builtin.vk.VkMurglar)
    val toMeasure = merged.take(15).flatMap { g -> g.versions.filter { it.serviceId == "vk" && vk?.measuredKbps(it.track.id) == null } }
        .mapNotNull { it.track as? melos.builtin.FTrack }
    val startedMeasure = remember(activeQuery) { mutableSetOf<String>() }
    val measureGate = remember(activeQuery) { kotlinx.coroutines.sync.Semaphore(6) }
    val pendingMeasure = toMeasure.filter { it.id !in startedMeasure }
    LaunchedEffect(activeQuery, typing, pendingMeasure.map { it.id }) {
        if (typing || vk == null || pendingMeasure.isEmpty()) return@LaunchedEffect
        pendingMeasure.forEach { t ->
            if (startedMeasure.add(t.id)) {
                scope.launch(kotlinx.coroutines.Dispatchers.IO) {
                    measureGate.acquire()
                    try { vk.measure(t) } finally { measureGate.release() }
                    measured++
                }
            }
        }
    }
    // самого популярного трека из каталогов нет в выдаче — догружаем ещё страницу с каждой площадки, потом честно пишем
    val missing = if (!everywhere || !ready || refs.isEmpty()) null else remember(merged, refs, activeQuery) { melos.search.TrackMatch.missingOriginal(activeQuery, refs, merged) }
    var dug by remember(activeQuery) { mutableStateOf(false) }
    LaunchedEffect(ready, missing != null, trackSecs.all { !it.content.loading }) {
        if (!ready || missing == null || dug || trackSecs.any { it.content.loading }) return@LaunchedEffect
        dug = true
        coroutineScope { (trackSecs + extra).filter { !it.content.end }.map { async { it.content.more() } }.awaitAll() }
    }

    ScrollList(Modifier.fillMaxSize(), nearEndItems = 20, onNearEnd = {
        if (ready) scope.launch { (sections + extra).filter { it.content.canAutoLoad }.map { async { it.content.more() } }.awaitAll() }
    }) {
        item {
            Column(Modifier.fillMaxWidth().padding(bottom = 10.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                if (scoped != null) Txt("Поиск · ${scoped.name}", style = T.h1)
                Input(
                    query,
                    { query = it; BrainBus.typed() },
                    Modifier
                        .fillMaxWidth()
                        .focusRequester(focus)
                        .onPreviewKeyEvent { e ->
                            if (e.type == KeyEventType.KeyDown && (e.key == Key.Enter || e.key == Key.NumPadEnter)) {
                                submitNow(); true
                            } else false
                        },
                    placeholder = if (scoped != null) "Искать в ${scoped.name}" else "Трек, строчка из текста, исполнитель или ссылка",
                    onSubmit = { submitNow() },
                    leading = Ic.search,
                )
                if (scoped != null) {
                    if (tabs.size > 1) Seg(tabs.map { it.nodeId to tabLabel(it) }, curTab?.nodeId, { tab = it; submitNow() }, small = true, scrollable = true)
                } else {
                    Seg(
                        listOf<Pair<String?, String>>(null to "Все") + searchable.map { it.id to it.name },
                        filter,
                        { filter = it; submitNow() },
                        small = true,
                        scrollable = true,
                    )
                }
                // ввели только название — «чья песня?»: выбор исполнителя уточняет запрос, подделок меньше
                val authors = if (!ready) emptyList() else remember(activeQuery, refs) { melos.search.TrackMatch.authors(activeQuery, refs) }
                if (authors.size > 1) Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Txt("Чья песня «$activeQuery»?", color = p.muted, style = T.small)
                    FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                        authors.forEach { (name, picture) -> AuthorChip(name, picture) { submitNow("$name $activeQuery") } }
                    }
                }
            }
        }
        if (trimmed.length < 2 && searchable.isEmpty()) item {
            Box(Modifier.fillMaxWidth().padding(top = 40.dp), contentAlignment = Alignment.Center) {
                Empty(if (scoped != null) "Войдите в ${scoped.name}, чтобы искать" else "Нет сервисов с поиском")
            }
        }
        // Автоматическая выдача по тексту песни (когда введено больше 4 слов)
        if (everywhere && ready && (lyricHits.isNotEmpty() || lyricLoading)) {
            item(key = "lyr-h") {
                Row2(Modifier.padding(bottom = 6.dp)) {
                    Icon(Ic.lyrics, p.acc, size = 14.dp)
                    Cap("По тексту песни")
                }
            }
            if (lyricLoading && lyricHits.isEmpty()) item(key = "lyr-skel") { SkeletonRows(3) }
            lyricHits.take(6).forEachIndexed { i, hit ->
                item(key = "lh-u:${hit.artist}/${hit.title}") { LyricHitRow(hit, i, activeQuery) }
            }
            item(key = "lyr-sp") { Spacer(Modifier.height(10.dp)) }
        }
        if (everywhere && ready && trackSecs.isNotEmpty()) {
            item(key = "merged-h") {
                Cap("Треки", Modifier.padding(bottom = 6.dp))
                if (missing != null && dug && trackSecs.none { it.content.loading })
                    Txt("Оригинал «${missing.artists.joinToString(", ")} — ${missing.title}» (${fmt(missing.durationMs)}) на ваших площадках не нашёлся — ниже похожие версии",
                        Modifier.padding(start = 8.dp, bottom = 6.dp), p.warn, T.small, maxLines = 2)
            }
            val queue = merged.map { it.best.track }
            merged.forEachIndexed { i, g ->
                item(key = "m${g.best.track.mediaId}") {
                    TrackRow(g.best.track, i, { Player.playList(queue, i, "Поиск: $activeQuery") },
                        trailing = { MatchBadge(g) })
                }
            }
            item(key = "merged-f") {
                when {
                    merged.isEmpty() && trackSecs.any { it.content.loading } -> SkeletonRows(6)
                    merged.isEmpty() -> Txt("Ничего не нашлось", Modifier.padding(8.dp), p.muted, T.small)
                }
                trackSecs.filter { it.content.error != null }.forEach { s ->
                    Row2(Modifier.padding(horizontal = 8.dp, vertical = 2.dp)) {
                        Txt("${s.service.name}: ${s.content.error}", Modifier.weight(1f), p.critical, T.small, maxLines = 2)
                        Pill("Повторить", icon = Ic.refresh) { scope.launch { s.content.more() } }
                    }
                }
            }
        }
        if (ready) sections.forEachIndexed { si, sec ->
            // в «Все» треки уже собраны выше — здесь только исполнители и альбомы площадок
            if (everywhere && sec.root.nodeParameters.contentNodeType == NodeType.TRACK) return@forEachIndexed
            if (scoped == null) item(key = "h${sec.service.id}/${sec.root.nodeId}") {
                Row2(Modifier.padding(top = if (si == 0 && !everywhere) 0.dp else 18.dp, bottom = 6.dp)) {
                    ServiceLogo(sec.service.id, 16.dp); Cap(sec.service.name); Txt(tabLabel(sec.root), color = p.muted, style = T.small)
                    Spacer(Modifier.weight(1f))
                    if (sec.content.items.isNotEmpty()) Pill("Все результаты", icon = Ic.right) { Nav.go(Screen.Open(sec.content.node)) }
                }
            }
            val tracks = sec.content.tracks
            val dirs = sec.content.dirs
            val shown = if (filter == null) tracks.take(5) else tracks
            shown.forEachIndexed { i, t ->
                item(key = "t${sec.service.id}/${sec.root.nodeId}/${t.nodePath}") {
                    TrackRow(t, i, { Player.playList(tracks, i, "Поиск: $activeQuery") })
                }
            }
            if (dirs.isNotEmpty()) item(key = "d${sec.service.id}/${sec.root.nodeId}") {
                if (filter == null) LazyRow(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                    items(dirs.take(12), key = { it.nodePath.toString() }) { d -> NodeCard(d) { openNode(d) } }
                } else FlowRow(horizontalArrangement = Arrangement.spacedBy(4.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    dirs.forEachIndexed { i, d -> NodeCard(d, index = i) { openNode(d) } }
                }
            }
            item(key = "f${sec.service.id}/${sec.root.nodeId}") {
                when {
                    sec.content.loading && sec.content.items.isEmpty() -> SkeletonRows(4)
                    sec.content.error != null -> Row2(Modifier.padding(8.dp)) {
                        Txt(sec.content.error!!, Modifier.weight(1f), p.critical, T.small, maxLines = 3)
                        Pill("Повторить", icon = Ic.refresh) { scope.launch { sec.content.more() } }
                    }
                    sec.content.items.isEmpty() && sec.content.end -> Txt("Ничего не нашлось", Modifier.padding(8.dp), p.muted, T.small)
                    // дальше — бесконечная прокрутка: следующая страница подгружается сама
                }
            }
        }
    }
}

/** Исполнитель в подсказке «чья песня?»: фото и имя. */
@Composable
private fun AuthorChip(name: String, picture: String?, onClick: () -> Unit) {
    val p = pal
    Row(Modifier.lux(onClick, R.pill).background(p.chip, R.pill).padding(start = 4.dp, end = 12.dp, top = 4.dp, bottom = 4.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Cover(picture, 24.dp, round = true, fallback = Ic.user)
        Txt(name, style = T.small, maxLines = 1)
    }
}

/** Качество версии, которая заиграет, и логотипы площадок, где этот трек есть (её — ярче). */
@Composable
private fun MatchBadge(g: melos.search.TrackMatch.Group) {
    val p = pal
    Row2(gap = 6.dp) {
        // совпал с эталоном из каталогов лейблов (Deezer, iTunes): исполнитель, название и длительность — те самые
        if (g.original) Row2(gap = 3.dp) { Icon(Ic.check, p.ok, size = 12.dp); Txt("оригинал", color = p.ok, style = T.small) }
        Txt(g.best.label, color = if (g.best.kbps >= 1411) p.acc else p.muted, style = T.num)
        g.services.forEach { id ->
            ServiceLogo(id, 14.dp, Modifier.alpha(if (id == g.best.serviceId) 1f else .45f))
        }
    }
}

/** Результат поиска по строчке из текста: клик играет трек с предпочитаемой площадки, автор/альбом кликабельны. */
@Composable
private fun LyricHitRow(hit: melos.search.LyricSearch.Hit, index: Int, query: String) {
    val p = pal
    val src = remember { androidx.compose.foundation.interaction.MutableInteractionSource() }
    val hovered by src.collectIsHoveredAsState()
    Row(
        Modifier
            .fillMaxWidth()
            .clip(R.md)
            .background(if (hovered) p.txt.copy(alpha = .05f) else androidx.compose.ui.graphics.Color.Transparent)
            .hoverable(src)
            .clickable { SmartNav.playFromLyricHit(hit) }
            .pointerHoverIcon(androidx.compose.ui.input.pointer.PointerIcon.Hand)
            .padding(horizontal = 10.dp, vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Box(
            Modifier.size(40.dp).clip(R.sm).background(p.acc.copy(alpha = .14f)),
            contentAlignment = Alignment.Center,
        ) {
            Icon(Ic.lyrics, p.acc, size = 18.dp)
        }
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                Txt(hit.title, Modifier.weight(1f, fill = false), style = T.body.copy(fontWeight = androidx.compose.ui.text.font.FontWeight.SemiBold), maxLines = 1)
                Txt("—", color = p.muted, style = T.small)
                val aSrc = remember(hit.artist) { androidx.compose.foundation.interaction.MutableInteractionSource() }
                val aHover by aSrc.collectIsHoveredAsState()
                Txt(
                    hit.artist,
                    color = if (aHover) p.acc else p.muted,
                    style = T.small.copy(fontWeight = androidx.compose.ui.text.font.FontWeight.Medium),
                    modifier = Modifier
                        .weight(0.75f, fill = false)
                        .clip(R.sm)
                        .hoverable(aSrc)
                        .clickable(aSrc, null) { SmartNav.openArtist(hit.artist) }
                        .pointerHoverIcon(androidx.compose.ui.input.pointer.PointerIcon.Hand),
                    maxLines = 1,
                )
            }
            if (hit.snippet.isNotEmpty()) {
                Txt(
                    highlighted("«${hit.snippet}»", query, p.acc),
                    color = p.muted,
                    style = T.small,
                    maxLines = 2,
                )
            }
        }
        IconBtn(Ic.disc, { SmartNav.openLyricHitInAlbum(hit) }, size = 16.dp)
        if (hit.durationMs > 0) {
            Txt(fmt(hit.durationMs), color = p.muted, style = T.num)
        }
    }
}

@Composable
fun HomeScreen() {
    val p = pal
    val current by Player.current.collectAsState()
    val idle = current == null
    var vlc by remember { mutableStateOf(Player.available) }
    // Главная — только мозг (или обложка, если мозг выключен). Один стабильный хост без двоения с иммерсивным режимом
    BoxWithConstraints(Modifier.fillMaxSize()) {
        val scaleK = if (maxWidth > maxHeight * 1.2f) 1.3f else 1.15f
        // В иммерсивном режиме Brain и обложка живут в App на всё окно, чтобы плавно сдвигаться влево от титров
        val hostedByImmersion = Immersion.isHostActive(compact = false, track = current)
        if (Look.brain && !hostedByImmersion) {
            Brain(Modifier.fillMaxSize(), interactive = true, center = androidx.compose.ui.geometry.Offset(0.5f, 0.45f), scaleK = scaleK)
        } else if (!Look.brain && !hostedByImmersion) {
            Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                if (idle) Txt("Melos", style = T.display) else current?.let { t -> DotCover(t.bigCoverUrl ?: t.smallCoverUrl, 280.dp) }
            }
        }
        // без VLC плеер молчит — это единственное, что стоит показать поверх мозга (чаще всего на Windows)
        if (!vlc) Box(Modifier.fillMaxSize().padding(24.dp), contentAlignment = Alignment.BottomCenter) {
            Card(Modifier.widthIn(max = 520.dp).border(1.dp, p.bd, R.lg), color = p.card2, pad = 16.dp) {
                Txt("Melos не нашёл VLC", style = T.h2)
                Txt("Для звука нужен VLC 3${if (melos.core.Paths.isWindows) " (64-битный)" else ""}.",
                    Modifier.padding(top = 4.dp), p.muted, T.small, maxLines = 3)
                Row2(gap = 8.dp, modifier = Modifier.padding(top = 12.dp)) {
                    Btn("Найти на ПК", icon = Ic.refresh, onClick = { vlc = Player.recheckVlc() })
                    Btn("Установить VLC", icon = Ic.download, onClick = {
                        melos.core.Browse.url(melos.core.Paths.vlcDownloadUrl)
                    })
                }
            }
        }
    }
}

@Composable
fun SpectrumDots(modifier: Modifier = Modifier) {
    val p = pal
    androidx.compose.foundation.Canvas(modifier) {
        Pulse.frame.let { }
        val cols = 40; val rows = 8
        val stepX = size.width / cols; val stepY = size.height / rows
        val s = minOf(stepX, stepY) * 0.46f
        for (c in 0 until cols) {
            val f = c / (cols - 1f) * (Pulse.bands.size - 1)
            val i0 = f.toInt(); val fr = f - i0
            val v = Pulse.bands[i0] * (1 - fr) + Pulse.bands[minOf(i0 + 1, Pulse.bands.size - 1)] * fr
            val lit = (v * rows * 1.15f).toInt().coerceIn(0, rows)
            val col = if (c < cols / 2) lerpC(p.acc, p.c2, c / (cols / 2f)) else lerpC(p.c2, p.c3, (c - cols / 2f) / (cols / 2f))
            for (r in 0 until rows) {
                val on = rows - 1 - r < lit
                drawRect(if (on) col.copy(alpha = 0.55f + 0.45f * (rows - r) / rows) else p.txt.copy(alpha = .08f),
                    androidx.compose.ui.geometry.Offset(c * stepX + (stepX - s) / 2, r * stepY + (stepY - s) / 2), androidx.compose.ui.geometry.Size(s, s))
            }
        }
    }
}

