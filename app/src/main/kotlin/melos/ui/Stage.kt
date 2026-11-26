@file:OptIn(androidx.compose.foundation.ExperimentalFoundationApi::class)

package melos.ui

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.hoverable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsHoveredAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.wrapContentWidth
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.PointerIcon
import androidx.compose.ui.input.pointer.pointerHoverIcon
import androidx.compose.ui.layout.boundsInWindow
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.launch
import melos.host.Service
import melos.host.Services
import melos.library.Library
import melos.player.Player

// Сцена: экран по Nav.current (общий: десктоп — центр окна, Android — центр экрана).

@Composable
fun Stage(modifier: Modifier) {
    val p = pal
    val screen = Nav.current
    val home = screen == Screen.Home
    val track by Player.current.collectAsState()
    val artAlpha by androidx.compose.animation.core.animateFloatAsState(if (home) 1f else .5f, tween(400))
    // Без левого скругления — левый край Stage вплотную стыкуется с Sidebar без щели
    val stageShape = remember { RoundedCornerShape(topEnd = 16.dp, bottomEnd = 16.dp) }
    // Когда Brain вынесен в полноэкранный хост App.kt, фон карточки Stage рисуется ПОД Brain в App.kt, чтобы p.card не засвечивал и не бледнил мозг
    val brainHosted = home && Look.brain && Immersion.isHostActive(compact = false, track = track)
    val cardMod = when {
        brainHosted -> Modifier
        home && Immersion.enabledNow -> Modifier.drawBehind {
            val a = (1f - Immersion.depth * 1.15f).coerceIn(0f, 1f)
            if (a > 0.005f) drawRect(color = p.card.copy(alpha = p.card.alpha * a))
        }
        else -> Modifier.background(p.card)
    }
    Box(
        modifier
            .onGloballyPositioned { if (Nav.current == Screen.Home) Immersion.stageRect = it.boundsInWindow() }
            .clip(stageShape)
            .then(cardMod)
    ) {
        if (Look.brain && !home) {
            // Без тёмного scrim цвета p.bg: фон Stage остаётся ровно p.card, чтобы активная вкладка меню бесшовно втекала в экран
            Brain(Modifier.fillMaxSize().alpha(artAlpha * 0.16f), interactive = false, light = 0f)
        }
        Box(Modifier.fillMaxSize()) {
            when (screen) {
                Screen.Home -> HomeScreen()
                is Screen.Search -> key(screen.service) { SearchScreen(screen.query, screen.service) }
                is Screen.Track -> TrackScreen(screen.track)
                is Screen.Open -> NodeScreen(screen.node)
                is Screen.OpenPath -> PathScreen(screen)
                Screen.Favorites -> LibraryScreen()
                Screen.History -> {
                    val h by Library.history.items.collectAsState()
                    SnapScreen("История", "Здесь появится история прослушиваний", h, { Library.history.remove(it.mediaId) }, onClear = { Library.history.clear() })
                }
                Screen.Downloads -> DownloadsScreen()
            }
        }
    }
}

@Composable
fun Sidebar(modifier: Modifier, menuWidth: Dp = 220.dp) {
    val p = pal
    val services by Services.all.collectAsState()
    Services.revision.collectAsState().value
    val visibleServices = remember(services) { services.filter { it.id !in HIDDEN_BUILTINS } }
    val pinnedServices = visibleServices.filter { it.id in Look.pinnedServices }
    val activeSvc = pinnedServices.firstOrNull { it.id == Nav.section }
    val scroll = rememberScrollState()
    val collapsed = Look.sidebarCollapsed
    // Единый прогресс раскрытия 0..1 синхронизирует ширину, текст и форму вкладок без единого скачка иконок
    val expandP by animateFloatAsState(if (collapsed) 0f else 1f, tween(if (Look.motion) 240 else 0, easing = EaseLux))
    val width = SIDEBAR_RAIL_W + (menuWidth - SIDEBAR_RAIL_W) * expandP
    val labelAlpha = ((expandP - 0.18f) / 0.82f).coerceIn(0f, 1f)
    val labelW = (menuWidth - SIDEBAR_RAIL_W).coerceAtLeast(1.dp)
    val sideBg = (if (p.dark) p.bg else lerpC(p.bg, p.bd, 0.28f)).let { if (p.covered) it.copy(alpha = 0.72f) else it }
    val sideShape = remember { RoundedCornerShape(topStart = 16.dp, bottomStart = 16.dp) }

    Box(
        modifier
            .width(width)
            .fillMaxHeight()
            .clip(sideShape)
            .then(if (p.covered) Modifier.graphicsLayer(compositingStrategy = CompositingStrategy.Offscreen) else Modifier)
            .background(sideBg),
    ) {
        Column(Modifier.fillMaxSize().padding(vertical = 8.dp)) {
            // Шапка фиксированной высоты 40 dp: логотип всегда в точке x = 32 dp, не дёргается при сворачивании
            Row(Modifier.fillMaxWidth().height(40.dp), verticalAlignment = Alignment.CenterVertically) {
                val brandSrc = remember { MutableInteractionSource() }
                Row(
                    Modifier
                        .weight(1f)
                        .fillMaxHeight()
                        .hoverable(brandSrc)
                        .clickable(brandSrc, null) { SmartNav.onMelosBrandClick() }
                        .pointerHoverIcon(PointerIcon.Hand),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Box(Modifier.width(SIDEBAR_RAIL_W).fillMaxHeight(), contentAlignment = Alignment.Center) {
                        MelosLogo(24.dp, p.txt)
                    }
                    if (expandP > 0.01f) {
                        Box(Modifier.weight(1f).fillMaxHeight().clipToBounds(), contentAlignment = Alignment.CenterStart) {
                            Box(
                                Modifier
                                    .wrapContentWidth(Alignment.Start, unbounded = true)
                                    .width(labelW)
                                    .graphicsLayer { alpha = labelAlpha }
                                    .padding(end = 14.dp),
                            ) {
                                Txt("Melos", color = p.txt, style = T.h2.copy(fontSize = 17.5.sp, fontWeight = FontWeight.Bold))
                            }
                        }
                    }
                }
            }

            // Закреплённые сервисы под Melos: активный сервис так же вогнуто втекает в Stage
            if (pinnedServices.isNotEmpty()) {
                PinnedServicesList(pinnedServices, activeSvc?.id, expandP = expandP, menuWidth = menuWidth)
                Box(Modifier.padding(start = 14.dp, end = 14.dp, top = 9.dp, bottom = 1.dp).fillMaxWidth().height(1.dp).background(p.bd.copy(alpha = .35f)))
            }

            // Отступы 12 dp сверху и снизу оставляют полный запас под 12-dp вогнутые ушки; компактные строки умещают Яндекс Музыку целиком без скролла и без ползунка
            Box(Modifier.weight(1f).fillMaxWidth()) {
                Column(
                    Modifier.fillMaxSize().verticalScroll(scroll).padding(vertical = 12.dp),
                    verticalArrangement = Arrangement.spacedBy(2.dp),
                ) {
                    if (activeSvc != null) ServiceMenu(activeSvc, showTitle = false, expandP = expandP, menuWidth = menuWidth, concave = true)
                    else MelosMenu(showBrand = false, expandP = expandP, menuWidth = menuWidth, concave = true)
                }
            }

            Box(Modifier.padding(horizontal = 14.dp, vertical = 5.dp).fillMaxWidth().height(1.dp).background(p.bd.copy(alpha = .45f)))

            // Нижний пункт «Настройки» — фиксированная колонка иконок без скачков
            SidebarFooter(expandP = expandP, menuWidth = menuWidth)
        }
    }
}

@Composable
private fun PinnedServicesList(pinnedServices: List<Service>, activeId: String?, expandP: Float, menuWidth: Dp) {
    val p = pal
    val density = LocalDensity.current
    val itemH = 36.dp
    val gap = 2.dp
    val itemHPx = with(density) { itemH.toPx() }
    val stepPx = with(density) { (itemH + gap).toPx() }
    val labelAlpha = ((expandP - 0.18f) / 0.82f).coerceIn(0f, 1f)
    val labelW = (menuWidth - SIDEBAR_RAIL_W).coerceAtLeast(1.dp)

    val activeIdx = pinnedServices.indexOfFirst { it.id == activeId }
    val activeY = remember { Animatable(if (activeIdx >= 0) activeIdx * stepPx else 0f) }
    val activeAlpha = remember { Animatable(if (activeIdx >= 0) 1f else 0f) }
    LaunchedEffect(activeIdx, stepPx) {
        if (activeIdx >= 0) {
            val ty = activeIdx * stepPx
            if (!Look.motion || activeAlpha.value < 0.05f) {
                activeY.snapTo(ty)
                activeAlpha.animateTo(1f, tween(if (Look.motion) 90 else 0, easing = EaseLux))
            } else {
                launch { activeY.animateTo(ty, spring(dampingRatio = 0.88f, stiffness = 2400f)) }
                launch { activeAlpha.animateTo(1f, tween(80, easing = EaseLux)) }
            }
        } else {
            activeAlpha.animateTo(0f, tween(if (Look.motion) 90 else 0, easing = EaseLux))
        }
    }

    var hovIdx by remember { mutableStateOf<Int?>(null) }
    val hoverY = remember { Animatable(if (activeIdx >= 0) activeIdx * stepPx else 0f) }
    val hoverAlpha = remember { Animatable(0f) }
    LaunchedEffect(hovIdx, stepPx) {
        val t = hovIdx
        if (t != null) {
            val ty = t * stepPx
            if (!Look.motion || hoverAlpha.value < 0.05f) {
                hoverY.snapTo(ty)
                hoverAlpha.animateTo(1f, tween(if (Look.motion) 65 else 0, easing = EaseLux))
            } else {
                launch { hoverY.animateTo(ty, spring(dampingRatio = 0.88f, stiffness = 3400f)) }
                launch { hoverAlpha.animateTo(1f, tween(60, easing = EaseLux)) }
            }
        } else {
            kotlinx.coroutines.delay(40)
            hoverAlpha.animateTo(0f, tween(if (Look.motion) 90 else 0, easing = EaseLux))
        }
    }
    val tabPath = remember { Path() }
    val hoverTint = p.txt.copy(alpha = if (p.dark) 0.06f else 0.048f)

    Box(
        Modifier
            .fillMaxWidth()
            .padding(top = 2.dp, bottom = 2.dp)
            .drawBehind {
                val w = size.width
                val padL = 12.dp.toPx()
                val railR = 52.dp.toPx()
                val expR = (w - 12.dp.toPx()).coerceAtLeast(railR)
                val curR = railR + (expR - railR) * expandP
                val r = 10.dp.toPx().coerceAtMost(itemHPx * 0.45f)

                val ha = hoverAlpha.value
                if (ha > 0.005f) {
                    drawRoundRect(hoverTint.copy(alpha = hoverTint.alpha * ha), Offset(padL, hoverY.value), Size((curR - padL).coerceAtLeast(0f), itemHPx), CornerRadius(r, r))
                }
                val aa = activeAlpha.value
                if (aa > 0.005f) {
                    val ay = activeY.value
                    val bot = ay + itemHPx
                    val ear = 12.dp.toPx().coerceAtMost(itemHPx * 0.48f)
                    val drawCol = p.card.copy(alpha = p.card.alpha * aa)
                    val blend = if (p.covered && aa > 0.98f) BlendMode.Src else BlendMode.SrcOver
                    tabPath.reset()
                    tabPath.moveTo(w, ay - ear)
                    tabPath.quadraticTo(w, ay, w - ear, ay)
                    tabPath.lineTo(padL + r, ay)
                    tabPath.quadraticTo(padL, ay, padL, ay + r)
                    tabPath.lineTo(padL, bot - r)
                    tabPath.quadraticTo(padL, bot, padL + r, bot)
                    tabPath.lineTo(w - ear, bot)
                    tabPath.quadraticTo(w, bot, w, bot + ear)
                    tabPath.close()
                    drawPath(tabPath, color = drawCol, blendMode = blend)
                }
            },
    ) {
        Column(Modifier.fillMaxWidth()) {
            pinnedServices.forEachIndexed { idx, s ->
                val on = s.id == activeId
                val src = remember(s.id) { MutableInteractionSource() }
                val isHov by src.collectIsHoveredAsState()
                LaunchedEffect(isHov) {
                    if (isHov) hovIdx = idx else if (hovIdx == idx) hovIdx = null
                }
                val slotBottom = if (idx < pinnedServices.lastIndex) gap else 0.dp
                Row(
                    Modifier
                        .fillMaxWidth()
                        .height(itemH + slotBottom)
                        .hoverable(src)
                        .clickable(src, null) { Nav.selectSection(if (on) MELOS_SECTION else s.id) }
                        .pointerHoverIcon(PointerIcon.Hand)
                        .padding(bottom = slotBottom),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Box(Modifier.width(SIDEBAR_RAIL_W).fillMaxHeight(), contentAlignment = Alignment.Center) {
                        if (Logos.of(s.id) != null) ServiceLogo(s.id, 19.dp)
                        else Txt(s.name.take(1).uppercase(), color = if (on) p.acc else p.txt, style = T.small.copy(fontWeight = FontWeight.Bold))
                    }
                    if (expandP > 0.01f) {
                        Box(Modifier.weight(1f).fillMaxHeight().clipToBounds(), contentAlignment = Alignment.CenterStart) {
                            Box(
                                Modifier
                                    .wrapContentWidth(Alignment.Start, unbounded = true)
                                    .width(labelW)
                                    .graphicsLayer { alpha = labelAlpha }
                                    .padding(end = 18.dp),
                            ) {
                                Txt(
                                    s.name,
                                    color = if (on || isHov) p.txt else p.txt.copy(alpha = .84f),
                                    style = T.small.copy(fontSize = 13.5.sp, fontWeight = if (on) FontWeight.SemiBold else FontWeight.Medium),
                                    maxLines = 1,
                                )
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun SidebarFooter(expandP: Float, menuWidth: Dp) {
    val p = pal
    val density = LocalDensity.current
    val itemH = 36.dp
    val itemHPx = with(density) { itemH.toPx() }
    val labelAlpha = ((expandP - 0.18f) / 0.82f).coerceIn(0f, 1f)
    val labelW = (menuWidth - SIDEBAR_RAIL_W).coerceAtLeast(1.dp)

    val setSrc = remember { MutableInteractionSource() }
    val setHov by setSrc.collectIsHoveredAsState()
    val hoverAlpha by animateFloatAsState(if (setHov) 1f else 0f, tween(if (Look.motion) 90 else 0, easing = EaseLux))
    val hoverTint = p.txt.copy(alpha = if (p.dark) 0.06f else 0.048f)
    val setOn = Nav.sheet == Sheet.SETTINGS

    Box(
        Modifier
            .fillMaxWidth()
            .drawBehind {
                val padL = 12.dp.toPx()
                val railR = 52.dp.toPx()
                val expR = (size.width - 12.dp.toPx()).coerceAtLeast(railR)
                val curR = railR + (expR - railR) * expandP
                val r = 10.dp.toPx()

                if (hoverAlpha > 0.005f) {
                    drawRoundRect(hoverTint.copy(alpha = hoverTint.alpha * hoverAlpha), Offset(padL, 0f), Size((curR - padL).coerceAtLeast(0f), itemHPx), CornerRadius(r, r))
                }
                if (setOn) drawRoundRect(p.acc.copy(alpha = .16f), Offset(padL, 0f), Size((curR - padL).coerceAtLeast(0f), itemHPx), CornerRadius(r, r))
            },
    ) {
        Row(
            Modifier
                .fillMaxWidth()
                .height(itemH)
                .hoverable(setSrc)
                .clickable(setSrc, null) { Nav.sheet = Sheet.SETTINGS }
                .pointerHoverIcon(PointerIcon.Hand),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Box(Modifier.width(SIDEBAR_RAIL_W).fillMaxHeight(), contentAlignment = Alignment.Center) {
                Icon(Ic.gear, if (setOn) p.acc else if (setHov) p.txt else p.txt.copy(alpha = .78f), size = 18.dp)
            }
            if (expandP > 0.01f) {
                Box(Modifier.weight(1f).fillMaxHeight().clipToBounds(), contentAlignment = Alignment.CenterStart) {
                    Box(
                        Modifier
                            .wrapContentWidth(Alignment.Start, unbounded = true)
                            .width(labelW)
                            .graphicsLayer { alpha = labelAlpha }
                            .padding(end = 22.dp),
                    ) {
                        Txt(
                            "Настройки",
                            color = if (setOn) p.acc else if (setHov) p.txt else p.txt.copy(alpha = .84f),
                            style = T.body.copy(fontSize = 14.sp, fontWeight = if (setOn) FontWeight.SemiBold else FontWeight.Medium),
                        )
                    }
                }
            }
        }
    }
}

/** Значок сервиса: логотип; файлы — пиктограммой, плагины без логотипа — буквой названия. */
@Composable
fun ServiceMark(s: Service, on: Boolean) {
    val p = pal
    val c = if (on) p.acc else p.txt.copy(alpha = .86f)
    when {
        Logos.of(s.id) != null -> ServiceLogo(s.id, 28.dp)
        s.id == "local" -> Icon(Ic.folder, c, size = 22.dp)
        else -> Txt(s.name.trim().take(1).uppercase(), color = c, style = T.h2.copy(fontSize = 19.sp, fontWeight = FontWeight.Bold))
    }
}


