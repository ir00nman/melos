package melos.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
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
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.badmanners.murglar.lib.core.model.node.Node
import com.badmanners.murglar.lib.core.model.node.NodeType
import com.badmanners.murglar.lib.core.model.radio.BaseRadio
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import melos.host.Pins
import melos.host.Services
import melos.library.Library
import melos.player.Player
import melos.player.Status

// Сцена на Android: edge-to-edge без внешней десктопной рамки, с кнопкой «Назад» на вложенных экранах
// и полноценной мобильной Главной вместо пустого заглушечного экрана.
@Composable
fun Stage(modifier: Modifier) {
    val p = pal
    val screen = Nav.current
    val showTopBack = Nav.canBack && screen !is Screen.Home && screen !is Screen.Search && screen !is Screen.Favorites && screen !is Screen.Track

    Column(modifier.fillMaxSize()) {
        if (showTopBack) {
            Row(
                Modifier.fillMaxWidth().padding(horizontal = 8.dp, vertical = 4.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                IconBtn(Ic.left, { Nav.back() }, size = 20.dp)
                val title = when (screen) {
                    is Screen.Open -> screen.node.nodeName
                    is Screen.OpenPath -> screen.title
                    Screen.History -> "История"
                    Screen.Downloads -> "Загрузки"
                    Screen.Home, is Screen.Search, Screen.Favorites, is Screen.Track -> ""
                }
                Txt(title, Modifier.weight(1f), style = T.h2, maxLines = 1)
            }
        }
        Box(Modifier.weight(1f).fillMaxWidth()) {
            when (screen) {
                Screen.Home -> DroidHomeScreen()
                is Screen.Search -> SearchScreen(screen.query, screen.service)
                is Screen.Track -> DroidTrackScreen(screen.track)
                is Screen.Open -> NodeScreen(screen.node)
                is Screen.OpenPath -> PathScreen(screen)
                Screen.Favorites -> LibraryScreen()
                Screen.History -> {
                    val h by Library.history.items.collectAsState()
                    SnapScreen("История", "Здесь появится всё, что вы слушали", h, { Library.history.remove(it.mediaId) }, onClear = { Library.history.clear() })
                }
                Screen.Downloads -> DownloadsScreen()
            }
        }
    }
}

// Мобильная Главная: «Моя волна» в один тап, быстрые действия, разделы Яндекс Музыки и недавние треки.
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun DroidHomeScreen() {
    val p = pal
    val services by Services.all.collectAsState()
    Services.revision.collectAsState().value
    val radio by Player.radio.collectAsState()
    val status by Player.status.collectAsState()
    val history by Library.history.items.collectAsState()
    val pins = Pins.list

    val ynd = services.firstOrNull { it.id == "ynd" }
    var yndRoots by remember(ynd) { mutableStateOf<List<Node>>(emptyList()) }
    LaunchedEffect(ynd, Services.revision.value) {
        yndRoots = ynd?.let { runCatching { it.murglar.nodeResolver.getRootNodes(false) }.getOrDefault(emptyList()) } ?: emptyList()
    }
    val waveNode = yndRoots.firstOrNull { it.nodeType == NodeType.RADIO } as? BaseRadio
    val browseRoots = yndRoots.filter { it.nodeType != NodeType.RADIO && !it.nodeParameters.isSearchable }
    val wavePlaying = radio != null && status == Status.PLAYING

    ScrollList(Modifier.fillMaxSize()) {
        item {
            Row(
                Modifier.fillMaxWidth().padding(bottom = 14.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Txt("Melos", Modifier.weight(1f), style = T.h1.copy(fontSize = 26.sp))
                IconBtn(Ic.eq, { Nav.sheet = Sheet.EQ }, active = Player.eqOn.collectAsState().value, size = 20.dp)
                IconBtn(Ic.gear, { Nav.sheet = Sheet.SETTINGS }, size = 20.dp)
            }
        }

        // Главная карточка «Моя волна»
        if (waveNode != null) {
            item {
                val grad = Brush.horizontalGradient(
                    listOf(p.acc.copy(alpha = 0.24f), lerpC(p.acc, p.c2, 0.6f).copy(alpha = 0.14f)),
                )
                Row(
                    Modifier.fillMaxWidth().padding(bottom = 12.dp).clip(R.lg).background(grad)
                        .clickable {
                            if (wavePlaying) Player.toggle() else Player.playRadio(waveNode)
                        }.padding(horizontal = 18.dp, vertical = 20.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(14.dp),
                ) {
                    Box(
                        Modifier.size(52.dp).clip(CircleShape).background(p.acc),
                        contentAlignment = Alignment.Center,
                    ) {
                        Icon(if (wavePlaying) Ic.pause else Ic.play, p.accInk, size = 24.dp)
                    }
                    Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
                        Txt(waveNode.nodeName, style = T.h2.copy(fontSize = 19.sp, fontWeight = FontWeight.SemiBold))
                        Txt(
                            if (wavePlaying) "Играет сейчас · FLAC" else "Бесконечный поток под ваш вкус",
                            color = p.muted,
                            style = T.small,
                        )
                    }
                    Icon(Ic.wave, p.acc, size = 22.dp)
                }
            }
        }

        // Быстрые действия: Продолжить и Случайный микс
        item {
            Row(Modifier.fillMaxWidth().padding(bottom = 16.dp), horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                QuickActionCard(Modifier.weight(1f), Ic.clock, "Продолжить", "Из истории") { continueHistory() }
                QuickActionCard(Modifier.weight(1f), Ic.shuffle, "Микс", "Из медиатеки") { randomMix() }
            }
        }

        // Разделы Яндекс Музыки прямо на Главной
        if (browseRoots.isNotEmpty()) {
            item {
                Column(Modifier.fillMaxWidth().padding(bottom = 16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        ServiceLogo("ynd", 16.dp)
                        Cap("Яндекс Музыка")
                    }
                    FlowRow(
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        browseRoots.forEach { node ->
                            Box(
                                Modifier.clip(R.md).background(p.card).clickable { openNode(node) }
                                    .padding(horizontal = 14.dp, vertical = 10.dp),
                            ) {
                                Txt(node.nodeName, style = T.body.copy(fontWeight = FontWeight.Medium))
                            }
                        }
                    }
                }
            }
        }

        // Закреплённые разделы
        if (pins.isNotEmpty()) {
            item {
                Column(Modifier.fillMaxWidth().padding(bottom = 16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Cap("Закреплённое")
                    FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        pins.forEach { pin ->
                            Box(
                                Modifier.clip(R.md).background(p.card)
                                    .clickable { openNode(pin) }
                                    .padding(horizontal = 14.dp, vertical = 10.dp),
                            ) {
                                Txt(pin.nodeName, style = T.body)
                            }
                        }
                    }
                }
            }
        }

        // Недавно слушали
        if (history.isNotEmpty()) {
            item {
                Row(
                    Modifier.fillMaxWidth().padding(bottom = 6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Cap("Недавно слушали", Modifier.weight(1f))
                    Txt("Все", Modifier.clip(R.sm).clickable { Nav.go(Screen.History) }.padding(horizontal = 8.dp, vertical = 4.dp), p.acc, T.small)
                }
            }
            val recent = history.take(6)
            recent.forEachIndexed { idx, snap ->
                item(key = "hist_${snap.mediaId}_$idx") {
                    Row(
                        Modifier.fillMaxWidth().clip(R.md)
                            .clickable {
                                CoroutineScope(Dispatchers.IO).launch {
                                    val resolved = Library.resolve(recent)
                                    if (resolved.isNotEmpty()) {
                                        val start = resolved.indexOfFirst { it.mediaId == snap.mediaId }.coerceAtLeast(0)
                                        Player.playList(resolved, start, "История")
                                    }
                                }
                            }.padding(horizontal = 6.dp, vertical = 7.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        Cover(snap.cover, 44.dp, shape = R.sm)
                        Column(Modifier.weight(1f)) {
                            Txt(snap.title, style = T.body.copy(fontWeight = FontWeight.Medium), maxLines = 1)
                            Txt(snap.artists, color = p.muted, style = T.small, maxLines = 1)
                        }
                        if (snap.durationMs > 0) Txt(fmt(snap.durationMs), color = p.muted, style = T.num)
                    }
                }
            }
        }

        item { Spacer(Modifier.height(16.dp)) }
    }
}

@Composable
private fun QuickActionCard(
    modifier: Modifier,
    icon: androidx.compose.ui.graphics.vector.ImageVector,
    title: String,
    subtitle: String,
    onClick: () -> Unit,
) {
    val p = pal
    Row(
        modifier.clip(R.lg).background(p.card).clickable(onClick = onClick).padding(horizontal = 14.dp, vertical = 14.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Icon(icon, p.acc, size = 19.dp)
        Column(Modifier.weight(1f)) {
            Txt(title, style = T.body.copy(fontWeight = FontWeight.SemiBold), maxLines = 1)
            Txt(subtitle, color = p.muted, style = T.small, maxLines = 1)
        }
    }
}
