package melos.ui

import androidx.compose.foundation.layout.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.unit.dp
import melos.library.Library
import melos.player.Player
import melos.player.Status

@Composable
fun MiniPlayer() {
    val p = pal
    val track by Player.current.collectAsState()
    val favs by Library.favorites.items.collectAsState()
    val likes by melos.library.ServiceLikes.ids.collectAsState()
    val dislikes by Library.dislikes.items.collectAsState()
    val liked = track?.let { t -> t.mediaId in likes || favs.any { it.mediaId == t.mediaId } } == true
    val disliked = track?.let { Library.isDisliked(it) } == true
    val status by Player.status.collectAsState()
    LaunchedEffect(track?.mediaId) { if (Look.brain) BrainBus.say(track?.fullTitle ?: "Melos") }
    BoxWithConstraints(Modifier.fillMaxSize()) {
        val topSafe = if (melos.core.Paths.isMac) 26.dp else 8.dp
        val controlsH = 72.dp
        val textScale = if (maxHeight < 220.dp) .52f else .65f
        val textReserve = (18f * 2.5f * textScale + 10f).dp              // 2 строки матричного шрифта + зазор
        val safeH = maxHeight.coerceAtLeast(1.dp)
        val safeW = maxWidth.coerceAtLeast(1.dp)
        val coreZone = (safeH - topSafe - controlsH - textReserve).coerceAtLeast(48.dp)
        val centerY = ((topSafe + coreZone * 0.5f) / safeH).coerceIn(0.22f, 0.50f)
        // радиус Brain = min(w, h*0.92)*0.36*scaleK — подбираем scaleK так, чтобы ядро не заходило на текст и кнопки
        val baseSpan = minOf(safeW, safeH * 0.92f).coerceAtLeast(1.dp)
        val scaleK = ((coreZone * 0.48f) / (baseSpan * 0.36f)).coerceIn(0.32f, 0.92f)
        if (Look.brain) {
            Brain(Modifier.fillMaxSize(), interactive = false, center = Offset(.5f, centerY),
                scaleK = scaleK, textBottomInset = controlsH.value, textScale = textScale, saySide = true)
        }
        Column(Modifier.fillMaxSize().padding(top = topSafe, start = 8.dp, end = 8.dp, bottom = 4.dp), horizontalAlignment = Alignment.CenterHorizontally) {
            if (!Look.brain) {
                Box(Modifier.weight(1f).fillMaxWidth().padding(horizontal = 8.dp), contentAlignment = Alignment.Center) {
                    Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        Txt(track?.fullTitle ?: "Melos", style = T.title)
                        track?.artists?.takeIf { it.isNotBlank() }?.let { Txt(it, color = p.muted, style = T.small) }
                    }
                }
            } else {
                Spacer(Modifier.weight(1f))
            }
            Seek(Modifier.fillMaxWidth())
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.Center, verticalAlignment = Alignment.CenterVertically) {
                IconBtn(if (liked) Ic.heartOn else Ic.heart, { track?.let { Player.toggleLike(it); if (!liked) { BrainBus.heart(); Bursts.fire() } } }, active = liked, shape = androidx.compose.foundation.shape.CircleShape)
                IconBtn(Ic.prev, Player::prev)
                RoundButton(if (status == Status.PLAYING) Ic.pause else Ic.play, { Player.toggle() }, size = 34.dp, filled = p.acc, tint = p.accInk, iconSize = 19.dp)
                IconBtn(Ic.next, Player::next)
                IconBtn(if (disliked) Ic.dislikeOn else Ic.dislike, { track?.let { Player.toggleDislike(it) } }, active = disliked, shape = androidx.compose.foundation.shape.CircleShape)
            }
        }
    }
}