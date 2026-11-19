package melos.ui

import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.ContextMenuArea
import androidx.compose.foundation.ContextMenuItem
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.hoverable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsHoveredAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.PointerIcon
import androidx.compose.ui.input.pointer.pointerHoverIcon
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import com.badmanners.murglar.lib.core.model.node.Node
import com.badmanners.murglar.lib.core.model.node.Node.Companion.bestCoverUrl
import com.badmanners.murglar.lib.core.model.node.NodeType
import com.badmanners.murglar.lib.core.model.track.BaseTrack
import melos.download.Downloads
import melos.host.Services
import melos.library.Library
import melos.player.Player
import melos.player.Status

@Composable
fun TrackRow(
    track: BaseTrack, index: Int, onPlay: () -> Unit, modifier: Modifier = Modifier,
    showCover: Boolean = true, onRemove: (() -> Unit)? = null, dense: Boolean = false, showLike: Boolean = true,
    trailing: (@Composable () -> Unit)? = null,                    // перед длительностью: например, качество и площадки
    query: String = "",                                            // фильтр списка: совпадения подсвечиваются
) {
    val p = pal
    val current by Player.current.collectAsState()
    val status by Player.status.collectAsState()
    val favs by Library.favorites.items.collectAsState()
    val serviceLikes by melos.library.ServiceLikes.ids.collectAsState()
    val downloads by Downloads.states.collectAsState()
    val isCurrent = current?.mediaId == track.mediaId
    val liked = track.mediaId in serviceLikes || favs.any { it.mediaId == track.mediaId }
    val src = remember { MutableInteractionSource() }
    val hovered by src.collectIsHoveredAsState()
    val clipboard = LocalClipboardManager.current
    val service = Services.forTrack(track)
    // двойной клик успевает дважды позвать onPlay — второй перезапускает трек с начала; глушим
    val lastPlay = remember { androidx.compose.runtime.mutableLongStateOf(0L) }
    fun playOnce() { val now = System.currentTimeMillis(); if (now - lastPlay.longValue > 400) { lastPlay.longValue = now; onPlay() } }

    ContextMenuArea(items = {
        buildList {
            add(ContextMenuItem("Сыграть следующим") { Player.playNext(track) })
            add(ContextMenuItem("Добавить в очередь") { Player.enqueue(listOf(track)) })
            add(ContextMenuItem(if (liked) "Убрать из избранного" else "В избранное") { Player.toggleLike(track) })
            add(ContextMenuItem(if (Library.isDisliked(track)) "Убрать из «Не нравится»" else "Не нравится") { Player.toggleDislike(track) })
            add(ContextMenuItem("Сохранить на устройство…") { saveToDevice(listOf(track)) })
            runCatching { service?.murglar?.nodeResolver?.getRelatedNodePaths(track) }.getOrNull().orEmpty().forEach { rel ->
                add(ContextMenuItem(rel.name) { Nav.go(Screen.OpenPath(rel.path, rel.name)) })
            }
            track.serviceUrl?.let { url ->
                add(ContextMenuItem("Копировать ссылку") { clipboard.setText(AnnotatedString(url)) })
                if (url.startsWith("http")) add(ContextMenuItem("Открыть в браузере") { melos.core.Browse.url(url) })
            }
            onRemove?.let { add(ContextMenuItem("Убрать") { it() }) }
        }
    }) {
        Row(
            modifier.fillMaxWidth().heightIn(min = if (dense) 52.dp else 56.dp).clip(R.md)
                .background(when { isCurrent -> p.acc.copy(alpha = .10f); hovered -> p.txt.copy(alpha = .05f); else -> Color.Transparent })
                .hoverable(src).clickable { playOnce(); BrainBus.absorb() }.pointerHoverIcon(PointerIcon.Hand)
                .padding(horizontal = 8.dp, vertical = if (dense) 4.dp else 6.dp),
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            // обложка — переход на страницу трека (строка целиком — играть)
            if (showCover) Box(Modifier.clip(R.sm).clickable { Nav.go(Screen.Track(track)) }, contentAlignment = Alignment.Center) {
                Cover(track.smallCoverUrl ?: track.bigCoverUrl, if (dense) 34.dp else 40.dp)
                if (isCurrent) Box(Modifier.size(if (dense) 34.dp else 40.dp).clip(R.sm).background(Color.Black.copy(alpha = .45f)), contentAlignment = Alignment.Center) {
                    Bars(status == Status.PLAYING, Color.White)
                }
            } else Box(Modifier.width(24.dp), contentAlignment = Alignment.Center) {
                if (isCurrent) Bars(status == Status.PLAYING, p.acc) else Txt("${index + 1}", color = p.muted, style = T.num)
            }
            Column(Modifier.weight(1f)) {
                Txt(highlighted(track.fullTitle, query, p.acc), color = if (isCurrent) p.acc else p.txt, style = T.body.copy(fontWeight = FontWeight.Medium))
                Txt(highlighted(listOfNotNull(track.artists.ifEmpty { null }, track.albumName?.takeIf { !dense }).joinToString(" · "), query, p.acc),
                    color = p.muted, style = T.small)
            }
            if (hovered || (liked && showLike)) Row2(gap = 0.dp) {
                if (hovered) {
                    IconBtn(Ic.playNext, { Player.playNext(track) }, size = 15.dp)
                    IconBtn(Ic.plus, { Player.enqueue(listOf(track)) }, size = 15.dp)
                    if (onRemove != null) IconBtn(Ic.x, onRemove, size = 14.dp)
                }
                if (showLike) IconBtn(if (liked) Ic.heartOn else Ic.heart, { Player.toggleLike(track); if (!liked) BrainBus.heart() }, size = 15.dp, active = liked, modifier = Modifier.shake(Player.likeFailedAt))
            } else if (onRemove != null) Box(Modifier.width(40.dp))    // строка без сердца — колонка всё равно держит ширину
            trailing?.invoke()
            // колонка «скачано» постоянной ширины: сердечки и длительности не сдвигаются между строками
            Box(Modifier.width(20.dp), contentAlignment = Alignment.CenterEnd) {
                when (val d = downloads[track.mediaId]) {
                    is Downloads.State.Running -> Txt("${(d.progress * 100).toInt()}%", color = p.acc, style = T.num)
                    else -> if (melos.download.DownloadIndex.has(track.mediaId)) Icon(Ic.check, p.ok, size = 13.dp)  // индекс переживает перезапуск
                }
            }
            Box(Modifier.width(44.dp), contentAlignment = Alignment.CenterEnd) {
                Txt(if (track.durationMs > 0) fmt(track.durationMs) else "LIVE", color = if (track.durationMs > 0) p.muted else p.critical, style = T.num)
            }
        }
    }
}

@Composable
fun Bars(playing: Boolean, color: Color) {
    val inf = rememberInfiniteTransition()
    val hs = listOf(0, 140, 280).map { d ->
        if (playing && Look.motion) inf.animateFloat(0.3f, 1f, infiniteRepeatable(tween(420, d, easing = EaseHeavy), RepeatMode.Reverse)).value else 0.45f
    }
    Row(Modifier.height(13.dp), horizontalArrangement = Arrangement.spacedBy(2.dp), verticalAlignment = Alignment.Bottom) {
        hs.forEach { h -> Box(Modifier.width(3.dp).fillMaxHeight(h).clip(R.pill).background(color)) }
    }
}

@Composable
fun NodeCard(node: Node, modifier: Modifier = Modifier, index: Int = 0, onClick: () -> Unit) {
    val p = pal
    val src = remember { MutableInteractionSource() }
    val hovered by src.collectIsHoveredAsState()
    val round = node.nodeType == NodeType.ARTIST
    val fallback = when (node.nodeType) { NodeType.ARTIST -> Ic.user; NodeType.ALBUM -> Ic.disc; NodeType.PLAYLIST -> Ic.list; NodeType.RADIO -> Ic.wave; else -> Ic.folder }
    Column(
        modifier.width(150.dp).enter(index, node.nodePath).clip(R.md).hoverable(src)
            .background(if (hovered) p.txt.copy(alpha = .05f) else Color.Transparent)
            .clickable(onClick = onClick).pointerHoverIcon(PointerIcon.Hand).padding(8.dp),
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Box {
            Cover(node.bestCoverUrl, 134.dp, shape = R.md, fallback = fallback, round = round)
            if (node.nodeType == NodeType.RADIO) Box(Modifier.align(Alignment.BottomEnd).padding(6.dp).size(30.dp).clip(CircleShape).background(p.acc), contentAlignment = Alignment.Center) {
                Icon(Ic.play, p.accInk, size = 14.dp)
            }
        }
        Txt(node.nodeName, style = T.body.copy(fontWeight = FontWeight.Medium), maxLines = 2)
        node.nodeSummary?.takeIf { it.isNotBlank() }?.let { Txt(it, color = p.muted, style = T.small, maxLines = 2) }
    }
}

@Composable
fun DirRow(node: Node, onClick: () -> Unit) {
    val p = pal
    Row(Modifier.fillMaxWidth().clip(R.md).lux(onClick, R.md, bloom = false).padding(horizontal = 8.dp, vertical = 7.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
        Icon(if (node.nodeType == NodeType.RADIO) Ic.wave else Ic.folder, p.muted, size = 16.dp)
        Txt(node.nodeName, Modifier.weight(1f))
        node.nodeSummary?.let { Txt(it, color = p.muted, style = T.small) }
        Icon(Ic.right, p.muted, size = 14.dp)
    }
}

/** «Сохранить на устройство…»: выбрать папку (на маке — системный диалог Finder) и сохранить туда треки с тегами и обложкой. */
fun saveToDevice(tracks: List<com.badmanners.murglar.lib.core.model.track.BaseTrack>) {
    if (tracks.isEmpty()) return
    val dir = pickFolder(melos.download.Downloads.folder) ?: return
    melos.download.Downloads.download(tracks, dir)
    melos.host.Toasts.shortNotify(if (tracks.size == 1) "Сохраняю в ${dir.name}" else "Сохраняю ${tracks.size} треков в ${dir.name}")
}

private fun pickFolder(start: java.io.File): java.io.File? {
    if (melos.core.Paths.isMac) {
        System.setProperty("apple.awt.fileDialogForDirectories", "true")
        try {
            val d = java.awt.FileDialog(null as java.awt.Frame?, "Куда сохранить", java.awt.FileDialog.LOAD)
            d.directory = start.apply { mkdirs() }.path
            d.isVisible = true
            return d.file?.let { java.io.File(d.directory, it) }
        } finally { System.setProperty("apple.awt.fileDialogForDirectories", "false") }
    }
    val ch = javax.swing.JFileChooser(start).apply { fileSelectionMode = javax.swing.JFileChooser.DIRECTORIES_ONLY; dialogTitle = "Куда сохранить" }
    return if (ch.showOpenDialog(null) == javax.swing.JFileChooser.APPROVE_OPTION) ch.selectedFile else null
}

fun openNode(node: Node) {
    if (node.nodeType == NodeType.RADIO && node is com.badmanners.murglar.lib.core.model.radio.BaseRadio) {
        Player.playRadio(node); BrainBus.wave(1.2f); return
    }
    melos.host.Pins.rememberLast(node)
    Nav.go(Screen.Open(node))
}
