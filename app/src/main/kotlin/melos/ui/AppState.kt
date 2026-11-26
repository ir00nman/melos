package melos.ui

import androidx.compose.runtime.getValue
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.isCtrlPressed
import androidx.compose.ui.input.key.isMetaPressed
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.type
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import com.badmanners.murglar.lib.core.model.node.Node
import com.badmanners.murglar.lib.core.model.node.Path
import melos.core.Settings

sealed interface Screen {
    data object Home : Screen
    /** service — поиск только в этом сервисе (из его меню); null — общий поиск Melos с переключателем сервисов. */
    data class Search(val query: String = "", val service: String? = null) : Screen
    data class Open(val node: Node) : Screen
    data class OpenPath(val path: Path, val title: String) : Screen
    data class Track(val track: com.badmanners.murglar.lib.core.model.track.BaseTrack) : Screen
    data object Favorites : Screen
    data object History : Screen
    data object Downloads : Screen
}

enum class Side { QUEUE, LYRICS }
enum class Sheet { SETTINGS, EQ, PLUGINS }

const val MELOS_SECTION = "melos"

/** Состояние окна приложения: при сворачивании/скрытии фоновые Canvas-циклы засыпают в 0% CPU. */
object AppWindowState {
    @Volatile var visible: Boolean = true
    @Volatile var focused: Boolean = true
}

// История переходов как в браузере: «назад» уходит в forward, новый переход вперёд её сбрасывает.
object Nav {
    val stack = mutableStateListOf<Screen>(Screen.Home)
    val forward = mutableStateListOf<Screen>()
    val current get() = stack.last()
    val canBack get() = stack.size > 1
    val canForward get() = forward.isNotEmpty()

    fun go(s: Screen) {
        if (current == s) return
        if (s is Screen.Search && (current as? Screen.Search)?.service == s.service) { stack[stack.lastIndex] = s; return }
        stack += s
        forward.clear()
        if (stack.size > 60) stack.removeAt(0)
        BrainBus.tick()
    }

    fun back() { if (canBack) { forward += stack.removeAt(stack.lastIndex); BrainBus.tick() } }
    fun forward() { if (canForward) { stack += forward.removeAt(forward.lastIndex); BrainBus.tick() } }

    /** Убрать текущий экран без «вперёд» — он был промежуточным (например, открыл волну и сразу ушёл). */
    fun drop() { if (canBack) stack.removeAt(stack.lastIndex) }

    /** Правая панель открыта всегда; здесь — её вкладка (запоминается). */
    var side by mutableStateOf(Settings.store.string("side")?.let { runCatching { Side.valueOf(it) }.getOrNull() } ?: Side.QUEUE)
    fun showSide(s: Side) { side = s; Settings.store.put("side", s.name) }
    fun toggleSide(s: Side) { showSide(s) }     // Android-оболочка: панель открыта всегда, только переключение

    /** Раздел левого меню, как в Murglar: свой (Melos) или id сервиса — справа от столбика показывается его меню. */
    var section by mutableStateOf(Settings.store.string("nav.section") ?: MELOS_SECTION)
    fun selectSection(id: String) { section = id; Settings.store.put("nav.section", id); BrainBus.tick() }

    var sheet by mutableStateOf<Sheet?>(null)
    var loginFor by mutableStateOf<String?>(null)        // id сервиса, для которого открыт вход
    var palette by mutableStateOf(false)                 // быстрая палитра команд ⌘K
    var sideDrawer by mutableStateOf(false)              // выдвижная правая панель на узком окне (< 980 dp)
}


/** Поля ввода, в которых сейчас фокус: пока печатаешь, пробел и стрелки — текст, а не управление плеером. */
val typingFields = mutableSetOf<Any>()

/** Активное поле фильтра списка: ⌘F фокусирует его, Esc очищает и возвращает фокус списку. */
object ListFilter {
    var text = ""
    var focused = false
    var clear: (() -> Unit)? = null
    var stageFocus: androidx.compose.ui.focus.FocusRequester? = null     // фильтр экрана в сцене
    var panelFocus: androidx.compose.ui.focus.FocusRequester? = null     // фильтр очереди в правой панели
    val available get() = stageFocus != null || panelFocus != null
    fun requestFocus() { (stageFocus ?: panelFocus)?.let { runCatching { it.requestFocus() } } }
    fun reset() { text = ""; focused = false; clear = null; stageFocus = null; panelFocus = null }
}

fun globalKey(e: androidx.compose.ui.input.key.KeyEvent): Boolean {
    if (e.type != androidx.compose.ui.input.key.KeyEventType.KeyDown) return false
    val mod = e.isMetaPressed || e.isCtrlPressed
    val typing = typingFields.isNotEmpty()
    // Клавиши перемотки, переключения трека, паузы и сами модификаторы не выводят из иммерсивного режима
    val keepImmersion = (!typing && (e.key == Key.DirectionLeft || e.key == Key.DirectionRight || e.key == Key.Spacebar)) ||
        e.key == Key.MetaLeft || e.key == Key.MetaRight ||
        e.key == Key.CtrlLeft || e.key == Key.CtrlRight ||
        e.key == Key.ShiftLeft || e.key == Key.ShiftRight ||
        e.key == Key.AltLeft || e.key == Key.AltRight
    if (!keepImmersion) Immersion.wake()
    return when {
        mod && e.key == Key.K -> { Nav.palette = true; true }               // быстрая палитра команд
        mod && e.key == Key.F -> { if (ListFilter.available) ListFilter.requestFocus() else Nav.go(Screen.Search()); true }
        mod && e.key == Key.LeftBracket -> { Nav.back(); true }             // ⌘[ / ⌘] — как в браузере
        mod && e.key == Key.RightBracket -> { Nav.forward(); true }
        e.key == Key.Escape -> {
            val wasImmersed = Immersion.depth > 0.12f || Immersion.locked
            Immersion.wake(force = true)
            when {
                Nav.palette -> { Nav.palette = false; true }
                Nav.sheet != null || Nav.loginFor != null -> { Nav.sheet = null; Nav.loginFor = null; true }
                Nav.sideDrawer -> { Nav.sideDrawer = false; true }
                ListFilter.focused && ListFilter.text.isNotEmpty() -> { ListFilter.clear?.invoke(); true }
                wasImmersed -> true
                Nav.canBack -> { Nav.back(); true }
                else -> false
            }
        }
        typing -> false
        mod && e.key == Key.DirectionRight -> { melos.player.Player.next(); true }
        mod && e.key == Key.DirectionLeft -> { melos.player.Player.prev(); true }
        e.key == Key.Spacebar -> { melos.player.Player.toggle(); true }          // при любой открытой панели или меню
        e.key == Key.DirectionRight -> { melos.player.Player.seekBy(5000); true }
        e.key == Key.DirectionLeft -> { melos.player.Player.seekBy(-5000); true }
        else -> false
    }
}
