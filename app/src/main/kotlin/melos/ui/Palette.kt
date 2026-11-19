package melos.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.unit.dp
import melos.host.Services

// Быстрая палитра команд ⌘K / Ctrl+K: действия, сервисы, разделы и закреплённое.
// Enter открывает первое совпадение, клик — выбранное; Esc закрывает.
data class Cmd(val label: String, val icon: ImageVector? = null, val kind: String = "", val run: () -> Unit)

@Composable
fun PaletteOverlay() {
    val p = pal
    var query by remember { mutableStateOf("") }
    val focus = remember { FocusRequester() }
    LaunchedEffect(Unit) { runCatching { focus.requestFocus() } }
    // разделы сервисов собираем один раз на открытие палитры — на каждый символ их не дёргаем
    val roots = remember { Services.all.value.flatMap { s ->
        runCatching { s.murglar.nodeResolver.getRootNodes(false).map { n -> Triple(s.id, s.name, n) } }.getOrDefault(emptyList())
    } }
    val all = remember(roots) { buildList {
        add(Cmd("Настройки", Ic.gear) { Nav.sheet = Sheet.SETTINGS })
        add(Cmd("Эквалайзер", Ic.eq) { Nav.sheet = Sheet.EQ })
        add(Cmd("Очередь", Ic.queue) { Nav.showSide(Side.QUEUE) })
        add(Cmd("Текст песни", Ic.lyrics) { Nav.showSide(Side.LYRICS) })
        add(Cmd("Продолжить", Ic.play) { continueHistory() })
        add(Cmd("Медиатека", Ic.heart) { Nav.go(Screen.Favorites) })
        add(Cmd("История", Ic.clock) { Nav.go(Screen.History) })
        add(Cmd("Загрузки", Ic.download) { Nav.go(Screen.Downloads) })
        add(Cmd("Поиск", Ic.search) { Nav.go(Screen.Search()) })
        Services.all.value.forEach { s -> add(Cmd(s.name, kind = "сервис") { Nav.selectSection(s.id) }) }
        roots.forEach { (sid, sname, n) -> add(Cmd(n.nodeName, kind = "$sname · ${tabLabel(n)}", run = { openNode(n) })) }
        melos.host.Pins.list.forEach { n -> add(Cmd(n.nodeName, Ic.pin, kind = "закреплённое", run = { openNode(n) })) }
    } }
    val words = query.trim().lowercase().split(' ').filter { it.isNotEmpty() }
    val cmds = if (words.isEmpty()) all.take(9) else all.filter { c ->
        val hay = "${c.label} ${c.kind}".lowercase()
        words.all { it in hay }
    }.take(12)

    Box(Modifier.fillMaxSize().background(p.scrim).clickable(remember { androidx.compose.foundation.interaction.MutableInteractionSource() }, null) { Nav.palette = false },
        contentAlignment = Alignment.TopCenter) {
        Card(Modifier.padding(top = 72.dp).width(560.dp), color = p.card2, pad = 8.dp) {
            Input(query, { query = it }, Modifier.fillMaxWidth().focusRequester(focus).onPreviewKeyEvent { e ->
                if (e.type != KeyEventType.KeyDown) return@onPreviewKeyEvent false
                when {
                    e.key == Key.Escape -> { Nav.palette = false; true }
                    e.key == Key.Enter || e.key == Key.Enter -> { cmds.firstOrNull()?.let { it.run() }; Nav.palette = false; true }
                    else -> false
                }
            }, placeholder = "Команда, раздел или сервис — Enter открывает первое")
            LazyColumn(Modifier.fillMaxWidth().heightIn(max = 420.dp).padding(top = 6.dp)) {
                itemsIndexed(cmds) { _, c ->
                    Row(Modifier.fillMaxWidth().clip(R.sm).lux(c.run, R.sm, bloom = false).padding(horizontal = 8.dp, vertical = 8.dp),
                        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                        Box(Modifier.width(22.dp), contentAlignment = Alignment.Center) {
                            c.icon?.let { Icon(it, p.txt.copy(alpha = .8f), size = 16.dp) }
                        }
                        Txt(c.label, Modifier.weight(1f), style = T.body.copy(fontWeight = androidx.compose.ui.text.font.FontWeight.Medium))
                        if (c.kind.isNotEmpty()) Txt(c.kind, color = p.muted, style = T.small)
                    }
                }
                if (cmds.isEmpty()) item { Txt("Ничего не нашлось", Modifier.padding(12.dp), p.muted) }
            }
        }
    }
}
