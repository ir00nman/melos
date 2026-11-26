package melos.ui

import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.hoverable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsHoveredAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.scale
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.boundsInWindow
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.type
import androidx.compose.ui.input.pointer.PointerEventType
import androidx.compose.ui.input.pointer.PointerIcon
import androidx.compose.ui.input.pointer.onPointerEvent
import androidx.compose.ui.input.pointer.pointerHoverIcon
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Popup
import melos.host.Services
import melos.library.Library
import melos.player.Analyzer
import melos.player.Player
import melos.player.Repeat
import melos.player.Status
import kotlin.math.roundToInt

@Composable
fun PlayerBar(modifier: Modifier = Modifier, showSideToggle: Boolean = false) {
    val p = pal
    val track by Player.current.collectAsState()
    val favs by Library.favorites.items.collectAsState()
    val nowPlaying by Player.nowPlaying.collectAsState()
    val serviceLikes by melos.library.ServiceLikes.ids.collectAsState()
    val liked = track?.let { t -> t.mediaId in serviceLikes || favs.any { it.mediaId == t.mediaId } } == true

    BoxWithConstraints(modifier.fillMaxWidth().clip(R.lg).background(p.card)) {
        val tight = maxWidth < 880.dp
        val compact = maxWidth < 1200.dp
        Column(Modifier.fillMaxWidth().padding(start = 14.dp, end = 14.dp, top = 6.dp, bottom = 6.dp)) {
        // полоса перемотки во всю ширину; вкладки правой панели переключаются в самой панели
        Seek(Modifier.fillMaxWidth())
        Row(Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(if (tight) 10.dp else 18.dp)) {
            // что играет: обложка → Иммерсивный режим (без пульсации), название → песня в альбоме, автор → страница автора
            Row(Modifier.weight(1f), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(if (tight) 8.dp else 12.dp)) {
                Box(
                    Modifier
                        .onGloballyPositioned { Anchor.status = it.boundsInWindow().center }
                        .lux({ SmartNav.openCoverFullscreen() }, R.md, bloom = false),
                ) {
                    Cover(track?.smallCoverUrl ?: track?.bigCoverUrl, if (tight) 50.dp else 64.dp, shape = R.md)
                }
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    if (track != null) {
                        val t = track!!
                        val titleSrc = remember(t.mediaId) { MutableInteractionSource() }
                        val titleHover by titleSrc.collectIsHoveredAsState()
                        Txt(
                            t.fullTitle,
                            color = if (titleHover) p.acc else p.txt,
                            style = T.title,
                            modifier = Modifier
                                .enter(0, t.mediaId)
                                .clip(R.sm)
                                .hoverable(titleSrc)
                                .clickable(titleSrc, null) { SmartNav.openTrackInAlbum(t) }
                                .pointerHoverIcon(PointerIcon.Hand)
                                .marqueeLine(),
                        )
                        if (nowPlaying != null) {
                            Txt("♪ $nowPlaying", color = p.acc, style = T.small, modifier = Modifier.enter(1, t.mediaId).marqueeLine())
                        } else {
                            val artists = remember(t.mediaId, t.artists) { SmartNav.splitArtists(t.artists) }
                            if (artists.isNotEmpty()) {
                                Row(
                                    Modifier.enter(1, t.mediaId).marqueeLine(),
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(0.dp),
                                ) {
                                    artists.forEachIndexed { idx, name ->
                                        if (idx > 0) Txt(", ", color = p.muted, style = T.small)
                                        val aSrc = remember(t.mediaId, name) { MutableInteractionSource() }
                                        val aHover by aSrc.collectIsHoveredAsState()
                                        Txt(
                                            name,
                                            color = if (aHover) p.txt else p.muted,
                                            style = T.small,
                                            modifier = Modifier
                                                .clip(R.sm)
                                                .hoverable(aSrc)
                                                .clickable(aSrc, null) { SmartNav.openArtist(name, t) }
                                                .pointerHoverIcon(PointerIcon.Hand),
                                        )
                                    }
                                }
                            }
                        }
                    } else {
                        Txt("Не играет", color = p.muted, style = T.body)
                    }
                }
                track?.let { t -> IconBtn(if (liked) Ic.heartOn else Ic.heart, { Player.toggleLike(t); if (!liked) { BrainBus.heart(); Bursts.fire() } }, active = liked, shape = androidx.compose.foundation.shape.CircleShape, modifier = Modifier.shake(Player.likeFailedAt)) }
                if (!tight) track?.let { t ->
                    val disliked = Library.dislikes.items.collectAsState().value.let { Library.isDisliked(t) }
                    IconBtn(if (disliked) Ic.dislikeOn else Ic.dislike, { Player.toggleDislike(t) }, active = disliked, shape = androidx.compose.foundation.shape.CircleShape)
                }
            }
            // центр — auto между двумя равными 1fr: транспорт строго по центру окна
            Box(contentAlignment = Alignment.Center) { Transport(big = false, compact = tight) }
            // справа: громкость, эквалайзер, правая панель (на узком окне), сон и скорость
            Row(Modifier.weight(1f), horizontalArrangement = Arrangement.spacedBy(if (tight) 2.dp else 4.dp, Alignment.End), verticalAlignment = Alignment.CenterVertically) {
                Volume()
                IconBtn(Ic.eq, { Nav.sheet = if (Nav.sheet == Sheet.EQ) null else Sheet.EQ }, active = Player.eqOn.collectAsState().value || Nav.sheet == Sheet.EQ)
                if (showSideToggle) {
                    IconBtn(if (Nav.side == Side.LYRICS) Ic.lyrics else Ic.queue, { Nav.sideDrawer = !Nav.sideDrawer }, active = Nav.sideDrawer)
                }
                if (!compact) SleepButton()
                MoreMenu(withSleep = compact)
            }
        }
        }
    }
}


// Клавиши внутри popup: Esc закрывает сам popup (а не историю навигации), остальное — глобальные хоткеи.
private fun popupKey(onDismiss: () -> Unit) = { e: androidx.compose.ui.input.key.KeyEvent ->
    //
    if (e.type == androidx.compose.ui.input.key.KeyEventType.KeyDown && e.key == androidx.compose.ui.input.key.Key.Escape) { onDismiss(); true }
    else globalKey(e)
}

// Кнопки транспорта. Большой вариант — на главной: кнопка «играть» 76 dp, вокруг неё кольцо из точек вспыхивает на бит,
// а пока поток загружается, по орбите бегут точки — как искры в мозге.
@Composable
fun Transport(big: Boolean, compact: Boolean = false) {
    val p = pal
    val status by Player.status.collectAsState()
    val shuffle by Player.shuffle.collectAsState()
    val repeat by Player.repeat.collectAsState()
    val playing = status == Status.PLAYING
    val loading = status == Status.OPENING || status == Status.BUFFERING
    val play = when { big -> 76.dp; compact -> 50.dp; else -> 58.dp }
    val ring = when { big -> 20.dp; compact -> 10.dp; else -> 12.dp }
    Row2(gap = when { big -> 18.dp; compact -> 0.dp; else -> 2.dp }) {
        IconBtn(Ic.shuffle, { Player.shuffle.value = !shuffle }, active = shuffle)
        IconBtn(Ic.prev, Player::prev, tint = p.txt)
        Box(Modifier.size(play + ring), contentAlignment = Alignment.Center) {
            Canvas(Modifier.size(play + ring)) {
                if ((playing || loading) && Look.motion) Pulse.frame.let { }
                val c = center; val r0 = play.toPx() / 2 + ring.toPx() / 4
                val t = (System.currentTimeMillis() % 10_000_000L) / 1000f
                val punch = if (playing && Look.motion) Pulse.punch() else 0f
                val n = if (big) 36 else 26
                for (i in 0 until n) {
                    val a = i / n.toFloat() * 2 * Math.PI.toFloat()
                    val orbit = if (loading) ((a - t * 5f) % (2 * Math.PI.toFloat()) + 2 * Math.PI.toFloat()) % (2 * Math.PI.toFloat()) else 0f
                    val alpha = when {
                        loading -> (1f - orbit / 2.4f).coerceIn(0f, 1f)
                        playing -> 0.2f + punch * 0.6f
                        else -> 0.12f
                    }
                    val rr = r0 + (if (playing) punch * 2.dp.toPx() else 0f)
                    val s = 2.4.dp.toPx()
                    drawRect(lerpC(p.acc, p.c2, i / n.toFloat()).copy(alpha = alpha.coerceIn(0f, 1f)),
                        Offset(c.x + kotlin.math.cos(a) * rr - s / 2, c.y + kotlin.math.sin(a) * rr - s / 2), androidx.compose.ui.geometry.Size(s, s))
                }
            }
            RoundButton(if (playing) Ic.pause else Ic.play, { Player.toggle() }, size = play, filled = p.acc, tint = p.accInk, iconSize = if (big) 30.dp else 26.dp,
                modifier = Modifier)
        }
        // кнопку «следующий» нижнего плеера мозг «нажимает» щупальцем в конце трека
        val pressAnim = remember { androidx.compose.animation.core.Animatable(0f) }
        val pressAt = if (big) 0L else Tentacle.pressAt
        LaunchedEffect(pressAt) {
            if (pressAt > 0L && Look.motion) {
                pressAnim.animateTo(1f, tween(95))
                pressAnim.animateTo(0f, tween(285, easing = EaseLux))
            }
        }
        IconBtn(Ic.next, Player::next, tint = if (pressAnim.value > 0.05f) p.acc else p.txt,
            modifier = Modifier.graphicsLayer { val s = 1f - pressAnim.value * 0.18f; scaleX = s; scaleY = s }
                .then(if (big) Modifier else Modifier.onGloballyPositioned { Tentacle.nextTarget = it.boundsInWindow().center }))
        IconBtn(if (repeat == Repeat.ONE) Ic.repeatOne else Ic.repeat, {
            Player.repeat.value = Repeat.entries[(repeat.ordinal + 1) % Repeat.entries.size]
        }, active = repeat != Repeat.OFF)
    }
}

@Composable
private fun MoreMenu(withSleep: Boolean) {
    var open by remember { mutableStateOf(false) }
    val rate by Player.rate.collectAsState()
    val steps = listOf(0.75f, 1f, 1.25f, 1.5f, 2f)
    val density = androidx.compose.ui.platform.LocalDensity.current
    Box {
        IconBtn(Ic.speed, { open = !open }, active = open || rate != 1f)
        if (open) Popup(alignment = Alignment.BottomCenter, offset = IntOffset(0, with(density) { -(52.dp).roundToPx() }), onDismissRequest = { open = false }, properties = androidx.compose.ui.window.PopupProperties(focusable = true), onPreviewKeyEvent = popupKey({ open = false })) {
            val pop = remember { androidx.compose.animation.core.Animatable(if (Look.motion) 0f else 1f) }
            LaunchedEffect(Unit) { if (pop.value < 1f) pop.animateTo(1f, tween(220, easing = EaseLux)) }
            Card(pad = 8.dp, shape = R.md, color = pal.card2, modifier = Modifier.graphicsLayer { val v = pop.value; alpha = v; scaleX = .96f + .04f * v; scaleY = scaleX; transformOrigin = androidx.compose.ui.graphics.TransformOrigin(0.5f, 1f) }) {
                Cap("Скорость", Modifier.padding(8.dp))
                steps.forEach { r -> MenuItem("${r}×", on = r == rate) { Player.rate.value = r } }
                if (withSleep) {
                    Cap("Таймер сна", Modifier.padding(8.dp))
                    listOf(15, 30, 45, 60, 90).forEach { m -> MenuItem("$m минут") { Player.sleepIn(m); open = false } }
                    if (Player.sleepAt.collectAsState().value != null) MenuItem("Выключить таймер") { Player.sleepIn(null); open = false }
                }
            }
        }
    }
}

// Перемотка точками: сыгранное — акцентом, у головки точки подпрыгивают в такт спектру.
// Перемотка: длинная ровная полоса во всю ширину. Сыгранное — акцентом, при наведении полоса толще,
// появляется ручка и подсказка со временем; клик и перетаскивание — перемотка.
@OptIn(ExperimentalComposeUiApi::class)
@Composable
internal fun Seek(modifier: Modifier = Modifier) {
    val p = pal
    val time by Player.time.collectAsState()
    val length by Player.length.collectAsState()
    val track by Player.current.collectAsState()
    val live = Player.isLive(track)
    var hover by remember { mutableStateOf<Float?>(null) }
    var drag by remember { mutableStateOf<Float?>(null) }
    var barWidthPx by remember { mutableFloatStateOf(0f) }
    val density = androidx.compose.ui.platform.LocalDensity.current
    val frac = drag ?: if (length > 0) (time.toFloat() / length).coerceIn(0f, 1f) else 0f
    val thick by androidx.compose.animation.core.animateDpAsState(if (hover != null || drag != null) 6.dp else 4.dp, androidx.compose.animation.core.tween(160))
    // скраббинг: над полосой — крупный таймкод места, куда тянем
    val scrubAt = drag?.let { (it * length).toLong() }
    Row(modifier.height(26.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        Txt(fmt(drag?.let { (it * length).toLong() } ?: time), Modifier.width(50.dp), p.txt.copy(alpha = .8f), T.num.copy(textAlign = androidx.compose.ui.text.style.TextAlign.End))
        Box(Modifier.weight(1f).height(26.dp).onGloballyPositioned { barWidthPx = it.size.width.toFloat() }) {
            Canvas(Modifier.fillMaxWidth().height(26.dp).pointerHoverIcon(if (live) PointerIcon.Default else PointerIcon.Hand)
                .onPointerEvent(PointerEventType.Move) { if (size.width > 0) hover = (it.changes.first().position.x / size.width).coerceIn(0f, 1f) }
                .onPointerEvent(PointerEventType.Exit) { hover = null }
                .pointerInput(length, live) { detectTapGestures { if (!live && length > 0 && size.width > 0) Player.seek(((it.x / size.width).coerceIn(0f, 1f) * length).toLong()) } }
                .pointerInput(length, live) {
                    detectDragGestures(onDragEnd = { drag?.let { Player.seek((it * length).toLong()) }; drag = null }, onDragCancel = { drag = null }) { c, _ ->
                        if (!live && size.width > 0) drag = (c.position.x / size.width).coerceIn(0f, 1f)
                    }
                }) {
                val h = thick.toPx(); val cy = size.height / 2; val r = androidx.compose.ui.geometry.CornerRadius(h / 2)
                drawRoundRect(p.txt.copy(alpha = .16f), Offset(0f, cy - h / 2), androidx.compose.ui.geometry.Size(size.width, h), r)
                if (live) {
                    drawRoundRect(p.acc.copy(alpha = .55f), Offset(0f, cy - h / 2), androidx.compose.ui.geometry.Size(size.width, h), r)
                } else {
                    hover?.let { hx -> if (hx > frac) drawRoundRect(p.txt.copy(alpha = .14f), Offset(0f, cy - h / 2), androidx.compose.ui.geometry.Size(size.width * hx, h), r) }
                    drawRoundRect(androidx.compose.ui.graphics.Brush.horizontalGradient(listOf(p.acc, lerpC(p.acc, p.c2, .6f))), Offset(0f, cy - h / 2),
                        androidx.compose.ui.geometry.Size(size.width * frac, h), r)
                    if (hover != null || drag != null) {
                        val kr = 6.dp.toPx()
                        val kx = (size.width * frac).coerceIn(kr, (size.width - kr).coerceAtLeast(kr))
                        drawCircle(p.acc.copy(alpha = .25f), 10.dp.toPx(), Offset(kx, cy))
                        drawCircle(if (p.dark) Color.White else p.txt, kr, Offset(kx, cy))
                    }
                }
            }
            hover?.takeIf { !live && length > 0 && drag == null }?.let { hv ->
                val tipW = with(density) { 48.dp.roundToPx() }
                val tipX = (hv * barWidthPx - tipW / 2f).roundToInt().coerceIn(0, (barWidthPx.toInt() - tipW).coerceAtLeast(0))
                Popup(offset = IntOffset(tipX, with(density) { -(32.dp).roundToPx() })) {
                    Box(Modifier.clip(R.sm).background(p.card2).border(1.dp, p.bd, R.sm).padding(horizontal = 8.dp, vertical = 3.dp)) {
                        Txt(fmt((hv * length).toLong()), style = T.num)
                    }
                }
            }
            scrubAt?.takeIf { length > 0 }?.let { at ->
                Popup(alignment = Alignment.TopCenter, offset = IntOffset(0, with(density) { -(76.dp).roundToPx() })) {
                    Box(Modifier.clip(R.btn).background(p.card2).padding(horizontal = 16.dp, vertical = 7.dp)) {
                        Txt(fmt(at), color = p.acc, style = T.h2.copy(fontFeatureSettings = "tnum"))
                    }
                }
            }
        }
        Txt(if (live) "LIVE" else fmt(length), Modifier.width(50.dp), if (live) p.critical else p.txt.copy(alpha = .8f), T.num)
    }
}

// Громкость 0–100%: иконка открывает вертикальный ползунок над собой; колесо — и над иконкой, и над ползунком.
@OptIn(ExperimentalComposeUiApi::class)
@Composable
private fun Volume() {
    val p = pal
    val vol by Player.volume.collectAsState()
    var open by remember { mutableStateOf(false) }
    var before by remember { mutableFloatStateOf(80f) }
    var hover by remember { mutableStateOf(false) }
    var drag by remember { mutableStateOf(false) }
    fun set(v: Int) { Player.volume.value = v.coerceIn(0, 100) }
    val wheel = Modifier.onPointerEvent(PointerEventType.Scroll) { e -> set(Player.volume.value - (e.changes.first().scrollDelta.y * 3).roundToInt()) }
    Box {
        IconBtn(if (vol == 0) Ic.mute else Ic.volume, { open = !open }, modifier = wheel, active = open)
        if (open) {
            // попап ровно над кнопкой, зазор 8 dp по сетке (кнопка 40 + 8)
            val dy = with(androidx.compose.ui.platform.LocalDensity.current) { -(48.dp).roundToPx() }
            Popup(alignment = Alignment.BottomCenter, offset = IntOffset(0, dy), onDismissRequest = { open = false },
                properties = androidx.compose.ui.window.PopupProperties(focusable = true), onPreviewKeyEvent = popupKey({ open = false })) {
                Column(Modifier.width(56.dp).clip(R.md).background(p.card2).then(wheel)
                    .padding(top = 12.dp, bottom = 8.dp),
                    horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    // проценты: фиксированная высота — цифры не прыгают
                    Txt("$vol", Modifier.height(16.dp), color = p.txt, style = T.num)
                    Canvas(Modifier.width(24.dp).height(160.dp).pointerHoverIcon(PointerIcon.Hand)
                        .onPointerEvent(PointerEventType.Enter) { hover = true }
                        .onPointerEvent(PointerEventType.Exit) { hover = false }
                        .pointerInput(Unit) { detectTapGestures { set(((1 - it.y / size.height) * 100).roundToInt()) } }
                        .pointerInput(Unit) {
                            detectDragGestures(onDragStart = { drag = true }, onDragEnd = { drag = false }, onDragCancel = { drag = false }) { c, _ ->
                                set(((1 - c.position.y / size.height) * 100).roundToInt())
                            }
                        }) {
                        val w = 4.dp.toPx(); val x = size.width / 2 - w / 2; val r = androidx.compose.ui.geometry.CornerRadius(w / 2)
                        val f = vol / 100f
                        drawRoundRect(p.txt.copy(alpha = .16f), Offset(x, 0f), androidx.compose.ui.geometry.Size(w, size.height), r)
                        drawRoundRect(p.acc, Offset(x, size.height * (1 - f)), androidx.compose.ui.geometry.Size(w, size.height * f), r)
                        // ручка — как у перемотки: над полосой при наведении/перетаскивании
                        if (hover || drag) {
                            val kr = 7.dp.toPx()
                            val ky = (size.height * (1 - f)).coerceIn(kr, (size.height - kr).coerceAtLeast(kr))
                            drawCircle(p.acc.copy(alpha = .25f), 12.dp.toPx(), Offset(size.width / 2, ky))
                            drawCircle(if (p.dark) Color.White else p.txt, kr, Offset(size.width / 2, ky))
                        }
                    }
                    IconBtn(if (vol == 0) Ic.mute else Ic.volume, {
                        if (vol > 0) { before = vol.toFloat(); set(0) } else set(before.toInt().coerceAtLeast(10))
                    })
                }
            }
        }
    }
}

@Composable
private fun SleepButton() {
    val p = pal
    val at by Player.sleepAt.collectAsState()
    var open by remember { mutableStateOf(false) }
    var now by remember { mutableLongStateOf(System.currentTimeMillis()) }
    LaunchedEffect(at) { while (at != null) { now = System.currentTimeMillis(); kotlinx.coroutines.delay(1000) } }
    val density = androidx.compose.ui.platform.LocalDensity.current
    Box {
        Row2(gap = 0.dp) {
            IconBtn(Ic.moon, { open = !open }, active = at != null)
            at?.let {
                Txt(fmt((it - now).coerceAtLeast(0L)),
                    Modifier.clip(R.sm).clickable { open = !open }.pointerHoverIcon(PointerIcon.Hand).padding(horizontal = 4.dp, vertical = 2.dp),
                    color = p.acc, style = T.num)
            }
        }
        if (open) Popup(alignment = Alignment.BottomCenter, offset = IntOffset(0, with(density) { -(48.dp).roundToPx() }), onDismissRequest = { open = false }, properties = androidx.compose.ui.window.PopupProperties(focusable = true), onPreviewKeyEvent = popupKey({ open = false })) {
            val pop = remember { androidx.compose.animation.core.Animatable(if (Look.motion) 0f else 1f) }
            LaunchedEffect(Unit) { if (pop.value < 1f) pop.animateTo(1f, tween(220, easing = EaseLux)) }
            Card(pad = 6.dp, shape = R.md, color = p.card2, modifier = Modifier.graphicsLayer { val v = pop.value; alpha = v; scaleX = .96f + .04f * v; scaleY = scaleX; transformOrigin = androidx.compose.ui.graphics.TransformOrigin(0.5f, 1f) }) {
                Cap("Таймер сна", Modifier.padding(6.dp))
                listOf(15, 30, 45, 60, 90).forEach { m -> MenuItem("$m минут") { Player.sleepIn(m); open = false } }
                if (at != null) MenuItem("Выключить") { Player.sleepIn(null); open = false }
            }
        }
    }
}

@Composable
fun MenuItem(text: String, on: Boolean = false, onClick: () -> Unit) {
    val p = pal
    val src = remember { MutableInteractionSource() }
    val hovered by src.collectIsHoveredAsState()
    Row(Modifier.widthIn(min = 180.dp).heightIn(min = 44.dp).lux(onClick, R.sm, bloom = false)
        .background(if (on) p.acc.copy(alpha = .10f) else if (hovered) p.txt.copy(alpha = .06f) else Color.Transparent, R.sm)
        .hoverable(src).padding(horizontal = 12.dp, vertical = 10.dp),
        horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.CenterVertically) {
        Box(Modifier.size(16.dp)) { if (on) Icon(Ic.check, p.acc, size = 16.dp) }
        Txt(text, style = T.body.copy(fontWeight = if (on) FontWeight.SemiBold else FontWeight.Normal))
    }
}


