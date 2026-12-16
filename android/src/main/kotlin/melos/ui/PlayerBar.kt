package melos.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.detectVerticalDragGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import melos.library.Library
import melos.player.Player
import melos.player.Repeat
import melos.player.Status
import melos.player.VlcEngine

// Мини-плеер над нижней навигацией: тап или свайп вверх открывает полноэкранный плеер.
@Composable
fun MiniPlayer(onOpen: () -> Unit) {
    val p = pal
    val track by Player.current.collectAsState()
    val status by Player.status.collectAsState()
    val time by Player.time.collectAsState()
    val length by Player.length.collectAsState()
    val playing = status == Status.PLAYING
    val t = track ?: return
    val frac = if (length > 0) (time.toFloat() / length).coerceIn(0f, 1f) else 0f

    Column(
        Modifier.fillMaxWidth().padding(horizontal = 10.dp, vertical = 6.dp).clip(R.lg).background(p.card)
            .pointerInput(onOpen) {
                var dy = 0f
                detectVerticalDragGestures(
                    onDragStart = { dy = 0f },
                    onDragEnd = { if (dy < -40f) onOpen() },
                    onVerticalDrag = { _, dragAmount -> dy += dragAmount },
                )
            }
            .clickable(onClick = onOpen),
    ) {
        Canvas(Modifier.fillMaxWidth().height(2.5.dp)) {
            drawRect(p.txt.copy(alpha = 0.10f))
            drawRect(p.acc, size = Size(size.width * frac, size.height))
        }
        Row(
            Modifier.fillMaxWidth().padding(horizontal = 10.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(11.dp),
        ) {
            Cover(t.smallCoverUrl ?: t.bigCoverUrl, 44.dp, shape = R.sm)
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(1.dp)) {
                Txt(t.fullTitle, Modifier.marqueeLine(), style = T.body.copy(fontWeight = FontWeight.SemiBold), maxLines = 1)
                Txt(t.artists, color = p.muted, style = T.small, maxLines = 1)
            }
            Box(
                Modifier.size(40.dp).clip(CircleShape).background(p.acc).clickable { Player.toggle() },
                contentAlignment = Alignment.Center,
            ) {
                Icon(if (playing) Ic.pause else Ic.play, p.accInk, size = 20.dp)
            }
            Box(
                Modifier.size(38.dp).clip(CircleShape).clickable { Player.next() },
                contentAlignment = Alignment.Center,
            ) {
                Icon(Ic.next, p.txt, size = 21.dp)
            }
        }
    }
}

// Полноэкранный плеер: свайп вниз сворачивает, адаптивная обложка, единый стиль кнопок,
// рабочие шторки Текста, Очереди и Эквалайзера.
@Composable
fun NowPlaying(
    onClose: () -> Unit,
    onOpenSide: (Side) -> Unit,
    onOpenEq: () -> Unit,
) {
    val p = pal
    val track by Player.current.collectAsState()
    val status by Player.status.collectAsState()
    val shuffle by Player.shuffle.collectAsState()
    val repeat by Player.repeat.collectAsState()
    val favs by Library.favorites.items.collectAsState()
    val serviceLikes by melos.library.ServiceLikes.ids.collectAsState()
    val audioInfo by VlcEngine.liveAudioInfo.collectAsState()
    val eqOn by Player.eqOn.collectAsState()
    val t = track ?: return
    val playing = status == Status.PLAYING
    val liked = t.mediaId in serviceLikes || favs.any { it.mediaId == t.mediaId }
    val disliked = Library.isDisliked(t)
    val live = Player.isLive(t)
    var dragDown by remember { mutableFloatStateOf(0f) }

    Column(
        Modifier.fillMaxSize().statusBarsPadding().navigationBarsPadding()
            .pointerInput(onClose) {
                detectVerticalDragGestures(
                    onDragStart = { dragDown = 0f },
                    onDragEnd = {
                        if (dragDown > 120f) onClose()
                        dragDown = 0f
                    },
                    onDragCancel = { dragDown = 0f },
                    onVerticalDrag = { _, dragAmount ->
                        if (dragAmount > 0f || dragDown > 0f) dragDown = (dragDown + dragAmount).coerceAtLeast(0f)
                    },
                )
            }
            .padding(horizontal = 22.dp, vertical = 8.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        // Индикатор свайпа вниз
        Box(Modifier.width(36.dp).height(4.dp).clip(R.pill).background(p.txt.copy(alpha = 0.22f)))

        // Верхняя строка: свернуть, статус + бейдж качества, эквалайзер
        Row(
            Modifier.fillMaxWidth().padding(top = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            IconBtn(Ic.chevronDown, onClose, size = 22.dp)
            Column(Modifier.weight(1f), horizontalAlignment = Alignment.CenterHorizontally) {
                Txt(
                    Player.context.collectAsState().value?.takeIf { it.isNotBlank() } ?: "Сейчас играет",
                    color = p.muted,
                    style = T.cap.copy(textAlign = TextAlign.Center),
                    maxLines = 1,
                )
                audioInfo?.compactSummary()?.takeIf { it.isNotBlank() }?.let { info ->
                    Box(
                        Modifier.padding(top = 3.dp).clip(R.pill).background(p.card)
                            .clickable(onClick = onOpenEq)
                            .padding(horizontal = 10.dp, vertical = 2.dp),
                    ) {
                        Txt(info, color = p.acc, style = T.cap.copy(fontSize = 11.sp), maxLines = 1)
                    }
                }
            }
            IconBtn(Ic.gear, { Nav.sheet = Sheet.SETTINGS }, size = 20.dp)
        }

        // Адаптивная обложка (подстраивается под высоту экрана, не вытесняя нижние кнопки)
        BoxWithConstraints(
            Modifier.fillMaxWidth().weight(1f).padding(vertical = 14.dp),
            contentAlignment = Alignment.Center,
        ) {
            val side = minOf(maxWidth, maxHeight, 340.dp).coerceAtLeast(180.dp)
            Cover(t.bigCoverUrl ?: t.smallCoverUrl, side, shape = R.lg)
        }

        // Название, артист, лайк/дизлайк
        Row(
            Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
                Txt(t.fullTitle, Modifier.marqueeLine(), style = T.h1.copy(fontSize = 22.sp), maxLines = 1)
                Txt(t.artists, color = p.muted, style = T.body.copy(fontSize = 15.sp), maxLines = 1)
            }
            IconBtn(
                if (liked) Ic.heartOn else Ic.heart,
                { Player.toggleLike(t) },
                size = 24.dp,
                active = liked,
            )
            IconBtn(
                if (disliked) Ic.dislikeOn else Ic.dislike,
                { Player.toggleDislike(t) },
                size = 22.dp,
                active = disliked,
            )
        }

        // Перемотка
        PlayerSeek(Modifier.fillMaxWidth().padding(top = 18.dp), live)

        // Единый чистый ряд управления без чужеродных квадратных кнопок
        Row(
            Modifier.fillMaxWidth().padding(top = 14.dp),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            IconBtn(Ic.shuffle, { Player.shuffle.value = !shuffle }, active = shuffle, size = 21.dp)
            Box(
                Modifier.size(54.dp).clip(CircleShape).clickable { Player.prev() },
                contentAlignment = Alignment.Center,
            ) {
                Icon(Ic.prev, p.txt, size = 28.dp)
            }
            Box(
                Modifier.size(74.dp).clip(CircleShape).background(p.acc).clickable { Player.toggle() },
                contentAlignment = Alignment.Center,
            ) {
                Icon(if (playing) Ic.pause else Ic.play, p.accInk, size = 32.dp)
            }
            Box(
                Modifier.size(54.dp).clip(CircleShape).clickable { Player.next() },
                contentAlignment = Alignment.Center,
            ) {
                Icon(Ic.next, p.txt, size = 28.dp)
            }
            IconBtn(
                if (repeat == Repeat.ONE) Ic.repeatOne else Ic.repeat,
                { Player.repeat.value = Repeat.entries[(repeat.ordinal + 1) % Repeat.entries.size] },
                active = repeat != Repeat.OFF,
                size = 21.dp,
            )
        }

        // Нижняя панель действий: Текст, Очередь, Эквалайзер (реально открывают шторки поверх плеера)
        Row(
            Modifier.fillMaxWidth().padding(top = 18.dp, bottom = 6.dp),
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            PlayerActionPill(Modifier.weight(1f), Ic.lyrics, "Текст") { onOpenSide(Side.LYRICS) }
            PlayerActionPill(Modifier.weight(1f), Ic.queue, "Очередь") { onOpenSide(Side.QUEUE) }
            PlayerActionPill(Modifier.weight(1f), Ic.eq, if (eqOn) "EQ вкл" else "EQ", active = eqOn, onClick = onOpenEq)
        }
    }
}

@Composable
private fun PlayerActionPill(
    modifier: Modifier,
    icon: ImageVector,
    label: String,
    active: Boolean = false,
    onClick: () -> Unit,
) {
    val p = pal
    Row(
        modifier.clip(R.md).background(if (active) p.acc.copy(alpha = 0.16f) else p.card)
            .clickable(onClick = onClick)
            .padding(horizontal = 10.dp, vertical = 11.dp),
        horizontalArrangement = Arrangement.spacedBy(6.dp, Alignment.CenterHorizontally),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(icon, if (active) p.acc else p.muted, size = 16.dp)
        Txt(label, color = if (active) p.acc else p.txt, style = T.small.copy(fontWeight = FontWeight.Medium), maxLines = 1)
    }
}

// Ползунок перемотки плеера: плавная полоса, увеличенная ручка при перетаскивании, время по краям.
@Composable
private fun PlayerSeek(modifier: Modifier, live: Boolean) {
    val p = pal
    val time by Player.time.collectAsState()
    val length by Player.length.collectAsState()
    var drag by remember { mutableStateOf<Float?>(null) }
    val frac = drag ?: if (length > 0) (time.toFloat() / length).coerceIn(0f, 1f) else 0f
    Column(modifier, verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Box(Modifier.fillMaxWidth().height(32.dp)) {
            Canvas(
                Modifier.fillMaxWidth().height(32.dp)
                    .pointerInput(length, live) {
                        detectTapGestures { if (!live && length > 0) Player.seek((it.x / size.width * length).toLong()) }
                    }
                    .pointerInput(length, live) {
                        detectDragGestures(
                            onDragEnd = { drag?.let { Player.seek((it * length).toLong()) }; drag = null },
                            onDragCancel = { drag = null },
                        ) { c, _ ->
                            if (!live) drag = (c.position.x / size.width).coerceIn(0f, 1f)
                        }
                    },
            ) {
                val h = if (drag != null) 6.dp.toPx() else 4.dp.toPx()
                val cy = size.height / 2
                val r = CornerRadius(h / 2)
                drawRoundRect(p.txt.copy(alpha = 0.16f), Offset(0f, cy - h / 2), Size(size.width, h), r)
                drawRoundRect(
                    Brush.horizontalGradient(listOf(p.acc, lerpC(p.acc, p.c2, 0.5f))),
                    Offset(0f, cy - h / 2),
                    Size(size.width * frac, h),
                    r,
                )
                val knob = if (drag != null) 8.5.dp.toPx() else 6.5.dp.toPx()
                drawCircle(p.acc, knob, Offset(size.width * frac, cy))
                drawCircle(Color.White, knob * 0.52f, Offset(size.width * frac, cy))
            }
        }
        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
            Txt(fmt(drag?.let { (it * length).toLong() } ?: time), color = p.muted, style = T.num)
            Txt(if (live) "LIVE" else fmt(length), color = p.muted, style = T.num)
        }
    }
}
