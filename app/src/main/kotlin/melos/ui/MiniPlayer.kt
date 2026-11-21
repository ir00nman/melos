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
    LaunchedEffect(track?.mediaId) { BrainBus.say(track?.fullTitle ?: "Melos") }
    BoxWithConstraints(Modifier.fillMaxSize()) {
    val visualHeight = (maxHeight - 72.dp).coerceAtLeast(100.dp)
    val centerY = (30.dp + (visualHeight - 30.dp) * .38f) / maxHeight
    Brain(Modifier.fillMaxSize(), interactive = false, center = Offset(.5f, centerY),
        scaleK = (visualHeight / maxHeight) * .95f, textBottomInset = 70f, textScale = .65f, saySide = true)
    Column(Modifier.fillMaxSize().padding(top = 30.dp, start = 8.dp, end = 8.dp, bottom = 4.dp)) {
        Spacer(Modifier.weight(1f))
        Seek(Modifier.fillMaxWidth())
        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.Center, verticalAlignment = Alignment.CenterVertically) {
            IconBtn(if (liked) Ic.heartOn else Ic.heart, { track?.let { Player.toggleLike(it) } }, active = liked)
            IconBtn(Ic.prev, Player::prev)
            RoundButton(if (status == Status.PLAYING) Ic.pause else Ic.play, { Player.toggle() }, size = 34.dp, filled = p.acc, tint = p.accInk, iconSize = 19.dp)
            IconBtn(Ic.next, Player::next)
            IconBtn(if (disliked) Ic.dislikeOn else Ic.dislike, { track?.let { Player.toggleDislike(it) } }, active = disliked)
        }
    }
    }
}