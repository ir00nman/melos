package melos.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.flow.distinctUntilChanged

// Список экранов на Android: тач-скролл и автодогрузка у конца списка.
@Composable
fun ScrollList(
    modifier: Modifier = Modifier,
    onNearEnd: (() -> Unit)? = null,
    nearEndItems: Int = 8,
    content: LazyListScope.() -> Unit,
) {
    val state = rememberLazyListState()
    if (onNearEnd != null) {
        LaunchedEffect(state, nearEndItems) {
            snapshotFlow {
                val info = state.layoutInfo
                val last = info.visibleItemsInfo.lastOrNull()?.index ?: -1
                info.totalItemsCount > 0 && last >= info.totalItemsCount - 1 - nearEndItems.coerceAtLeast(0)
            }.distinctUntilChanged().collect { near ->
                if (near) onNearEnd()
            }
        }
    }
    LazyColumn(
        modifier = modifier.fillMaxSize(),
        state = state,
        contentPadding = PaddingValues(16.dp),
        verticalArrangement = Arrangement.spacedBy(2.dp),
        content = content,
    )
}
