package melos.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp

// Список экранов: LazyColumn + нижний fade без видимого ползунка скролла (прокрутка колесом/трекпадом остаётся).
@Composable
fun ScrollList(modifier: Modifier = Modifier, onNearEnd: (() -> Unit)? = null, nearEndItems: Int = 20, content: LazyListScope.() -> Unit) {
    val state = rememberLazyListState()
    Box(modifier) {
        LazyColumn(Modifier.fillMaxSize().verticalEdgeFade(bottom = 20.dp), state, contentPadding = PaddingValues(16.dp), verticalArrangement = Arrangement.spacedBy(2.dp), content = content)
        // бесконечная прокрутка: следим за lastVisible и totalItemsCount — перетриггерится и после догрузки страницы, если всё ещё близко к концу
        if (onNearEnd != null) {
            val loadMore by rememberUpdatedState(onNearEnd)
            LaunchedEffect(state, nearEndItems) {
                snapshotFlow {
                    val info = state.layoutInfo
                    val total = info.totalItemsCount
                    val last = info.visibleItemsInfo.lastOrNull()?.index ?: -1
                    Triple(total > 0 && last >= total - nearEndItems, total, last)
                }.collect { (near, _, _) ->
                    if (near) loadMore()
                }
            }
        }
    }
}

// Прокручиваемое содержимое шторки (Настройки, Сервисы, Эквалайзер) без видимого скроллбара.
@Composable
fun SheetScroll(scroll: androidx.compose.foundation.ScrollState, modifier: Modifier = Modifier, content: @Composable androidx.compose.foundation.layout.ColumnScope.() -> Unit) {
    Box(modifier) {
        androidx.compose.foundation.layout.Column(Modifier.fillMaxSize().verticalScroll(scroll), verticalArrangement = Arrangement.spacedBy(8.dp), content = content)
    }
}
