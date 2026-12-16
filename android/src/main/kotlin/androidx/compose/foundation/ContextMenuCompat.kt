package androidx.compose.foundation

import androidx.compose.runtime.Composable

// Заглушка для десктопного контекстного меню (ПКМ) из общих экранов: на тач-экранах рендерим контент напрямую.
class ContextMenuItem(val label: String, val onClick: () -> Unit)

@Composable
fun ContextMenuArea(
    items: () -> List<ContextMenuItem>,
    content: @Composable () -> Unit,
) {
    content()
}
