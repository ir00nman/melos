package melos.ui

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.clipPath
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.boundsInWindow
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.badmanners.murglar.lib.core.model.node.Node
import com.badmanners.murglar.lib.core.model.node.NodeType
import melos.host.Service
import melos.host.Services
import melos.library.Library
import melos.player.Player
import melos.player.Status

@Composable
fun App(topInset: Int = 0, onCompactChanged: (Boolean) -> Unit = {}) {
    MelosTheme {
        val p = pal
        val track by Player.current.collectAsState()
        var isCompact by androidx.compose.runtime.remember { androidx.compose.runtime.mutableStateOf(false) }
        // смена трека: подбор акцента по обложке, волна в мозге и название точками (в мини-режиме фразу подаёт MiniPlayer)
        LaunchedEffect(track?.mediaId) {
            val t = track ?: run {
                Look.coverPalette = emptyList()
                Look.coverColor = null
                return@LaunchedEffect
            }
            if (Player.status.value != Status.IDLE) {
                BrainBus.wave(0.9f)
                if (!isCompact) BrainBus.say(t.title)
            }
            val cover = t.bigCoverUrl ?: t.smallCoverUrl
            val palette = cover?.let { Images.paletteOf(it) }.orEmpty()
            Look.coverPalette = palette
            Look.coverColor = palette.firstOrNull()
        }
        PulseDriver(isCompact)
        LyricsLoader(track)
        // напоминание об обновлении при входе: проверяем раз в сессию, чуть дав приложению развернуться
        LaunchedEffect(Unit) { kotlinx.coroutines.delay(5000); melos.host.Updater.startCheck() }
        Box(Modifier.fillMaxSize().background(p.bg).immersionWakeCatcher().rippleCatcher()) {
            Backdrop()
            CoverGlow(Look.coverColor)
            androidx.compose.foundation.layout.BoxWithConstraints(Modifier.fillMaxSize()) {
            val winW = maxWidth
            val compact = winW < 600.dp || maxHeight < 320.dp
            // Адаптивная сетка: без 60-dp полосы сервисов центр получил больше воздуха; ниже 920 dp правая панель уходит в шторку
            val showSideInline = winW >= 920.dp
            val menuWidth = when {
                winW < 740.dp -> 176.dp
                winW < 1180.dp -> 204.dp
                else -> 226.dp
            }
            val sideWidth = if (winW < 1200.dp) 296.dp else 350.dp
            LaunchedEffect(compact) { isCompact = compact; onCompactChanged(compact) }
            LaunchedEffect(showSideInline) { if (showSideInline) Nav.sideDrawer = false }
            if (compact) MiniPlayer() else {
            // В покое и в полном экране не держим offscreen graphicsLayer (экономит ~20 МБ GPU-текстур)
            val immD = if (Immersion.enabledNow) Immersion.depth else 0f
            val chromeMod = when {
                immD >= 0.88f -> Modifier.drawWithContent {}
                immD > 0.002f -> Modifier.graphicsLayer { alpha = (1f - immD * 1.15f).coerceIn(0f, 1f) }
                else -> Modifier
            }
            // В иммерсивном режиме подложку Stage рисуем ПОД Brain (иначе p.card приглушал и засвечивал цвета мозга)
            if (Look.brain && Immersion.isHostActive(compact, track)) {
                val stagePath = androidx.compose.runtime.remember { Path() }
                val portalPath = androidx.compose.runtime.remember { Path() }
                androidx.compose.foundation.Canvas(Modifier.fillMaxSize()) {
                    val a = (1f - Immersion.depth * 1.15f).coerceIn(0f, 1f)
                    val st = Immersion.stageRect
                    if (st != null && a > 0.005f && st.width > 10f && st.height > 10f) {
                        val r = 16.dp.toPx()
                        stagePath.reset()
                        stagePath.addRoundRect(
                            RoundRect(
                                left = st.left, top = st.top, right = st.right, bottom = st.bottom,
                                topLeftCornerRadius = CornerRadius.Zero, bottomLeftCornerRadius = CornerRadius.Zero,
                                topRightCornerRadius = CornerRadius(r, r), bottomRightCornerRadius = CornerRadius(r, r),
                            ),
                        )
                        drawPath(stagePath, color = p.card.copy(alpha = p.card.alpha * a))
                    }
                }
                Brain(
                    modifier = Modifier.fillMaxSize().drawWithContent {
                        val d = Immersion.depth
                        val st = Immersion.stageRect
                        if (st != null && d < 0.60f && st.width > 10f && st.height > 10f) {
                            val t = (d / 0.60f).coerceIn(0f, 1f)
                            val e = t * t * (3f - 2f * t)
                            val l = st.left * (1f - e)
                            val top = st.top * (1f - e)
                            val r = st.right + (size.width - st.right) * e
                            val b = st.bottom + (size.height - st.bottom) * e
                            val rad = 16.dp.toPx() * (1f - e)
                            portalPath.reset()
                            portalPath.addRoundRect(RoundRect(l, top, r, b, CornerRadius(rad, rad)))
                            clipPath(portalPath) { this@drawWithContent.drawContent() }
                        } else {
                            drawContent()
                        }
                    },
                    interactive = true,
                    calmCamera = true,
                    immersionHost = true,
                )
            }
            Column(Modifier.fillMaxSize().padding(start = 10.dp, end = 10.dp, bottom = 10.dp, top = (8 + topInset).dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Row(Modifier.weight(1f).fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                    // Левая панель и центральная сцена слиты без зазора: активная вкладка меню плавно перетекает в Stage
                    Row(Modifier.weight(1f).fillMaxHeight()) {
                        Sidebar(Modifier.fillMaxHeight().then(chromeMod), menuWidth = menuWidth)
                        Stage(Modifier.weight(1f).fillMaxHeight())
                    }
                    if (showSideInline) {
                        SidePanel(Modifier.width(sideWidth).fillMaxHeight().then(chromeMod).enter(0))
                    }
                }
                PlayerBar(chromeMod, showSideToggle = !showSideInline)
            }
            // Обложка поверх карточки Stage (не засвечивается её фоном) и плавно уходит влево от титров в иммерсивном режиме
            if (!Look.brain && Immersion.isHostActive(compact, track)) {
                track?.let { ImmersionCoverHost(it) }
            }
            if (!showSideInline && Nav.sideDrawer) {
                Box(
                    Modifier
                        .fillMaxSize()
                        .background(p.scrim)
                        .clickable(androidx.compose.runtime.remember { androidx.compose.foundation.interaction.MutableInteractionSource() }, null) { Nav.sideDrawer = false }
                        .padding(start = 10.dp, end = 10.dp, bottom = 106.dp, top = (8 + topInset).dp),
                    contentAlignment = Alignment.CenterEnd,
                ) {
                    SidePanel(
                        Modifier
                            .width(minOf(340.dp, winW - 28.dp))
                            .fillMaxHeight()
                            .border(1.dp, p.bd, R.lg)
                            .background(p.bg, R.lg)
                            .clickable(androidx.compose.runtime.remember { androidx.compose.foundation.interaction.MutableInteractionSource() }, null) {},
                        onClose = { Nav.sideDrawer = false },
                    )
                }
            }
            }
            if (!compact) {
            // «назад / вперёд» — слева сверху, как в браузере (на маке — сразу за кнопками окна)
            val navImmD = if (Immersion.enabledNow) Immersion.depth else 0f
            val navMod = when {
                navImmD >= 0.81f -> Modifier.drawWithContent {}
                navImmD > 0.002f -> Modifier.graphicsLayer { alpha = (1f - navImmD * 1.25f).coerceIn(0f, 1f) }
                else -> Modifier
            }
            NavArrows(Modifier.align(Alignment.TopStart).padding(start = if (melos.core.Paths.isMac) 80.dp else 10.dp, top = 2.dp).then(navMod))
            ImmersionLyricsLayer(Modifier.align(Alignment.CenterEnd))
            Column(Modifier.align(Alignment.TopCenter).padding(top = if (melos.core.Paths.isMac) 32.dp else 8.dp), verticalArrangement = Arrangement.spacedBy(6.dp), horizontalAlignment = Alignment.CenterHorizontally) {
                ChromiumDownload(Modifier)
                UpdateOffer(Modifier)
            }
            ToastLayer(Modifier.align(Alignment.BottomCenter).padding(bottom = 100.dp))
            PaletteWave(Look.coverColor)
            TentacleLayer()
            GrabLayer()
            BurstLayer()
            RippleLayer()
            when (Nav.sheet) {
                Sheet.SETTINGS, Sheet.PLUGINS -> SettingsSheet()
                Sheet.EQ -> EqSheet()
                null -> {}
            }
            if (Nav.palette) PaletteOverlay()
            }
            }
        }
    }
}

// Первый вход без своего браузерного движка: честная шкала поверх окна вместо тостов.
@Composable
private fun ChromiumDownload(modifier: Modifier) {
    val p = pal
    val frac by melos.host.Chromium.downloadProgress.collectAsState()
    val f = frac ?: return
    Card(modifier.width(340.dp).border(1.dp, p.bd, R.lg), color = p.card2, pad = 10.dp) {
        Row2(gap = 10.dp) {
            Txt("Подготовка окна входа", style = T.small, modifier = Modifier.weight(1f))
            Txt("${(f * 100).toInt()}%", color = p.muted, style = T.num)
        }
        Box(Modifier.padding(top = 6.dp).fillMaxWidth().height(6.dp).clip(R.capsule).background(p.txt.copy(alpha = .12f))) {
            Box(Modifier.fillMaxWidth(f.coerceIn(0.02f, 1f)).height(6.dp).clip(R.capsule).background(p.acc))
        }
    }
}

// Обновление: при выходе новой версии — карточка при входе («Обновить» = скачалось и само перезапустилось),
// в настройках — раздел «Обновления». Пока качается — та же карточка со шкалой.
@Composable
private fun UpdateOffer(modifier: Modifier) {
    val p = pal
    val st by melos.host.Updater.state.collectAsState()
    when (st) {
        is melos.host.Updater.State.Available -> Card(modifier.width(380.dp).border(1.dp, p.bd, R.lg), color = p.card2, pad = 12.dp) {
            Row2(gap = 8.dp) {
                Icon(Ic.refresh, p.acc, size = 16.dp)
                Txt("Доступна Melos ${(st as melos.host.Updater.State.Available).version}", style = T.title, modifier = Modifier.weight(1f))
            }
            Row2(gap = 8.dp, modifier = Modifier.padding(top = 10.dp)) {
                PrimaryButton("Обновить", { melos.host.Updater.update() }, icon = Ic.download)
                Btn("Позже", { melos.host.Updater.dismiss() })
            }
        }
        is melos.host.Updater.State.Downloading -> {
            val frac = (st as melos.host.Updater.State.Downloading).frac
            Card(modifier.width(380.dp).border(1.dp, p.bd, R.lg), color = p.card2, pad = 10.dp) {
                Row2(gap = 10.dp) {
                    Txt("Скачиваю обновление", style = T.small, modifier = Modifier.weight(1f))
                    Txt("${(frac * 100).toInt()}%", color = p.muted, style = T.num)
                }
                Box(Modifier.padding(top = 6.dp).fillMaxWidth().height(6.dp).clip(R.capsule).background(p.txt.copy(alpha = .12f))) {
                    Box(Modifier.fillMaxWidth(frac.coerceIn(0.02f, 1f)).height(6.dp).clip(R.capsule).background(p.acc))
                }
            }
        }
        melos.host.Updater.State.Restarting -> Card(modifier.width(380.dp).border(1.dp, p.bd, R.lg), color = p.card2, pad = 12.dp) {
            Txt("Обновляю — Melos сейчас перезапустится", style = T.small, maxLines = 2)
        }
        else -> {}
    }
}

@Composable
private fun NavArrows(modifier: Modifier) {
    val p = pal
    @Composable
    fun Arrow(icon: androidx.compose.ui.graphics.vector.ImageVector, on: Boolean, go: () -> Unit) {
        Box(Modifier.size(26.dp).then(if (on) Modifier.lux(go, R.sm, bloom = true) else Modifier.clip(R.sm)),
            contentAlignment = Alignment.Center) {
            Icon(icon, p.txt.copy(alpha = if (on) .86f else .28f), size = 16.dp)
        }
    }
    Row(modifier, horizontalArrangement = Arrangement.spacedBy(2.dp)) {
        Arrow(Ic.sidebar, true) {
            Look.sidebarCollapsed = !Look.sidebarCollapsed; Look.save()
        }
        Arrow(Ic.left, Nav.canBack) { Nav.back() }
        Arrow(Ic.right, Nav.canForward) { Nav.forward() }
    }
}

