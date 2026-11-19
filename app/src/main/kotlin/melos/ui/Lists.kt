package melos.ui

import androidx.compose.runtime.Composable
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.background
import androidx.compose.ui.draw.clip
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import com.badmanners.murglar.lib.core.model.node.Node
import com.badmanners.murglar.lib.core.model.track.BaseTrack
import melos.core.Settings
import melos.library.Snap
import melos.library.Library
import melos.search.TrackMatch

// Сортировка, фильтры и подсветка совпадений для списков треков.

enum class SortKey { SERVICE, TITLE, ARTIST, ALBUM, DURATION }

data class TrackSort(val key: SortKey, val ascending: Boolean = true)

/** Сортировка списка переживает пересборку экрана и запоминается по ключу списка. */
@Composable
fun rememberTrackSort(listKey: String): MutableState<TrackSort> {
    // формат "KEY:1/0" — data class без valueOf
    val saved = remember {
        Settings.store.string("sort:$listKey")?.split(':')?.takeIf { it.size == 2 }?.let { (k, a) ->
            runCatching { TrackSort(SortKey.valueOf(k), a == "1") }.getOrNull()
        }
    }
    return remember(listKey) { mutableStateOf(saved ?: TrackSort(SortKey.SERVICE)) }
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

/** Поле фильтра списков: ввод + крестик очистки; последний фильтр запоминается глобально. */
@Composable
fun FilterField(value: String, onChange: (String) -> Unit, modifier: Modifier = Modifier, placeholder: String = "") {
    Box(modifier) {
        Input(value, { onChange(it); ListFilter.text = it }, Modifier.fillMaxWidth(), placeholder = placeholder, leading = Ic.search)
        if (value.isNotEmpty()) IconBtn(Ic.x, { onChange("") }, modifier = Modifier.align(Alignment.CenterEnd).padding(end = 6.dp), size = 16.dp)
    }
}

@Composable
fun SortPill(sort: MutableState<TrackSort>) {
    val labels = listOf(SortKey.SERVICE to "Сервис", SortKey.TITLE to "Название", SortKey.ARTIST to "Исполнитель", SortKey.ALBUM to "Альбом", SortKey.DURATION to "Длительность")
    val current = labels.first { it.first == sort.value.key }.second
    Pill("Сортировка: $current${if (sort.value.ascending) " ↑" else " ↓"}", icon = Ic.list) {
        val next = if (sort.value.key == SortKey.DURATION && !sort.value.ascending) TrackSort(SortKey.SERVICE)
        else if (!sort.value.ascending) TrackSort(labels[(labels.indexOfFirst { it.first == sort.value.key } + 1) % labels.size].first)
        else sort.value.copy(ascending = false)
        sort.value = next
    }
}

@Composable
fun SkeletonRows(count: Int) {
    Column(verticalArrangement = Arrangement.spacedBy(6.dp), modifier = Modifier.fillMaxWidth().padding(horizontal = 8.dp)) {
        repeat(count) { Box(Modifier.fillMaxWidth().height(48.dp).clip(R.sm).background(pal.card.copy(alpha = .55f))) }
    }
}

fun nodeMatches(node: Node, query: String): Boolean =
    Library.wordsMatch(query, node.nodeName, node.nodeSummary.orEmpty())

/** Диапазоны совпадений слов запроса в тексте (регистр и ё/е не важны). */
private fun hitRanges(text: String, query: String): List<IntRange> {
    val words = query.trim().split(' ').filter { it.length >= 2 }.map { TrackMatch.norm(it) }
    if (words.isEmpty()) return emptyList()
    val hay = TrackMatch.norm(text)                          // замена ё→е не меняет длину — индексы валидны
    val out = mutableListOf<IntRange>()
    for (w in words) {
        var at = hay.indexOf(w)
        while (at >= 0) { out += at until (at + w.length); at = hay.indexOf(w, at + w.length) }
    }
    return out.sortedBy { it.first }
}

/** Совпадения слов запроса — акцентом и жирным. */
fun highlighted(text: String, query: String, accent: Color) = buildAnnotatedString {
    append(text)
    for (r in hitRanges(text, query)) {
        addStyle(SpanStyle(color = accent, fontWeight = androidx.compose.ui.text.font.FontWeight.Bold), r.first, r.last + 1)
    }
}
