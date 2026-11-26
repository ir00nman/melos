package melos.ui

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.hoverable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsHoveredAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.PointerIcon
import androidx.compose.ui.input.pointer.pointerHoverIcon
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.zIndex
import com.badmanners.murglar.lib.core.model.tag.Lyrics
import melos.player.Player
import kotlin.math.roundToInt

/** Снимок общего стейта текста из CurrentLyrics для вкладок правой панели. */
private class LyricsState(val lyrics: Lyrics?, val loading: Boolean)

@Composable
fun SidePanel(modifier: Modifier = Modifier, onClose: (() -> Unit)? = null) {
    val p = pal
    val side = Nav.side
    val queue by Player.queue.collectAsState()
    val ls = LyricsState(CurrentLyrics.lyrics, CurrentLyrics.loading)

    Column(modifier.clip(R.lg).background(p.card)) {
        SideToggle(
            selected = side,
            onSelect = { Nav.showSide(it) },
            queueCount = queue.size.takeIf { it > 0 },
            trailing = if (onClose != null) ({
                Box(Modifier.size(32.dp).lux(onClose, R.sm), contentAlignment = Alignment.Center) {
                    Icon(Ic.x, p.muted, size = 15.dp)
                }
            }) else null,
        )
        Box(Modifier.weight(1f).fillMaxWidth().padding(horizontal = 10.dp, vertical = 8.dp)) {
            if (Look.motion) AnimatedContent(side, transitionSpec = {
                val dir = if (targetState.ordinal > initialState.ordinal) 1 else -1
                (slideInHorizontally(tween(320, easing = EaseLux)) { dir * it / 5 } + fadeIn(tween(220)))
                    .togetherWith(slideOutHorizontally(tween(220, easing = EaseLux)) { -dir * it / 5 } + fadeOut(tween(160)))
            }, label = "side") { s -> SideBody(s, ls) }
            else SideBody(side, ls)
        }
    }
}

@Composable
private fun SideBody(side: Side, ls: LyricsState) = Box(Modifier.fillMaxSize()) {
    when (side) {
        Side.LYRICS -> LyricsView(ls)
        Side.QUEUE -> Column(Modifier.fillMaxSize()) { QueueView() }
    }
}

/** Переключатель «Текст | Очередь»: вкладки-корешки с вогнутыми нижними углами, перетекающие в тело панели. */
@Composable
fun SideToggle(
    selected: Side,
    onSelect: (Side) -> Unit,
    modifier: Modifier = Modifier,
    queueCount: Int? = null,
    trailing: (@Composable () -> Unit)? = null,
) {
    val tabs = listOf(
        FolderTab(Side.LYRICS, "Текст", icon = Ic.lyrics),
        FolderTab(Side.QUEUE, "Очередь", icon = Ic.queue, badge = queueCount?.toString()),
    )
    FolderTabBar(tabs = tabs, selected = selected, onSelect = onSelect, modifier = modifier, trailing = trailing)
}

@Composable
private fun QueueView() {
    val p = pal
    val queue by Player.queue.collectAsState()
    val index by Player.index.collectAsState()
    val state = rememberLazyListState()
    var filter by remember { mutableStateOf("") }
    val q = filter.trim()
    LaunchedEffect(index, q) { if (q.isEmpty() && index > 1) state.animateScrollToItem((index - 1).coerceAtLeast(0)) }
    if (queue.isEmpty()) Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { Empty("Очередь пуста") }
    else {
        // drag любых треков очереди (прошлых, текущего и будущих): плавный сдвиг соседей при перетаскивании
        val density = androidx.compose.ui.platform.LocalDensity.current
        val rowHpx = with(density) { 52.dp.toPx() }
        var dragging by remember { mutableStateOf<Pair<Int, Offset>?>(null) }   // индекс → offset от исходной позиции
        // фильтр: показываем с исходными индексами очереди — jump/removeAt не ломаются; drag при фильтре выключен
        val draggable = q.isEmpty() && queue.size > 1
        val visible = remember(queue, q) {
            val items = queue.withIndex().toList()
            if (q.isEmpty()) items else items.filter { trackMatches(it.value, q) }
        }
        Column(Modifier.fillMaxSize()) {
            if (queue.size > 4 || filter.isNotEmpty()) {
                FilterField(filter, { filter = it }, Modifier.fillMaxWidth().padding(horizontal = 8.dp, vertical = 2.dp), placeholder = "Фильтр в очереди", inPanel = true)
            }
            Box(Modifier.weight(1f).fillMaxWidth()) {
            LazyColumn(Modifier.fillMaxSize().verticalEdgeFade(bottom = 20.dp), state, contentPadding = PaddingValues(bottom = 12.dp)) {
                itemsIndexed(visible, key = { _, (i, t) -> "$i/${t.mediaId}" }) { vi, (i, t) ->
                    val past = i < index
                    val isDragging = dragging?.first == i
                    val dragOffset = if (isDragging) dragging!!.second.y else 0f
                    val rawShift = if (dragging != null && !isDragging && draggable) {
                        val from = dragging!!.first
                        val dy = dragging!!.second.y
                        val target = (from + (dy / rowHpx).roundToInt()).coerceIn(0, queue.lastIndex)
                        when {
                            from > target && i in target until from -> rowHpx      // освобождаем место сверху — сдвигаем вниз
                            from < target && i in (from + 1)..target -> -rowHpx    // освобождаем место снизу — сдвигаем вверх
                            else -> 0f
                        }
                    } else 0f
                    val shift by animateFloatAsState(rawShift, tween(if (Look.motion && dragging != null) 130 else 0, easing = EaseLux), label = "qshift")
                    Row2(Modifier.graphicsLayer { translationY = dragOffset + shift }
                        .zIndex(if (isDragging) 1f else 0f)) {
                        // ручка перетаскивания доступна для всех треков (в том числе прошлых — можно перетянуть обратно в очередь)
                        if (draggable) {
                            Box(Modifier.width(18.dp).height(44.dp).clip(R.sm)
                                .pointerHoverIcon(PointerIcon.Hand)
                                .pointerInput(i, draggable, queue.size) {
                                    detectDragGestures(
                                        onDragStart = { dragging = i to Offset.Zero },
                                        onDragEnd = {
                                            val curDrag = dragging
                                            dragging = null
                                            if (curDrag != null && queue.size > 1) {
                                                val from = curDrag.first
                                                val dy = curDrag.second.y
                                                val to = (from + (dy / rowHpx).roundToInt()).coerceIn(0, queue.lastIndex)
                                                if (to != from) Player.move(from, to)
                                            }
                                        },
                                        onDragCancel = { dragging = null },
                                    ) { _, delta -> dragging?.let { cur -> dragging = cur.first to cur.second + delta } }
                                },
                                contentAlignment = Alignment.Center) {
                                Icon(Ic.queue, p.muted.copy(alpha = if (past) .35f else .5f), size = 13.dp)
                            }
                        } else Box(Modifier.width(18.dp))
                        TrackRow(t, vi, { Player.jump(i) }, Modifier.then(if (past) Modifier.graphicsLayer { alpha = 0.55f } else Modifier),
                            dense = true, onRemove = { Player.removeAt(i) }, showLike = false, query = q)
                    }
                }
            }
            }
        }
    }
}

@Composable
private fun LyricsView(ls: LyricsState) {
    val p = pal
    val track by Player.current.collectAsState()
    val l = ls.lyrics
    when {
        track == null -> Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { Empty("Текст появится у играющего трека") }
        ls.loading -> Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { Txt("Ищу текст…", color = p.muted) }
        l == null -> Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { Empty("Текст не найден") }
        l.synced != null -> SyncedLyricsView(l.synced!!.lines)
        else -> Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(6.dp)) {
            Txt(l.plain, Modifier.fillMaxWidth(), style = T.body.copy(fontSize = 14.sp, lineHeight = 22.sp, textAlign = TextAlign.Center), maxLines = Int.MAX_VALUE)
            Spacer(Modifier.height(20.dp))
        }
    }
}

@Composable
private fun SyncedLyricsView(lines: List<Lyrics.SyncedLyrics.Line>) {
    val p = pal
    val timeState = Player.time.collectAsState()
    val cur by remember(lines) { androidx.compose.runtime.derivedStateOf { lines.indexOfLast { it.startMillis <= timeState.value + 250 } } }
    val state = rememberLazyListState()
    LaunchedEffect(cur) { if (cur >= 0) state.animateScrollToItem((cur - 3).coerceAtLeast(0)) }
    Box(Modifier.fillMaxSize()) {
        LazyColumn(Modifier.fillMaxSize().verticalEdgeFade(top = 28.dp, bottom = 28.dp), state, contentPadding = PaddingValues(vertical = 40.dp, horizontal = 6.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            itemsIndexed(lines, key = { i, line -> "$i:${line.startMillis}" }) { i, line ->
                val on = i == cur
                // текущая строка — на переднем плане (акцент), остальные серые и тускнеют с расстоянием от неё;
                // перетекание строчки в строчку — плавным цветовым tween
                val d = cur - i
                val target = when {
                    on -> p.acc
                    d > 0 -> p.muted.copy(alpha = (0.45f - 0.06f * (d - 1)).coerceAtLeast(0.2f))
                    else -> p.muted.copy(alpha = (0.52f - 0.07f * (-d - 1)).coerceAtLeast(0.22f))
                }
                val color by animateColorAsState(target, tween(450, easing = EaseLux))
                // одна высота строки для всех: акцент — цветом и весом, без скачков; без ripple-подложки
                val src = remember { MutableInteractionSource() }
                Txt(line.text?.ifBlank { "♪" } ?: "♪", Modifier.fillMaxWidth().clip(R.sm)
                    .clickable(src, indication = null) { Player.seek(line.startMillis) }
                    .pointerHoverIcon(PointerIcon.Hand).padding(4.dp),
                    color, T.body.copy(fontSize = 16.sp, lineHeight = 24.sp, fontWeight = if (on) FontWeight.Bold else FontWeight.Medium,
                        textAlign = TextAlign.Center), maxLines = 4)
            }
        }
    }
}
