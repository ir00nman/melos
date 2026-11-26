package melos.ui

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.Spring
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
import androidx.compose.foundation.layout.ColumnScope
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
import androidx.compose.foundation.layout.wrapContentWidth
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.pointer.PointerIcon
import androidx.compose.ui.input.pointer.pointerHoverIcon
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.badmanners.murglar.lib.core.model.node.Node
import com.badmanners.murglar.lib.core.model.node.NodeType
import kotlinx.coroutines.launch
import melos.host.Service
import melos.host.Services
import melos.library.Library

// Меню разделов и сервисов — общий файл: слева в окне на десктопе, в шторке на Android.

private data class NavEntry(val label: String, val on: Boolean, val icon: ImageVector, val badge: String? = null, val onClick: () -> Unit)

internal val SIDEBAR_RAIL_W = 64.dp

@Composable
fun MelosMenu(showBrand: Boolean = true, expandP: Float = 1f, menuWidth: Dp = 220.dp, concave: Boolean = false) {
    val favs by Library.favorites.items.collectAsState()
    if (showBrand && expandP > 0.5f) SideTitle("Melos")
    val entries = listOf(
        NavEntry("Главная", Nav.current == Screen.Home, Ic.home) { Nav.go(Screen.Home) },
        NavEntry("Поиск", (Nav.current as? Screen.Search)?.service == null && Nav.current is Screen.Search, Ic.search) { Nav.go(Screen.Search()) },
        NavEntry("Медиатека", Nav.current == Screen.Favorites, Ic.heart, favs.size.takeIf { it > 0 }?.toString()) { Nav.go(Screen.Favorites) },
        NavEntry("История", Nav.current == Screen.History, Ic.clock) { Nav.go(Screen.History) },
        NavEntry("Загрузки", Nav.current == Screen.Downloads, Ic.download) { Nav.go(Screen.Downloads) },
    )
    if (!concave && expandP >= 0.99f) {
        entries.forEach { e -> SideItem(e.label, e.on, e.badge, icon = e.icon, onClick = e.onClick) }
    } else {
        GlidingNavList(entries, expandP = expandP, menuWidth = menuWidth)
    }
}

@Composable
private fun GlidingNavList(entries: List<NavEntry>, expandP: Float = 1f, menuWidth: Dp = 220.dp) {
    if (entries.isEmpty()) return
    val p = pal
    // Иконки жестко закреплены в левой колонке 64 dp (центр x = 32 dp) — при сворачивании/разворачивании не смещаются ни на пиксель
    val itemH = 36.dp
    val gap = 2.dp
    val density = LocalDensity.current
    val itemHPx = with(density) { itemH.toPx() }
    val gapPx = with(density) { gap.toPx() }
    val stepPx = itemHPx + gapPx
    val labelAlpha = ((expandP - 0.18f) / 0.82f).coerceIn(0f, 1f)
    val labelW = (menuWidth - SIDEBAR_RAIL_W).coerceAtLeast(1.dp)

    val activeIdx = entries.indexOfFirst { it.on }
    var hoveredIdx by remember { mutableStateOf<Int?>(null) }

    val activeY = remember { Animatable(if (activeIdx >= 0) activeIdx * stepPx else 0f) }
    val activeAlpha = remember { Animatable(if (activeIdx >= 0) 1f else 0f) }
    LaunchedEffect(activeIdx, stepPx) {
        if (activeIdx >= 0) {
            val targetY = activeIdx * stepPx
            if (!Look.motion || activeAlpha.value < 0.05f) {
                activeY.snapTo(targetY)
                activeAlpha.animateTo(1f, tween(if (Look.motion) 90 else 0, easing = EaseLux))
            } else {
                launch { activeY.animateTo(targetY, spring(dampingRatio = 0.88f, stiffness = 2400f)) }
                launch { activeAlpha.animateTo(1f, tween(80, easing = EaseLux)) }
            }
        } else {
            activeAlpha.animateTo(0f, tween(if (Look.motion) 90 else 0, easing = EaseLux))
        }
    }

    val hoverY = remember { Animatable(if (activeIdx >= 0) activeIdx * stepPx else 0f) }
    val hoverAlpha = remember { Animatable(0f) }
    LaunchedEffect(hoveredIdx, stepPx) {
        val h = hoveredIdx
        if (h != null) {
            val targetY = h * stepPx
            if (!Look.motion || hoverAlpha.value < 0.05f) {
                hoverY.snapTo(targetY)
                hoverAlpha.animateTo(1f, tween(if (Look.motion) 65 else 0, easing = EaseLux))
            } else {
                launch { hoverY.animateTo(targetY, spring(dampingRatio = 0.88f, stiffness = 3400f)) }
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
            .drawBehind {
                val w = size.width
                val padL = 12.dp.toPx()
                val railR = 52.dp.toPx()                              // 12..52 dp = плашка 40×36 строго по центру колонки 64 dp
                val r = 10.dp.toPx().coerceAtMost(itemHPx * 0.45f)

                // 1) Перетекающая подсветка наведённого элемента — непрерывно меняет ширину вместе с expandP
                val ha = hoverAlpha.value
                if (ha > 0.005f) {
                    val hy = hoverY.value
                    val expR = (w - 12.dp.toPx()).coerceAtLeast(railR)
                    val curR = railR + (expR - railR) * expandP
                    drawRoundRect(
                        color = hoverTint.copy(alpha = hoverTint.alpha * ha),
                        topLeft = Offset(padL, hy),
                        size = Size((curR - padL).coerceAtLeast(0f), itemHPx),
                        cornerRadius = CornerRadius(r, r),
                    )
                }

                // 2) Активная вкладка: всегда вогнуто втекает в Stage (и в раскрытом, и в свёрнутом меню), плавно тянется за шириной панели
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
            entries.forEachIndexed { idx, e ->
                val src = remember(e.label, idx) { MutableInteractionSource() }
                val isHov by src.collectIsHoveredAsState()
                LaunchedEffect(isHov) {
                    if (isHov) hoveredIdx = idx
                    else if (hoveredIdx == idx) hoveredIdx = null
                }
                val slotBottom = if (idx < entries.lastIndex) gap else 0.dp
                val iconInk by animateColorAsState(
                    when {
                        e.on -> p.acc
                        isHov -> p.txt
                        else -> p.txt.copy(alpha = .78f)
                    },
                    tween(140),
                )
                val txtInk by animateColorAsState(
                    when {
                        e.on || isHov -> p.txt
                        else -> p.txt.copy(alpha = .82f)
                    },
                    tween(140),
                )

                Row(
                    Modifier
                        .fillMaxWidth()
                        .height(itemH + slotBottom)
                        .hoverable(src)
                        .clickable(src, null, onClick = e.onClick)
                        .pointerHoverIcon(PointerIcon.Hand)
                        .padding(bottom = slotBottom),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Box(Modifier.width(SIDEBAR_RAIL_W).fillMaxHeight(), contentAlignment = Alignment.Center) {
                        Icon(e.icon, iconInk, size = 18.dp)
                    }
                    if (expandP > 0.01f) {
                        Box(Modifier.weight(1f).fillMaxHeight().clipToBounds(), contentAlignment = Alignment.CenterStart) {
                            Row(
                                Modifier
                                    .wrapContentWidth(Alignment.Start, unbounded = true)
                                    .width(labelW)
                                    .graphicsLayer { alpha = labelAlpha }
                                    .padding(end = 22.dp),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                            ) {
                                Txt(
                                    e.label,
                                    Modifier.weight(1f),
                                    txtInk,
                                    T.body.copy(fontSize = 14.sp, fontWeight = if (e.on) FontWeight.SemiBold else FontWeight.Medium),
                                    maxLines = 1,
                                )
                                e.badge?.let { Txt(it, color = p.muted, style = T.num) }
                            }
                        }
                    }
                }
            }
        }
    }
}

private fun serviceNodeIcon(node: Node): ImageVector {
    val key = node.nodePath.last.lowercase()
    return when {
        "wave" in key || node.nodeType == NodeType.RADIO -> Ic.wave
        "chart" in key || "top" in key -> Ic.speed
        "new" in key || "release" in key -> Ic.note
        "mytracks" in key || "like" in key -> Ic.heart
        "playlist" in key || node.nodeParameters.contentNodeType == NodeType.PLAYLIST -> Ic.list
        "album" in key || node.nodeParameters.contentNodeType == NodeType.ALBUM -> Ic.disc
        "artist" in key || node.nodeParameters.contentNodeType == NodeType.ARTIST -> Ic.user
        "history" in key || "recent" in key -> Ic.clock
        "stream" in key || "recommend" in key -> Ic.radio
        node.nodeParameters.contentNodeType == NodeType.TRACK -> Ic.note
        else -> Ic.folder
    }
}

@Composable
fun ColumnScope.ServiceMenu(s: Service, showTitle: Boolean = true, expandP: Float = 1f, menuWidth: Dp = 220.dp, concave: Boolean = false) {
    val p = pal
    val labelAlpha = ((expandP - 0.18f) / 0.82f).coerceIn(0f, 1f)
    Services.revision.collectAsState().value                          // вход/выход сервиса — меню перерисовывается (иначе Compose его пропустит)
    val resolver = s.murglar.nodeResolver
    val roots = runCatching { resolver.getRootNodes(true).filter { !it.nodeParameters.isSearchable } }.getOrDefault(emptyList())
    val searchable = runCatching { resolver.getRootNodes(true).any { it.nodeParameters.isSearchable } }.getOrDefault(false)
    val login = s.murglar.loginResolver
    val canLogin = login.credentialsLoginVariants.isNotEmpty() || login.webLoginVariants.isNotEmpty()
    if (showTitle && expandP > 0.5f) SideTitle(s.name, logoId = s.id)

    val layout = SITE_MENUS[s.id] ?: listOf(null to roots.map { it.nodePath.last })
    val byKey = roots.associateBy { it.nodePath.last }
    val shown = mutableSetOf<String>()
    val groups = ArrayList<Pair<String?, List<NavEntry>>>()

    val topEntries = ArrayList<NavEntry>()
    if (searchable) {
        topEntries += NavEntry("Поиск", (Nav.current as? Screen.Search)?.service == s.id, Ic.search) {
            Nav.go(Screen.Search(service = s.id))
        }
    }
    for ((group, keys) in layout) {
        val nodes = keys.mapNotNull { byKey[it] }
        if (nodes.isEmpty()) continue
        val entries = nodes.map { node ->
            shown += node.nodePath.last
            NavEntry(node.nodeName, (Nav.current as? Screen.Open)?.node?.nodePath == node.nodePath, serviceNodeIcon(node)) { openNode(node) }
        }
        if (group == null) topEntries += entries
        else groups += group to entries
    }
    val extra = roots.filter { it.nodePath.last !in shown }.map { node ->
        NavEntry(node.nodeName, (Nav.current as? Screen.Open)?.node?.nodePath == node.nodePath, serviceNodeIcon(node)) { openNode(node) }
    }
    if (topEntries.isNotEmpty()) groups.add(0, null to topEntries)
    if (extra.isNotEmpty()) groups += null to extra

    groups.forEachIndexed { idx, (group, entries) ->
        if (group != null) {
            // Фиксированная высота 22 dp в обоих состояниях — при сворачивании нижняя группа не прыгает вверх/вниз
            Box(Modifier.fillMaxWidth().height(22.dp).clipToBounds()) {
                if (idx > 0 && labelAlpha < 0.99f) {
                    Box(
                        Modifier
                            .align(Alignment.CenterStart)
                            .width(SIDEBAR_RAIL_W)
                            .padding(horizontal = 20.dp)
                            .height(1.dp)
                            .graphicsLayer { alpha = 1f - labelAlpha }
                            .background(p.bd.copy(alpha = .35f)),
                    )
                }
                if (labelAlpha > 0.01f) {
                    Box(
                        Modifier
                            .align(Alignment.CenterStart)
                            .wrapContentWidth(Alignment.Start, unbounded = true)
                            .padding(start = 22.dp, top = 4.dp)
                            .graphicsLayer { alpha = labelAlpha },
                    ) {
                        Cap(group)
                    }
                }
            }
        }
        if (concave || expandP < 0.99f) GlidingNavList(entries, expandP = expandP, menuWidth = menuWidth)
        else entries.forEach { e -> SideItem(e.label, e.on, icon = e.icon, onClick = e.onClick) }
    }

    if (showTitle && expandP > 0.5f && (canLogin || s.murglar.murglarPreferences.isNotEmpty())) {
        if (roots.isNotEmpty() || searchable) Spacer(Modifier.weight(1f))
        SideItem(if (login.isLogged || !canLogin) "Аккаунт" else "Войти в аккаунт", false, dim = login.isLogged || !canLogin, icon = Ic.user) {
            Nav.loginFor = s.id; Nav.sheet = Sheet.SETTINGS
        }
    } else if (!showTitle && !login.isLogged && canLogin) {
        Spacer(Modifier.height(6.dp))
        GlidingNavList(
            listOf(NavEntry("Войти в ${s.name}", false, Ic.user) { Nav.loginFor = s.id; Nav.sheet = Sheet.SETTINGS }),
            expandP = expandP,
            menuWidth = menuWidth,
        )
    }
}

/** Раскладка меню сервиса как на его сайте: (заголовок группы или null) → id корневых разделов по порядку. */
val SITE_MENUS: Map<String, List<Pair<String?, List<String>>>> = mapOf(
    "ynd" to listOf(
        null to listOf("myWave", "chart", "newReleases"),
        "Коллекция" to listOf("myTracks", "myPlaylists", "myAlbums", "myArtists"),
    ),
    "ytm" to listOf(
        null to listOf("charts", "newReleases"),
        "Библиотека" to listOf("myTracks", "myPlaylists", "myAlbums", "myArtists", "history"),
    ),
    "spotify" to listOf(
        null to listOf("topTracks", "recentTracks"),
        "Медиатека" to listOf("myTracks", "myPlaylists", "myAlbums", "myArtists"),
    ),
    "sc" to listOf(                                                           // как на soundcloud.com: Лента, Библиотека
        null to listOf("stream"),
        "Библиотека" to listOf("myTracks", "myPlaylists"),
    ),
    "vk" to listOf(                                                           // как в разделе «Музыка» VK
        null to listOf("recommendations"),
        "Моя музыка" to listOf("myTracks", "myPlaylists"),
    ),
)

/** Сервисы в столбике: Яндекс, SoundCloud, VK и подключённые jar-плагины; «Файлы» скрыты, но работают — история и лайки с них открываются. */
val HIDDEN_BUILTINS = setOf("local")

@Composable
fun SideTitle(text: String, logoId: String? = null) {
    Row(Modifier.fillMaxWidth().padding(start = 10.dp, end = 6.dp, top = 2.dp, bottom = 8.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        if (logoId != null && Logos.of(logoId) != null) ServiceLogo(logoId, 22.dp)
        Txt(text, Modifier.weight(1f), pal.txt, T.h2.copy(fontSize = 17.5.sp, lineHeight = 21.sp, fontWeight = FontWeight.Bold), maxLines = 2)
    }
}

@Composable
fun SideItem(
    text: String,
    on: Boolean,
    badge: String? = null,
    dim: Boolean = false,
    icon: ImageVector? = null,
    collapsed: Boolean = false,
    concave: Boolean = false,
    modifier: Modifier = Modifier,
    onClick: () -> Unit,
) {
    val p = pal
    if (collapsed) {
        val bg by animateColorAsState(if (on) p.acc else Color.Transparent, tween(220, easing = EaseLux))
        val ink = if (on) p.accInk else if (dim) p.muted else p.txt.copy(alpha = .82f)
        Box(modifier.fillMaxWidth(), contentAlignment = Alignment.Center) {
            Box(
                Modifier
                    .size(42.dp)
                    .lux(onClick, R.btn, bloom = !on)
                    .background(bg, R.btn),
                contentAlignment = Alignment.Center,
            ) {
                if (icon != null) Icon(icon, ink, size = 19.dp)
                else Txt(text.take(1).uppercase(), color = ink, style = T.body.copy(fontWeight = FontWeight.SemiBold))
            }
        }
        return
    }

    if (concave && on) {
        // Активная вкладка меню физически перетекает в Stage через вогнутые скругления справа
        val tabPath = remember { Path() }
        Row(
            modifier
                .fillMaxWidth()
                .padding(start = 10.dp)
                .heightIn(min = 42.dp)
                .drawBehind {
                    val w = size.width
                    val h = size.height
                    val r = 10.dp.toPx().coerceAtMost(h * 0.45f)
                    val ear = 12.dp.toPx().coerceAtMost(h * 0.48f)
                    tabPath.reset()
                    tabPath.moveTo(w, -ear)
                    tabPath.quadraticTo(w, 0f, w - ear, 0f)
                    tabPath.lineTo(r, 0f)
                    tabPath.quadraticTo(0f, 0f, 0f, r)
                    tabPath.lineTo(0f, h - r)
                    tabPath.quadraticTo(0f, h, r, h)
                    tabPath.lineTo(w - ear, h)
                    tabPath.quadraticTo(w, h, w, h + ear)
                    tabPath.close()
                    drawPath(tabPath, color = p.card, blendMode = if (p.covered) BlendMode.Src else BlendMode.SrcOver)
                }
                .lux(onClick, R.btn, bloom = false)
                .padding(start = 11.dp, end = 14.dp, top = 8.dp, bottom = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            if (icon != null) Icon(icon, p.acc, size = 18.dp)
            Txt(text, Modifier.weight(1f), p.txt, T.body.copy(fontSize = 14.5.sp, fontWeight = FontWeight.SemiBold), maxLines = 1)
            badge?.let { Txt(it, color = p.muted, style = T.num) }
        }
        return
    }

    val bg by animateColorAsState(if (on) p.acc.copy(alpha = .14f) else Color.Transparent, tween(220, easing = EaseLux))
    Row(
        modifier
            .fillMaxWidth()
            .padding(horizontal = 10.dp)
            .heightIn(min = 42.dp)
            .lux(onClick, R.btn, bloom = !on)
            .background(bg, R.btn)
            .padding(horizontal = 11.dp, vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        val ink = if (on) p.acc else if (dim) p.muted else p.txt.copy(alpha = .82f)
        if (icon != null) Icon(icon, ink, size = 18.dp)
        Txt(
            text,
            Modifier.weight(1f),
            if (on) p.acc else if (dim) p.muted else p.txt.copy(alpha = .86f),
            T.body.copy(fontSize = 14.5.sp, fontWeight = if (on) FontWeight.SemiBold else FontWeight.Medium),
            maxLines = 1,
        )
        badge?.let { Txt(it, color = p.muted, style = T.num) }
    }
}
