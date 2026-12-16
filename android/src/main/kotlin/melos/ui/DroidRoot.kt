package melos.ui

import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.foundation.background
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
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import melos.host.Services
import melos.player.Player

// Мобильная оболочка Melos: 4 нижних вкладки (Главное / Поиск / Медиатека / Ещё),
// компактный мини-плеер над навигацией, полноэкранный плеер со свайпом вниз,
// и нативные мобильные шторки для Очереди, Текста, Эквалайзера и Настроек.

private enum class DroidTab(val label: String, val icon: ImageVector) {
    HOME("Главное", Ic.home),
    SEARCH("Поиск", Ic.search),
    LIBRARY("Медиатека", Ic.heart),
    MORE("Ещё", Ic.list),
}

@Composable
fun DroidRoot(openPlayer: Boolean = false) {
    MelosTheme {
        val p = pal
        val track by Player.current.collectAsState()
        val services by Services.all.collectAsState()
        var moreRoot by remember { mutableStateOf(false) }
        var playerOpen by remember { mutableStateOf(openPlayer) }
        var sideSheet by remember { mutableStateOf<Side?>(null) }

        // Загружаем текст текущего трека
        LyricsLoader(track)

        // Если трек был и его остановили — закрываем полноэкранный плеер
        var hadTrack by remember { mutableStateOf(false) }
        LaunchedEffect(track) {
            if (track != null) hadTrack = true
            else if (hadTrack) playerOpen = false
        }

        val activeTab = when {
            moreRoot -> DroidTab.MORE
            Nav.current is Screen.Home -> DroidTab.HOME
            Nav.current is Screen.Search -> DroidTab.SEARCH
            Nav.current is Screen.Favorites -> DroidTab.LIBRARY
            Nav.current is Screen.History || Nav.current is Screen.Downloads -> DroidTab.MORE
            else -> DroidTab.HOME
        }

        // Единый BackHandler с чёткой иерархией: шторки → очередь/текст → плеер → стек экранов → главная
        val canHandleBack = Nav.sheet != null || sideSheet != null || playerOpen || Nav.canBack || moreRoot || Nav.current != Screen.Home
        BackHandler(enabled = canHandleBack) {
            when {
                Nav.sheet != null -> { Nav.sheet = null; Nav.loginFor = null }
                sideSheet != null -> sideSheet = null
                playerOpen -> playerOpen = false
                moreRoot -> moreRoot = false
                Nav.canBack -> Nav.back()
                Nav.current != Screen.Home -> Nav.go(Screen.Home)
            }
        }

        Box(Modifier.fillMaxSize().background(p.bg)) {
            Backdrop()
            Column(Modifier.fillMaxSize().statusBarsPadding()) {
                Box(Modifier.weight(1f).fillMaxWidth()) {
                    if (moreRoot) {
                        MoreScreen(
                            services = services,
                            onOpenScreen = { screen ->
                                moreRoot = false
                                Nav.go(screen)
                            },
                        )
                    } else {
                        Stage(Modifier.fillMaxSize())
                    }
                }
                if (track != null) {
                    MiniPlayer(onOpen = { playerOpen = true })
                }
                BottomBar(activeTab) { t ->
                    when (t) {
                        DroidTab.HOME -> { moreRoot = false; Nav.go(Screen.Home) }
                        DroidTab.SEARCH -> { moreRoot = false; Nav.go(Screen.Search()) }
                        DroidTab.LIBRARY -> { moreRoot = false; Nav.go(Screen.Favorites) }
                        DroidTab.MORE -> { moreRoot = true }
                    }
                }
            }

            // Полноэкранный плеер поверх всего с плавным выездом снизу
            AnimatedVisibility(
                visible = playerOpen && track != null,
                enter = slideInVertically(tween(260, easing = EaseLux)) { it } + fadeIn(tween(180)),
                exit = slideOutVertically(tween(220, easing = EaseLux)) { it } + fadeOut(tween(150)),
            ) {
                Box(Modifier.fillMaxSize().background(p.bg)) {
                    Backdrop()
                    NowPlaying(
                        onClose = { playerOpen = false },
                        onOpenSide = { side ->
                            Nav.showSide(side)
                            sideSheet = side
                        },
                        onOpenEq = { Nav.sheet = Sheet.EQ },
                    )
                }
            }

            // Мобильная шторка Очереди / Текста (работает и из плеера, и из любого экрана)
            if (sideSheet != null) {
                DroidSideSheet(
                    initial = sideSheet!!,
                    onClose = { sideSheet = null },
                )
            }

            // Мобильные шторки Настроек и Эквалайзера
            when (Nav.sheet) {
                Sheet.SETTINGS, Sheet.PLUGINS -> DroidSettingsSheet(onClose = { Nav.sheet = null; Nav.loginFor = null })
                Sheet.EQ -> DroidEqSheet(onClose = { Nav.sheet = null })
                null -> {}
            }

            ToastLayer(Modifier.align(Alignment.BottomCenter).navigationBarsPadding().padding(bottom = 136.dp))
        }
    }
}

// Нижняя навигация: фиксированная панель с системным отступом снизу и тонким разделителем сверху.
@Composable
private fun BottomBar(tab: DroidTab, onTab: (DroidTab) -> Unit) {
    val p = pal
    Column(Modifier.fillMaxWidth().background(p.bg.copy(alpha = 0.96f)).navigationBarsPadding()) {
        Box(Modifier.fillMaxWidth().height(1.dp).background(p.bd))
        Row(Modifier.fillMaxWidth().height(60.dp).padding(horizontal = 6.dp)) {
            DroidTab.entries.forEach { t ->
                val on = t == tab
                Column(
                    Modifier.weight(1f).fillMaxHeight().clip(R.md).clickable { onTab(t) },
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.Center,
                ) {
                    Icon(t.icon, if (on) p.acc else p.muted, size = 21.dp)
                    Spacer(Modifier.height(3.dp))
                    Txt(
                        t.label,
                        color = if (on) p.acc else p.muted,
                        style = T.cap.copy(fontSize = 11.sp, fontWeight = if (on) FontWeight.SemiBold else FontWeight.Normal),
                    )
                }
            }
        }
    }
}

// «Ещё»: история, настройки, эквалайзер и разделы всех сервисов (тап сразу открывает экран).
@Composable
private fun MoreScreen(services: List<melos.host.Service>, onOpenScreen: (Screen) -> Unit) {
    val p = pal
    ScrollList(Modifier.fillMaxSize()) {
        item {
            Column(Modifier.fillMaxWidth().padding(bottom = 12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Txt("Ещё", style = T.h1)
                Card(Modifier.fillMaxWidth(), pad = 6.dp) {
                    MoreRow(Ic.clock, "История прослушивания") { onOpenScreen(Screen.History) }
                    MoreRow(Ic.eq, "Эквалайзер") { Nav.sheet = Sheet.EQ }
                    MoreRow(Ic.gear, "Настройки и звук") { Nav.sheet = Sheet.SETTINGS }
                }
            }
        }
        services.filter { it.id !in HIDDEN_BUILTINS }.forEachIndexed { i, s ->
            item(key = "svc$i") {
                DroidServiceCard(s, onOpenScreen)
            }
        }
        item { Spacer(Modifier.height(16.dp)) }
    }
}

@Composable
private fun MoreRow(icon: ImageVector, title: String, trailing: String? = null, onClick: () -> Unit) {
    val p = pal
    Row(
        Modifier.fillMaxWidth().clip(R.md).clickable(onClick = onClick).padding(horizontal = 12.dp, vertical = 13.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Icon(icon, p.acc, size = 19.dp)
        Txt(title, Modifier.weight(1f), style = T.body.copy(fontWeight = FontWeight.Medium))
        if (trailing != null) Txt(trailing, color = p.muted, style = T.small)
        Icon(Ic.right, p.muted, size = 15.dp)
    }
}

@Composable
private fun DroidServiceCard(service: melos.host.Service, onOpenScreen: (Screen) -> Unit) {
    val p = pal
    Services.revision.collectAsState().value
    val logged = runCatching { service.murglar.loginResolver.isLogged }.getOrDefault(false)
    val info = runCatching { service.murglar.loginResolver.loginInfo }.getOrNull().orEmpty()
    var roots by remember(service.id, logged) { mutableStateOf<List<com.badmanners.murglar.lib.core.model.node.Node>>(emptyList()) }
    LaunchedEffect(service.id, logged) {
        roots = runCatching { service.murglar.nodeResolver.getRootNodes(false) }.getOrDefault(emptyList())
    }
    Card(Modifier.fillMaxWidth().padding(bottom = 10.dp), pad = 12.dp) {
        Row(Modifier.fillMaxWidth().padding(bottom = 8.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            ServiceLogo(service.id, 22.dp)
            Column(Modifier.weight(1f)) {
                Txt(service.name, style = T.h2)
                Txt(
                    if (logged) info.ifBlank { "Подключён" } else "Не выполнен вход",
                    color = if (logged) p.ok else p.muted,
                    style = T.small,
                )
            }
            if (!logged) {
                Btn("Войти", { Nav.loginFor = service.id; Nav.sheet = Sheet.SETTINGS })
            }
        }
        val visibleRoots = roots.filter { !it.nodeParameters.isSearchable }
        if (visibleRoots.isNotEmpty()) {
            Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                visibleRoots.forEach { node ->
                    val isRadio = node.nodeType == com.badmanners.murglar.lib.core.model.node.NodeType.RADIO
                    Row(
                        Modifier.fillMaxWidth().clip(R.md).clickable {
                            if (isRadio && node is com.badmanners.murglar.lib.core.model.radio.BaseRadio) {
                                Player.playRadio(node)
                            } else {
                                onOpenScreen(Screen.Open(node))
                            }
                        }.padding(horizontal = 8.dp, vertical = 11.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        Icon(if (isRadio) Ic.wave else Ic.folder, if (isRadio) p.acc else p.muted, size = 17.dp)
                        Txt(node.nodeName, Modifier.weight(1f), style = T.body)
                        Icon(Ic.right, p.muted, size = 14.dp)
                    }
                }
            }
        }
    }
}
