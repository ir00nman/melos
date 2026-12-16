package melos.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.interaction.MutableInteractionSource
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
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import melos.core.PageCache
import melos.host.NetStatus
import melos.host.Service
import melos.host.Services
import melos.host.Toasts
import melos.player.Player
import melos.player.Quality
import melos.player.VlcEngine
import kotlin.math.abs
import kotlin.math.round
import kotlin.math.roundToInt

private val sheetTopShape = RoundedCornerShape(topStart = 22.dp, topEnd = 22.dp)

// Общий каркас мобильной шторки: затемнение с закрытием по тапу, ручка сверху, navigationBarsPadding().
@Composable
private fun DroidModalSheet(
    title: String,
    onClose: () -> Unit,
    heightFraction: Float = 0.88f,
    trailing: (@Composable () -> Unit)? = null,
    content: @Composable ColumnScope.() -> Unit,
) {
    val p = pal
    Box(
        Modifier.fillMaxSize().background(p.scrim)
            .clickable(remember { MutableInteractionSource() }, null, onClick = onClose),
        contentAlignment = Alignment.BottomCenter,
    ) {
        Column(
            Modifier.fillMaxWidth().fillMaxHeight(heightFraction).statusBarsPadding()
                .clip(sheetTopShape).background(p.bg)
                .border(1.dp, p.bd, sheetTopShape)
                .clickable(remember { MutableInteractionSource() }, null) {}
                .navigationBarsPadding()
                .padding(horizontal = 16.dp, vertical = 10.dp),
        ) {
            Box(
                Modifier.align(Alignment.CenterHorizontally).width(36.dp).height(4.dp)
                    .clip(R.pill).background(p.txt.copy(alpha = 0.22f)),
            )
            Row(
                Modifier.fillMaxWidth().padding(top = 10.dp, bottom = 10.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Txt(title, Modifier.weight(1f), style = T.h2.copy(fontSize = 19.sp))
                trailing?.invoke()
                IconBtn(Ic.x, onClose, size = 19.dp)
            }
            content()
        }
    }
}

// Мобильная шторка Очереди и Текста песен (открывается прямо поверх плеера или любого экрана).
@Composable
fun DroidSideSheet(initial: Side, onClose: () -> Unit) {
    LaunchedEffect(initial) { Nav.showSide(initial) }
    val p = pal
    Box(
        Modifier.fillMaxSize().background(p.scrim)
            .clickable(remember { MutableInteractionSource() }, null, onClick = onClose),
        contentAlignment = Alignment.BottomCenter,
    ) {
        Column(
            Modifier.fillMaxWidth().fillMaxHeight(0.84f).statusBarsPadding()
                .clip(sheetTopShape).background(p.card)
                .border(1.dp, p.bd, sheetTopShape)
                .clickable(remember { MutableInteractionSource() }, null) {}
                .navigationBarsPadding(),
        ) {
            Box(
                Modifier.align(Alignment.CenterHorizontally).padding(top = 10.dp, bottom = 4.dp)
                    .width(36.dp).height(4.dp).clip(R.pill).background(p.txt.copy(alpha = 0.22f)),
            )
            SidePanel(Modifier.weight(1f).fillMaxWidth(), onClose = onClose)
        }
    }
}

private val droidPresetNames = mapOf(
    "Mac" to "С Mac",
    "Flat" to "Ровно",
    "Classical" to "Классика",
    "Club" to "Клуб",
    "Dance" to "Танцы",
    "Full bass" to "Бас",
    "Full bass and treble" to "Бас и верха",
    "Full treble" to "Верха",
    "Headphones" to "Наушники",
    "Large Hall" to "Большой зал",
    "Live" to "Концерт",
    "Party" to "Вечеринка",
    "Pop" to "Поп",
    "Reggae" to "Регги",
    "Rock" to "Рок",
    "Ska" to "Ска",
    "Soft" to "Мягко",
    "Soft rock" to "Софт-рок",
    "Techno" to "Техно",
)

// Мобильный эквалайзер: 11 адаптивных ползунков (weight(1f)), пресет «С Mac», 32-bit float DSP + лимитер.
@Composable
fun DroidEqSheet(onClose: () -> Unit) {
    val p = pal
    val on by Player.eqOn.collectAsState()
    val preset by Player.eqPreset.collectAsState()
    val amps by Player.eqAmps.collectAsState()
    val preamp by Player.eqPreamp.collectAsState()
    var presetPicker by remember { mutableStateOf(false) }

    fun label(name: String) = if (name == "custom") "Свой" else droidPresetNames[name] ?: name
    fun edit(set: () -> Unit) { set(); Player.eqPreset.value = "custom" }

    DroidModalSheet(
        title = "Эквалайзер",
        onClose = onClose,
        heightFraction = 0.86f,
        trailing = { Switch(on, { Player.eqOn.value = it }) },
    ) {
        Column(
            Modifier.weight(1f).fillMaxWidth().verticalScroll(rememberScrollState()),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            // Информация о тракте
            Row(
                Modifier.fillMaxWidth().clip(R.md).background(p.card).padding(horizontal = 12.dp, vertical = 9.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Box(Modifier.size(8.dp).clip(CircleShape).background(if (on) p.ok else p.muted))
                Txt(
                    if (on) "Эквалайзер libVLC (1:1 с Mac) · AudioTrack · SoXR 28-bit" else "Выключен · чистый байпас AudioTrack",
                    color = p.muted,
                    style = T.small,
                )
            }

            // Пресет + быстрые кнопки «С Mac» и «Сброс»
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                Row(
                    Modifier.weight(1f).heightIn(min = 42.dp).clip(R.md).background(p.card)
                        .clickable { presetPicker = !presetPicker }
                        .padding(horizontal = 12.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Txt(label(preset), Modifier.weight(1f), style = T.body.copy(fontWeight = FontWeight.Medium))
                    Icon(Ic.chevronDown, p.muted, Modifier.graphicsLayer { rotationZ = if (presetPicker) 180f else 0f }, 16.dp)
                }
                Btn("С Mac", {
                    Player.eqPreamp.value = VlcEngine.MAC_EQ_PREAMP
                    Player.eqAmps.value = VlcEngine.MAC_EQ_AMPS
                    Player.eqPreset.value = "Mac"
                    Player.eqOn.value = true
                })
                Btn("В ноль", {
                    Player.eqPreamp.value = Player.VLC_UNITY_PREAMP
                    Player.eqAmps.value = List(10) { 0f }
                    Player.eqPreset.value = "Flat"
                })
            }

            if (presetPicker) {
                Card(Modifier.fillMaxWidth(), pad = 6.dp) {
                    (listOf("custom") + VlcEngine.presets).forEach { name ->
                        val active = preset == name
                        Row(
                            Modifier.fillMaxWidth().clip(R.sm)
                                .background(if (active) p.acc.copy(alpha = 0.14f) else Color.Transparent)
                                .clickable {
                                    Player.loadEqPreset(name)
                                    Player.eqOn.value = true
                                    presetPicker = false
                                }.padding(horizontal = 12.dp, vertical = 10.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Txt(label(name), Modifier.weight(1f), color = if (active) p.acc else p.txt, style = T.body)
                            if (active) Icon(Ic.check, p.acc, size = 15.dp)
                        }
                    }
                }
            }

            val bands = VlcEngine.bands
            @Composable
            fun bandSlider(i: Int, modifier: Modifier) {
                val hz = bands.getOrNull(i - 1) ?: 0f
                if (i == 0) {
                    DroidEqBar(modifier, "Усил.", preamp, reset = Player.VLC_UNITY_PREAMP) { v ->
                        edit { Player.eqPreamp.value = v }
                    }
                } else {
                    val lbl = if (hz >= 1000) "${(hz / 1000).roundToInt()}к" else "${hz.roundToInt()}"
                    DroidEqBar(modifier, lbl, amps.getOrElse(i - 1) { 0f }) { nv ->
                        edit { Player.eqAmps.value = Player.eqAmps.value.toMutableList().also { it[i - 1] = nv } }
                    }
                }
            }

            Column(
                Modifier.fillMaxWidth().graphicsLayer { alpha = if (on) 1f else 0.45f },
                verticalArrangement = Arrangement.spacedBy(14.dp),
            ) {
                Row(Modifier.fillMaxWidth().height(175.dp), horizontalArrangement = Arrangement.spacedBy(2.dp)) {
                    (0..5).forEach { bandSlider(it, Modifier.weight(1f)) }
                }
                Row(Modifier.fillMaxWidth().height(175.dp), horizontalArrangement = Arrangement.spacedBy(2.dp)) {
                    (6..10).forEach { bandSlider(it, Modifier.weight(1f)) }
                }
            }
            Txt("Двойной тап по полосе сбрасывает её в ноль.", color = p.muted, style = T.small)
            Spacer(Modifier.height(8.dp))
        }
    }
}

@Composable
private fun DroidEqBar(
    modifier: Modifier,
    label: String,
    value: Float,
    reset: Float = 0f,
    onChange: (Float) -> Unit,
) {
    val p = pal
    val change by rememberUpdatedState(onChange)
    fun snap(v: Float) = v.roundToInt().toFloat().coerceIn(-20f, 20f)
    val shown = (if (value > 0.05f) "+" else "") + (if (abs(value - round(value)) < 0.05f) value.roundToInt().toString() else "%.1f".format(value))

    Column(modifier.fillMaxHeight(), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Txt(shown, color = if (abs(value) >= 0.25f) p.txt else p.muted, style = T.num.copy(fontSize = 11.sp), maxLines = 1)
        val topCol = remember(p.acc, p.c2) { lerpC(p.acc, p.c2, 0.5f) }
        val knobCol = if (p.dark) Color.White else p.txt
        Canvas(
            Modifier.weight(1f).fillMaxWidth()
                .pointerInput(Unit) {
                    detectTapGestures(onDoubleTap = { change(reset) }) {
                        change(snap((1f - it.y / size.height) * 40f - 20f))
                    }
                }
                .pointerInput(Unit) {
                    detectDragGestures { c, _ ->
                        change(snap((1f - c.position.y / size.height) * 40f - 20f))
                    }
                },
        ) {
            val w = 10.dp.toPx()
            val x = size.width / 2 - w / 2
            val r = CornerRadius(w / 2)
            val f = (value + 20f) / 40f
            val y = size.height * (1f - f)
            drawRoundRect(p.txt.copy(alpha = 0.14f), Offset(x, 0f), Size(w, size.height), r)
            if (size.height - y > 0.5f) {
                drawRoundRect(Brush.verticalGradient(listOf(topCol, p.acc), startY = y, endY = size.height), Offset(x, y), Size(w, size.height - y), r)
            }
            drawLine(p.txt.copy(alpha = 0.25f), Offset(x - 4.dp.toPx(), size.height / 2), Offset(x + w + 4.dp.toPx(), size.height / 2), 1.dp.toPx())
            val ky = y.coerceIn(3.dp.toPx(), size.height - 3.dp.toPx())
            drawRoundRect(knobCol, Offset(x - 4.dp.toPx(), ky - 2.dp.toPx()), Size(w + 8.dp.toPx(), 4.dp.toPx()), CornerRadius(2.dp.toPx()))
        }
        Txt(label, color = p.muted, style = T.cap.copy(fontSize = 11.sp, textAlign = TextAlign.Center), maxLines = 1)
    }
}

// Мобильные настройки: только реальные параметры Android (звук libVLC, сервисы, тема, кэш).
@Composable
fun DroidSettingsSheet(onClose: () -> Unit) {
    val p = pal
    val services by Services.all.collectAsState()
    Services.revision.collectAsState().value
    val quality by Player.quality.collectAsState()
    val audioInfo by VlcEngine.liveAudioInfo.collectAsState()
    val eqOn by Player.eqOn.collectAsState()
    val xfOn by Player.xfOn.collectAsState()
    val xfOut by Player.xfOutSec.collectAsState()
    val xfIn by Player.xfInSec.collectAsState()
    val ioScope = rememberCoroutineScope()

    DroidModalSheet(title = "Настройки", onClose = onClose) {
        val scroll = rememberScrollState()
        SheetScroll(scroll, Modifier.weight(1f)) {
            // Звук и аудиодвижок
            Card(Modifier.fillMaxWidth()) {
                Cap("Звук")
                Row(
                    Modifier.fillMaxWidth().padding(top = 8.dp, bottom = 4.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Box(Modifier.size(8.dp).clip(CircleShape).background(p.ok))
                    Txt("Аудиодвижок", Modifier.weight(1f), style = T.body.copy(fontWeight = FontWeight.SemiBold))
                    Box(Modifier.clip(R.pill).background(p.ok.copy(alpha = 0.16f)).padding(horizontal = 8.dp, vertical = 2.dp)) {
                        Txt("VLC ${VlcEngine.version().substringBefore(' ')}", color = p.ok, style = T.cap)
                    }
                }
                Txt(
                    audioInfo?.summary() ?: "AudioTrack · SoXR 28-bit · 100%",
                    color = p.muted,
                    style = T.small,
                    maxLines = 2,
                )
                Spacer(Modifier.height(10.dp))
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                    Txt("Эквалайзер", Modifier.weight(1f), style = T.body)
                    Btn(if (eqOn) "Настроить (вкл)" else "Настроить", { Nav.sheet = Sheet.EQ })
                }
                SwitchRow("Выравнивать громкость", Player.normalize.collectAsState().value, { Player.normalize.value = it })
                SwitchRow("Офлайн-режим", NetStatus.manualOffline, { NetStatus.manualOffline = it })
                Txt("Качество потока", Modifier.padding(top = 10.dp), style = T.body)
                Seg(Quality.entries.map { it to it.label }, quality, { Player.quality.value = it }, Modifier.padding(top = 6.dp))

                Cap("Плавная смена", Modifier.padding(top = 14.dp))
                SwitchRow("Кроссфейд между треками", xfOn, { Player.xfOn.value = it })
                if (xfOn) {
                    fun step(cur: Float, d: Int) = (((cur * 2).roundToInt() + d).coerceIn(1, 30)) / 2f
                    Column(Modifier.padding(start = 10.dp, top = 6.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        Row2 {
                            Txt("Начинать за", Modifier.weight(1f))
                            Btn("−0,5", { Player.xfOutSec.value = step(xfOut, -1) })
                            Txt("%.1f с".format(xfOut).replace('.', ','), Modifier.width(54.dp), style = T.num.copy(textAlign = TextAlign.Center))
                            Btn("+0,5", { Player.xfOutSec.value = step(xfOut, +1) })
                        }
                        Row2 {
                            Txt("Нарастание за", Modifier.weight(1f))
                            Btn("−0,5", { Player.xfInSec.value = step(xfIn, -1) })
                            Txt("%.1f с".format(xfIn).replace('.', ','), Modifier.width(54.dp), style = T.num.copy(textAlign = TextAlign.Center))
                            Btn("+0,5", { Player.xfInSec.value = step(xfIn, +1) })
                        }
                        SwitchRow("Не смешивать треки одного альбома", Player.xfNoSameAlbum.collectAsState().value, { Player.xfNoSameAlbum.value = it })
                    }
                }
            }

            // Сервисы
            val svcList = services.filter { it.id !in HIDDEN_BUILTINS }
            if (svcList.isNotEmpty()) {
                Card(Modifier.fillMaxWidth()) {
                    Cap("Сервисы", Modifier.padding(bottom = 6.dp))
                    svcList.forEach { s -> DroidServiceAccountRow(s) }
                }
            }

            // Оформление
            Card(Modifier.fillMaxWidth()) {
                Cap("Оформление")
                Seg(ThemeMode.entries.map { it to it.label }, Look.theme, { Look.theme = it; Look.save() }, Modifier.padding(top = 8.dp))
                Cap("Акцент", Modifier.padding(top = 12.dp))
                Row(Modifier.padding(top = 8.dp), horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.CenterVertically) {
                    Accent.entries.forEach { acc ->
                        val active = Look.accent == acc
                        val c = if (p.dark) acc.dark else acc.light
                        val fill = if (acc == Accent.AUTO) Brush.sweepGradient(
                            listOf(Accent.BLUE.dark, Accent.GREEN.dark, Accent.ORANGE.dark, Accent.ROSE.dark, Accent.VIOLET.dark, Accent.BLUE.dark),
                        ) else SolidColor(c)
                        Box(
                            Modifier.size(30.dp).clip(CircleShape)
                                .border(if (active) 2.dp else 1.dp, if (active) p.txt else p.bd, CircleShape)
                                .clickable { Look.accent = acc; Look.save() }
                                .padding(if (active) 3.dp else 1.dp).clip(CircleShape).background(fill),
                        )
                    }
                }
                SwitchRow("Анимации", Look.motion, { Look.motion = it; Look.save() })
            }

            // Кэш
            Card(Modifier.fillMaxWidth()) {
                Cap("Кэш")
                var used by remember { mutableStateOf<Long?>(null) }
                LaunchedEffect(Unit) { used = withContext(Dispatchers.IO) { PageCache.usedBytes } }
                var limit by remember { mutableStateOf(PageCache.limitMb) }
                Row2(Modifier.padding(top = 8.dp)) {
                    Txt("Списки и обложки: ${used?.let { "${it / 1_000_000} МБ" } ?: "…"}", Modifier.weight(1f), p.muted, T.small)
                    Btn("Очистить", {
                        ioScope.launch(Dispatchers.IO) { PageCache.clear() }
                        used = 0L
                        Toasts.shortNotify("Кэш очищен")
                    })
                }
                Seg(
                    listOf(256L to "256 МБ", 500L to "500 МБ", 1024L to "1 ГБ"),
                    limit,
                    {
                        PageCache.limitMb = it
                        limit = it
                        ioScope.launch(Dispatchers.IO) {
                            PageCache.trim()
                            val fresh = PageCache.usedBytes
                            withContext(Dispatchers.Main) { used = fresh }
                        }
                    },
                    Modifier.padding(top = 8.dp),
                )
            }
            Spacer(Modifier.height(12.dp))
        }
    }
}

@Composable
private fun DroidServiceAccountRow(s: Service) {
    val p = pal
    val scope = rememberCoroutineScope()
    val lr = s.murglar.loginResolver
    val logged = runCatching { lr.isLogged }.getOrDefault(false)
    val info = runCatching { lr.loginInfo }.getOrNull().orEmpty()
    var open by remember(s.id) { mutableStateOf(Nav.loginFor == s.id) }
    var token by remember(s.id) { mutableStateOf("") }
    var busy by remember(s.id) { mutableStateOf(false) }

    Column(Modifier.fillMaxWidth().padding(vertical = 6.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            ServiceLogo(s.id, 20.dp)
            Column(Modifier.weight(1f)) {
                Txt(s.name, style = T.body.copy(fontWeight = FontWeight.Medium))
                Txt(if (logged) info.ifBlank { "Подключён" } else "Не выполнен вход", color = if (logged) p.ok else p.muted, style = T.small)
            }
            if (logged) {
                Btn("Выйти", {
                    scope.launch {
                        runCatching { lr.logout() }
                        Services.bump()
                    }
                })
            } else {
                Btn(if (open) "Скрыть" else "Войти", { open = !open })
            }
        }
        if (!logged && open) {
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                Input(token, { token = it }, Modifier.weight(1f), placeholder = "Токен")
                Btn(if (busy) "…" else "Ок", {
                    if (busy || token.isBlank()) return@Btn
                    busy = true
                    scope.launch {
                        runCatching { lr.credentialsLogin("token", mapOf("token" to token.trim())) }
                            .onSuccess { Services.bump(); open = false; token = "" }
                            .onFailure { Toasts.error("Не вошёл: ${it.message}") }
                        busy = false
                    }
                })
            }
        }
    }
}
