package melos.ui

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import kotlinx.coroutines.launch
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.hoverable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsHoveredAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.PointerIcon
import androidx.compose.ui.input.pointer.pointerHoverIcon
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Popup
import androidx.compose.ui.window.PopupProperties
import com.badmanners.murglar.lib.core.model.node.Node
import com.badmanners.murglar.lib.core.model.track.BaseTrack
import melos.core.Settings
import melos.library.Library
import melos.library.Snap
import melos.search.TrackMatch

// Сортировка, фильтры и подсветка совпадений для списков треков.

fun tracksCount(n: Int): String {
    val mod100 = n % 100
    val mod10 = n % 10
    val word = when {
        mod100 in 11..19 -> "треков"
        mod10 == 1 -> "трек"
        mod10 in 2..4 -> "трека"
        else -> "треков"
    }
    return "$n $word"
}

enum class SortKey { SERVICE, TITLE, ARTIST, ALBUM, DURATION }

data class TrackSort(val key: SortKey, val ascending: Boolean = true)

/** Сортировка списка переживает пересборку экрана и запоминается по ключу списка. */
@Composable
fun rememberTrackSort(listKey: String): MutableState<TrackSort> = remember(listKey) {
    // формат "KEY:1/0" — data class без valueOf
    val saved = Settings.store.string("sort:$listKey")?.split(':')?.takeIf { it.size == 2 }?.let { (k, a) ->
        runCatching { TrackSort(SortKey.valueOf(k), a == "1") }.getOrNull()
    }
    val inner = mutableStateOf(saved ?: TrackSort(SortKey.SERVICE))
    object : MutableState<TrackSort> by inner {
        override var value: TrackSort
            get() = inner.value
            set(v) {
                inner.value = v
                Settings.store.put("sort:$listKey", "${v.key.name}:${if (v.ascending) "1" else "0"}")
            }
    }
}

/** SERVICE — порядок как в сервисе (не сортируем); остальное — по полям. */
fun trackComparator(sort: TrackSort): Comparator<BaseTrack> = when (sort.key) {
    SortKey.SERVICE -> Comparator<BaseTrack> { _, _ -> 0 }   // guard на вызове не всегда стоит — стабильный no-op
    SortKey.TITLE -> compareBy { TrackMatch.norm(it.fullTitle) }
    SortKey.ARTIST -> compareBy({ TrackMatch.norm(it.artists) }, { TrackMatch.norm(it.fullTitle) })
    SortKey.ALBUM -> compareBy({ TrackMatch.norm(it.albumName.orEmpty()) }, { (it.indexInAlbum ?: 0) }, { TrackMatch.norm(it.fullTitle) })
    SortKey.DURATION -> compareBy { it.durationMs }
}.let { c -> if (sort.ascending) c else c.reversed() }

fun snapComparator(sort: TrackSort): Comparator<Snap> = when (sort.key) {
    SortKey.SERVICE -> Comparator<Snap> { _, _ -> 0 }
    SortKey.TITLE -> compareBy { TrackMatch.norm(it.title) }
    SortKey.ARTIST -> compareBy({ TrackMatch.norm(it.artists) }, { TrackMatch.norm(it.title) })
    SortKey.ALBUM -> compareBy({ TrackMatch.norm(it.album.orEmpty()) }, { TrackMatch.norm(it.title) })
    SortKey.DURATION -> compareBy { it.durationMs }
}.let { c -> if (sort.ascending) c else c.reversed() }

/** Все слова запроса — в названии, исполнителе или альбоме. */
fun trackMatches(track: BaseTrack, query: String): Boolean =
    Library.wordsMatch(query, track.fullTitle, track.artists, track.albumName.orEmpty())

/** Поле фильтра списков: ввод + крестик очистки; ⌘F фокусирует, Esc очищает. */
@Composable
fun FilterField(value: String, onChange: (String) -> Unit, modifier: Modifier = Modifier, placeholder: String = "", inPanel: Boolean = false) {
    val requester = remember { FocusRequester() }
    DisposableEffect(requester, inPanel) {
        if (inPanel) ListFilter.panelFocus = requester else ListFilter.stageFocus = requester
        onDispose {
            if (inPanel && ListFilter.panelFocus === requester) ListFilter.panelFocus = null
            if (!inPanel && ListFilter.stageFocus === requester) ListFilter.stageFocus = null
            if (ListFilter.clear != null && !ListFilter.available) ListFilter.reset()
        }
    }
    Box(modifier) {
        Input(
            value,
            { onChange(it); ListFilter.text = it },
            Modifier.fillMaxWidth().focusRequester(requester).onFocusChanged { st ->
                if (st.isFocused) {
                    ListFilter.focused = true
                    ListFilter.text = value
                    ListFilter.clear = { onChange(""); ListFilter.text = "" }
                } else if (ListFilter.focused) {
                    ListFilter.focused = false
                }
            },
            placeholder = placeholder,
            leading = Ic.search,
        )
        if (value.isNotEmpty()) IconBtn(Ic.x, { onChange(""); ListFilter.text = "" }, modifier = Modifier.align(Alignment.CenterEnd).padding(end = 6.dp), size = 16.dp)
    }
}

/**
 * Выпадающий список сортировки, «вытекающий» из кнопки: при открытии кнопка и меню сливаются
 * в единую фигуру одного цвета с вогнутым переходом между шириной кнопки и шириной списка.
 */
@Composable
fun SortPill(sort: MutableState<TrackSort>, alignEnd: Boolean = true) {
    val p = pal
    val labels = listOf(
        SortKey.SERVICE to "По умолчанию",
        SortKey.TITLE to "Название",
        SortKey.ARTIST to "Исполнитель",
        SortKey.ALBUM to "Альбом",
        SortKey.DURATION to "Длительность",
    )
    var open by remember { mutableStateOf(false) }
    var btnW by remember { mutableIntStateOf(0) }
    var btnH by remember { mutableIntStateOf(0) }
    val density = LocalDensity.current
    val current = labels.first { it.first == sort.value.key }.second
    val arrow = if (sort.value.key == SortKey.SERVICE) "" else if (sort.value.ascending) " ↑" else " ↓"
    val active = sort.value.key != SortKey.SERVICE
    val menuBg = p.card2.copy(alpha = 1f)
    val triggerBg by animateColorAsState(
        when {
            open -> menuBg
            active -> p.acc.copy(alpha = if (p.dark) .20f else .15f)
            else -> p.txt.copy(alpha = if (p.dark) .08f else .06f)
        },
        tween(180, easing = EaseLux),
    )
    val chevRot by animateFloatAsState(if (open) 180f else 0f, tween(220, easing = EaseLux))
    val triggerShape = if (open) RoundedCornerShape(topStart = 10.dp, topEnd = 10.dp) else R.btn

    Box {
        Row(
            Modifier
                .onSizeChanged { btnW = it.width; btnH = it.height }
                .heightIn(min = 38.dp)
                .lux({ open = !open }, triggerShape, bloom = !open && !active)
                .background(triggerBg, triggerShape)
                .padding(horizontal = 12.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(7.dp),
        ) {
            Icon(Ic.list, if (active || open) p.acc else p.txt.copy(alpha = .78f), size = 15.dp)
            Txt(
                "$current$arrow",
                color = if (active || open) p.txt else p.txt.copy(alpha = .88f),
                style = T.small.copy(fontSize = 13.sp, fontWeight = if (active || open) FontWeight.SemiBold else FontWeight.Medium),
            )
            Icon(Ic.chevronDown, p.muted, Modifier.graphicsLayer { rotationZ = chevRot }, size = 14.dp)
        }

        if (open) {
            // Вогнутый «вытекающий» переход рисуем только если сама кнопка уже списка фильтров; иначе — прямое продолжение той же ширины
            val minMenuDp = 168.dp
            val minMenuPx = with(density) { minMenuDp.roundToPx() }
            val hasStep = btnW + with(density) { 10.dp.roundToPx() } < minMenuPx
            val earDp = if (hasStep) 10.dp else 0.dp
            val earPx = with(density) { earDp.roundToPx() }
            val menuW = with(density) { if (hasStep) minMenuDp else btnW.toDp() }
            val pop = remember { Animatable(if (Look.motion) 0f else 1f) }
            LaunchedEffect(Unit) { pop.animateTo(1f, tween(220, easing = EaseLux)) }
            val bodyPath = remember { Path() }

            Popup(
                alignment = if (alignEnd) Alignment.TopEnd else Alignment.TopStart,
                offset = IntOffset(0, (btnH - earPx).coerceAtLeast(0)),
                onDismissRequest = { open = false },
                properties = PopupProperties(focusable = true),
            ) {
                Box(
                    Modifier
                        .width(menuW)
                        .graphicsLayer {
                            val v = pop.value
                            alpha = v
                            scaleY = 0.88f + 0.12f * v
                            transformOrigin = TransformOrigin(if (alignEnd) 1f else 0f, 0f)
                        }
                        .drawBehind {
                            val w = size.width
                            val h = size.height
                            val ear = earDp.toPx()
                            val r = 10.dp.toPx()
                            val bw = btnW.toFloat().coerceAtMost(w)
                            bodyPath.reset()
                            if (!hasStep) {
                                // Прямой стык шириной ровно с кнопку — без ступеньки и вогнутого ушка
                                bodyPath.moveTo(0f, 0f)
                                bodyPath.lineTo(0f, h - r)
                                bodyPath.quadraticTo(0f, h, r, h)
                                bodyPath.lineTo(w - r, h)
                                bodyPath.quadraticTo(w, h, w, h - r)
                                bodyPath.lineTo(w, 0f)
                                bodyPath.close()
                            } else if (alignEnd) {
                                val stepX = (w - bw).coerceAtLeast(0f)
                                val cEar = ear.coerceAtMost(stepX * 0.5f)
                                bodyPath.moveTo(stepX, 0f)
                                bodyPath.quadraticTo(stepX, ear, stepX - cEar, ear)
                                bodyPath.lineTo(r, ear)
                                bodyPath.quadraticTo(0f, ear, 0f, ear + r)
                                bodyPath.lineTo(0f, h - r)
                                bodyPath.quadraticTo(0f, h, r, h)
                                bodyPath.lineTo(w - r, h)
                                bodyPath.quadraticTo(w, h, w, h - r)
                                bodyPath.lineTo(w, ear)
                                bodyPath.lineTo(stepX, ear)
                                bodyPath.close()
                            } else {
                                val stepX = bw.coerceAtMost(w)
                                val cEar = ear.coerceAtMost((w - stepX) * 0.5f)
                                bodyPath.moveTo(0f, ear)
                                bodyPath.lineTo(0f, h - r)
                                bodyPath.quadraticTo(0f, h, r, h)
                                bodyPath.lineTo(w - r, h)
                                bodyPath.quadraticTo(w, h, w, h - r)
                                bodyPath.lineTo(w, ear + r)
                                bodyPath.quadraticTo(w, ear, w - r, ear)
                                bodyPath.lineTo(stepX + cEar, ear)
                                bodyPath.quadraticTo(stepX, ear, stepX, 0f)
                                bodyPath.lineTo(stepX, ear)
                                bodyPath.close()
                            }
                            drawPath(bodyPath, menuBg)
                        }
                        .padding(top = earDp + 4.dp, bottom = 6.dp, start = 6.dp, end = 6.dp),
                ) {
                    val rowH = 34.dp
                    val rowGap = 2.dp
                    val rowHPx = with(density) { rowH.toPx() }
                    val rowStepPx = with(density) { (rowH + rowGap).toPx() }
                    var hovIdx by remember { mutableStateOf<Int?>(null) }
                    val hoverY = remember { Animatable(0f) }
                    val hoverAlpha = remember { Animatable(0f) }
                    LaunchedEffect(hovIdx) {
                        val t = hovIdx
                        if (t != null) {
                            val ty = t * rowStepPx
                            if (!Look.motion || hoverAlpha.value < 0.05f) {
                                hoverY.snapTo(ty)
                                hoverAlpha.animateTo(1f, tween(if (Look.motion) 60 else 0, easing = EaseLux))
                            } else {
                                launch { hoverY.animateTo(ty, spring(dampingRatio = 0.88f, stiffness = 3600f)) }
                                launch { hoverAlpha.animateTo(1f, tween(55, easing = EaseLux)) }
                            }
                        } else {
                            kotlinx.coroutines.delay(40)
                            hoverAlpha.animateTo(0f, tween(if (Look.motion) 85 else 0, easing = EaseLux))
                        }
                    }
                    val hovTint = p.txt.copy(alpha = if (p.dark) .07f else .05f)
                    Column(
                        Modifier.fillMaxWidth().drawBehind {
                            val ha = hoverAlpha.value
                            if (ha > 0.005f) {
                                val r = 8.dp.toPx()
                                drawRoundRect(hovTint.copy(alpha = hovTint.alpha * ha), Offset(0f, hoverY.value), Size(size.width, rowHPx), CornerRadius(r, r))
                            }
                        },
                        verticalArrangement = Arrangement.spacedBy(rowGap),
                    ) {
                        labels.forEachIndexed { idx, (key, label) ->
                            val isCur = sort.value.key == key
                            val src = remember(key) { MutableInteractionSource() }
                            val hovered by src.collectIsHoveredAsState()
                            LaunchedEffect(hovered) {
                                if (hovered) hovIdx = idx else if (hovIdx == idx) hovIdx = null
                            }
                            Row(
                                Modifier
                                    .fillMaxWidth()
                                    .height(rowH)
                                    .clip(R.sm)
                                    .background(if (isCur) p.acc.copy(alpha = if (p.dark) .16f else .12f) else Color.Transparent)
                                    .hoverable(src)
                                    .clickable(src, null) {
                                        if (key == SortKey.SERVICE) {
                                            sort.value = TrackSort(SortKey.SERVICE, true)
                                            open = false
                                        } else if (isCur) {
                                            sort.value = sort.value.copy(ascending = !sort.value.ascending)
                                        } else {
                                            sort.value = TrackSort(key, true)
                                            open = false
                                        }
                                    }
                                    .pointerHoverIcon(PointerIcon.Hand)
                                    .padding(horizontal = 10.dp),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                            ) {
                                Txt(
                                    label,
                                    Modifier.weight(1f),
                                    color = if (isCur) p.acc else p.txt.copy(alpha = .9f),
                                    style = T.small.copy(fontSize = 13.sp, fontWeight = if (isCur) FontWeight.SemiBold else FontWeight.Normal),
                                )
                                if (isCur) {
                                    if (key == SortKey.SERVICE) Icon(Ic.check, p.acc, size = 14.dp)
                                    else Txt(if (sort.value.ascending) "↑" else "↓", color = p.acc, style = T.num.copy(fontSize = 13.sp, fontWeight = FontWeight.SemiBold))
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
fun SkeletonRows(count: Int) {
    val fill = if (pal.dark) pal.card2 else pal.bd.copy(alpha = .45f)
    Column(verticalArrangement = Arrangement.spacedBy(6.dp), modifier = Modifier.fillMaxWidth().padding(horizontal = 8.dp)) {
        repeat(count) { Box(Modifier.fillMaxWidth().height(48.dp).clip(R.sm).background(fill)) }
    }
}

fun nodeMatches(node: Node, query: String): Boolean =
    Library.wordsMatch(query, node.nodeName, node.nodeSummary.orEmpty())

/** Посимвольная нормализация 1-к-1 (регистр + ё→е): сохраняет точную длину и позиции символов исходной строки. */
private fun foldChars(s: String): String {
    val sb = StringBuilder(s.length)
    for (i in s.indices) {
        val c = s[i].lowercaseChar()
        sb.append(if (c == 'ё') 'е' else c)
    }
    return sb.toString()
}

/** Диапазоны совпадений слов запроса в тексте (регистр и ё/е не важны). */
private fun hitRanges(text: String, query: String): List<IntRange> {
    if (query.isBlank() || text.isEmpty()) return emptyList()
    val words = query.trim().split(' ').map { foldChars(it) }.filter { it.length >= 2 }
    if (words.isEmpty()) return emptyList()
    val hay = foldChars(text)
    val out = mutableListOf<IntRange>()
    for (w in words) {
        var at = hay.indexOf(w)
        while (at >= 0) {
            val end = (at + w.length - 1).coerceAtMost(text.lastIndex)
            if (at <= end) out += at..end
            at = hay.indexOf(w, at + w.length)
        }
    }
    return out.sortedBy { it.first }
}

/** Совпадения слов запроса — акцентом и жирным. */
fun highlighted(text: String, query: String, accent: Color) = buildAnnotatedString {
    append(text)
    if (query.isBlank()) return@buildAnnotatedString
    for (r in hitRanges(text, query)) {
        addStyle(SpanStyle(color = accent, fontWeight = androidx.compose.ui.text.font.FontWeight.Bold), r.first, (r.last + 1).coerceAtMost(text.length))
    }
}
