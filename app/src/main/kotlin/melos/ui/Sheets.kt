package melos.ui

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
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
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.type
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.PointerIcon
import androidx.compose.ui.input.pointer.pointerHoverIcon
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.badmanners.murglar.lib.core.login.CaptchaRequiredStep
import com.badmanners.murglar.lib.core.login.CredentialLoginStep
import com.badmanners.murglar.lib.core.login.SuccessfulLogin
import com.badmanners.murglar.lib.core.login.TwoFARequiredStep
import melos.download.Downloads
import melos.host.Service
import melos.host.Services
import melos.host.EmbeddedWebView
import melos.host.Toasts
import melos.player.Player
import melos.player.Quality
import melos.player.VlcEngine
import kotlinx.coroutines.launch
import kotlin.math.roundToInt

// Лист: поднимается тяжёлой стеклянной панелью, карточки внутри вылетают каскадом (Motion-Luxe §5.3).
@Composable
fun SheetHost(title: String, onClose: () -> Unit, width: Int = 640, content: @Composable ColumnScope.() -> Unit) {
    val p = pal
    val a = remember { Animatable(if (Look.motion) 0f else 1f) }
    LaunchedEffect(Unit) { a.animateTo(1f, tween(360, easing = EaseLux)) }
    Box(Modifier.fillMaxSize().graphicsLayer { alpha = a.value }.background(p.scrim)
        .onPreviewKeyEvent { e ->
            if (e.type == androidx.compose.ui.input.key.KeyEventType.KeyDown && e.key == androidx.compose.ui.input.key.Key.Escape) { onClose(); true } else false
        }
        .clickable(remember { MutableInteractionSource() }, null, onClick = onClose), contentAlignment = Alignment.BottomCenter) {
        val scroll = rememberScrollState()
        val sheetShape = androidx.compose.foundation.shape.RoundedCornerShape(topStart = 20.dp, topEnd = 20.dp)
        Column(Modifier.widthIn(max = width.dp).fillMaxWidth().fillMaxHeight(0.9f)
            .graphicsLayer { translationY = (1 - a.value) * 16.dp.toPx(); scaleX = .985f + .015f * a.value; scaleY = scaleX; transformOrigin = androidx.compose.ui.graphics.TransformOrigin(0.5f, 1f) }
            .clip(sheetShape).background(p.bg).border(1.dp, p.bd, sheetShape)
            .clickable(remember { MutableInteractionSource() }, null) {}.padding(10.dp)) {
            Row2(Modifier.padding(4.dp)) {
                RoundButton(Ic.left, onClose)
                Txt(title, style = T.h2)
            }
            Spacer(Modifier.height(8.dp))
            SheetScroll(scroll, Modifier.weight(1f), content = content)
        }
    }
}

@Composable
private fun SheetCard(n: Int, content: @Composable ColumnScope.() -> Unit) {
    val a = remember { Animatable(if (Look.motion) 0f else 1f) }
    LaunchedEffect(Unit) { kotlinx.coroutines.delay(90L + n * 70L); a.animateTo(1f, tween(500, easing = EaseLux)) }
    Card(Modifier.fillMaxWidth().graphicsLayer { alpha = a.value; translationY = (1 - a.value) * 10.dp.toPx() }, content = content)
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun SettingsSheet() {
    val p = pal
    val services by Services.all.collectAsState()
    Services.revision.collectAsState().value
    val quality by Player.quality.collectAsState()
    val tap by Player.tapAudio.collectAsState()
    // «Войти в аккаунт» из меню сервиса — сразу карточка этого сервиса, без общих настроек вокруг
    val target = services.firstOrNull { it.id == Nav.loginFor }
    if (target != null) {
        SheetHost(target.name, { Nav.sheet = null; Nav.loginFor = null }) {
            SheetCard(0) {
                ServiceAccountRow(target)
                if (!target.murglar.loginResolver.isLogged &&
                    target.murglar.loginResolver.webLoginVariants.isEmpty() &&
                    target.murglar.loginResolver.credentialsLoginVariants.isNotEmpty()
                ) {
                    CredentialsOnlyLogin(target)
                }
            }
        }
        // только что вошли — панель закрывается сама; открыли уже залогиненным («Аккаунт») — остаётся, чтобы выйти
        val wasLogged = remember(target.id) { target.murglar.loginResolver.isLogged }
        if (!wasLogged && target.murglar.loginResolver.isLogged) LaunchedEffect(Unit) { Nav.sheet = null; Nav.loginFor = null; Nav.selectSection(target.id) }
    } else SheetHost("Настройки", { Nav.sheet = null; Nav.loginFor = null }) {
        var n = 0
        val svcList = remember(services) { services.filter { it.id !in HIDDEN_BUILTINS } }
        if (svcList.isNotEmpty()) {
            SheetCard(n++) {
                Cap("Сервисы", Modifier.padding(bottom = 4.dp))
                svcList.forEach { s -> ServiceAccountRow(s) }
                Cap("Предпочитаемый сервис", Modifier.padding(top = 12.dp, bottom = 8.dp))
                PreferredServicePicker(svcList)
            }
        }
        SheetCard(n++) {
            Cap("Тема")
            Seg(ThemeMode.entries.map { it to it.label }, Look.theme, { Look.theme = it; Look.save() }, Modifier.padding(top = 8.dp))
            Cap("Акцент", Modifier.padding(top = 14.dp))
            Row(Modifier.padding(top = 8.dp), horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.CenterVertically) {
                Accent.entries.forEach { acc ->
                    val on = Look.accent == acc
                    val c = if (p.dark) acc.dark else acc.light
                    val fill = if (acc == Accent.AUTO) androidx.compose.ui.graphics.Brush.sweepGradient(
                        listOf(Accent.BLUE.dark, Accent.GREEN.dark, Accent.ORANGE.dark, Accent.ROSE.dark, Accent.VIOLET.dark, Accent.BLUE.dark))
                    else androidx.compose.ui.graphics.SolidColor(c)
                    Box(Modifier.size(32.dp).lux({ Look.accent = acc; Look.save() }, CircleShape, bloom = false)
                        .border(if (on) 2.dp else 1.dp, if (on) p.txt else p.bd, CircleShape)
                        .padding(if (on) 3.dp else 1.dp).clip(CircleShape).background(fill))
                }
                Txt(Look.accent.label, color = p.muted, style = T.small)
            }
            SwitchRow("Анимации", Look.motion, { Look.motion = it; Look.save() })
            SwitchRow("Мозг", Look.brain, { Look.brain = it; Look.save() })
        }
        SheetCard(n++) {
            Cap("Полноэкранный режим")
            SwitchRow("Автопереход в полноэкранный режим", Look.immersion, { Look.immersion = it; Look.save() })
            SwitchRow("Выход по клику", Look.fullscreenClickExit, { Look.fullscreenClickExit = it; Look.save() })
        }
        SheetCard(n++) {
            Cap("Звук")
            var vlc by remember { mutableStateOf(Player.available) }
            if (!vlc) Row2(Modifier.padding(top = 6.dp)) {
                Icon(Ic.shield, p.critical, size = 15.dp)
                Txt("VLC не найден — плеер молчит", Modifier.weight(1f).padding(start = 6.dp), p.critical, T.small)
                Btn("Найти", { vlc = Player.recheckVlc() })
                Btn("Установить", {
                    melos.core.Browse.url(melos.core.Paths.vlcDownloadUrl)
                })
            }
            SwitchRow("Выравнивать громкость", Player.normalize.collectAsState().value, { Player.normalize.value = it })
            SwitchRow("Офлайн-режим", melos.host.NetStatus.manualOffline, { melos.host.NetStatus.manualOffline = it })
            SwitchRow("Звук через Melos", tap, { Player.setTap(it) })
            Row2(Modifier.padding(top = 12.dp)) {
                Txt("Сдвиг анимаций", Modifier.weight(1f))
                Btn("−20", { Pulse.setSyncShift(Pulse.syncShiftMs - 20) })
                Txt("${Pulse.syncShiftMs} мс", Modifier.width(72.dp), style = T.num.copy(textAlign = androidx.compose.ui.text.style.TextAlign.Center))
                Btn("+20", { Pulse.setSyncShift(Pulse.syncShiftMs + 20) })
            }
            Txt("Качество потока", Modifier.padding(top = 12.dp), style = T.body)
            Seg(Quality.entries.map { it to it.label }, quality, { Player.quality.value = it }, Modifier.padding(top = 6.dp))
            Cap("Плавная смена", Modifier.padding(top = 14.dp))
            val xfOn by Player.xfOn.collectAsState()
            SwitchRow("Кроссфейд между треками", xfOn, { Player.xfOn.value = it })
            val xfOut by Player.xfOutSec.collectAsState()
            val xfIn by Player.xfInSec.collectAsState()
            fun step(cur: Float, d: Int) = (((cur * 2).roundToInt() + d).coerceIn(1, 30)) / 2f   // шаг 0,5 с, 0,5–15
            // подчинённые кроссфейду настройки выпадают только при нём: с отступом, ровным шагом 8 dp между строками
            val xfSettings: @Composable () -> Unit = {
                Column(Modifier.padding(start = 14.dp, top = 8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Row2 {
                        Txt("Начинать за", Modifier.weight(1f))
                        Btn("−0,5", { Player.xfOutSec.value = step(xfOut, -1) })
                        Txt("%.1f с".format(xfOut).replace('.', ','), Modifier.width(60.dp), style = T.num.copy(textAlign = androidx.compose.ui.text.style.TextAlign.Center))
                        Btn("+0,5", { Player.xfOutSec.value = step(xfOut, +1) })
                    }
                    Row2 {
                        Txt("Нарастание следующего за", Modifier.weight(1f))
                        Btn("−0,5", { Player.xfInSec.value = step(xfIn, -1) })
                        Txt("%.1f с".format(xfIn).replace('.', ','), Modifier.width(60.dp), style = T.num.copy(textAlign = androidx.compose.ui.text.style.TextAlign.Center))
                        Btn("+0,5", { Player.xfInSec.value = step(xfIn, +1) })
                    }
                    SwitchRow("Не смешивать треки одного альбома", Player.xfNoSameAlbum.collectAsState().value, { Player.xfNoSameAlbum.value = it })
                }
            }
            if (Look.motion) androidx.compose.animation.AnimatedVisibility(xfOn,
                enter = androidx.compose.animation.expandVertically() + androidx.compose.animation.fadeIn(),
                exit = androidx.compose.animation.shrinkVertically() + androidx.compose.animation.fadeOut()) { xfSettings() }
            else if (xfOn) xfSettings()
        }
        SheetCard(n++) {
            Cap("Загрузки")
            var folder by remember { mutableStateOf(Downloads.folder.path) }
            Row2(Modifier.padding(top = 8.dp)) {
                Input(folder, { folder = it; Downloads.folder = java.io.File(it) }, Modifier.weight(1f))
                Btn("Выбрать…", { melos.core.Browse.pickDir(java.io.File(folder)) { folder = it.path; Downloads.folder = it } })
            }
        }
        SheetCard(n++) {
            Cap("Кэш")
            val ioScope = rememberCoroutineScope()
            var used by remember { mutableStateOf<Long?>(null) }
            LaunchedEffect(Unit) { used = kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) { melos.core.PageCache.usedBytes } }
            var limit by remember { mutableStateOf(melos.core.PageCache.limitMb) }
            Row2(Modifier.padding(top = 8.dp)) {
                Txt("Списки и обложки: ${used?.let { "${it / 1_000_000} МБ" } ?: "…"}", Modifier.weight(1f), p.muted, T.small)
                Btn("Очистить кэш", {
                    ioScope.launch(kotlinx.coroutines.Dispatchers.IO) { melos.core.PageCache.clear() }
                    used = 0L; Toasts.shortNotify("Кэш очищен")
                }, icon = Ic.x)
            }
            Seg(listOf(256L to "256 МБ", 500L to "500 МБ", 1024L to "1 ГБ", 2048L to "2 ГБ"), limit, {
                melos.core.PageCache.limitMb = it; limit = it
                ioScope.launch(kotlinx.coroutines.Dispatchers.IO) {
                    melos.core.PageCache.trim()
                    val fresh = melos.core.PageCache.usedBytes
                    kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.Main) { used = fresh }
                }
            }, Modifier.padding(top = 10.dp))
        }
        SheetCard(n++) {
            Cap("Обновления")
            val st by melos.host.Updater.state.collectAsState()
            Row2(Modifier.padding(top = 8.dp)) {
                Txt("Melos ${melos.host.Updater.current}", Modifier.weight(1f), p.muted, T.small)
                when (st) {
                    is melos.host.Updater.State.Checking -> Txt("Проверяю…", color = p.muted, style = T.small)
                    is melos.host.Updater.State.Available -> PrimaryButton("Обновить до ${(st as melos.host.Updater.State.Available).version}",
                        { melos.host.Updater.update() }, icon = Ic.download)
                    is melos.host.Updater.State.Downloading -> Txt("Скачиваю… ${((st as melos.host.Updater.State.Downloading).frac * 100).toInt()}%", color = p.muted, style = T.small)
                    is melos.host.Updater.State.Restarting -> Txt("Перезапускаюсь…", color = p.muted, style = T.small)
                    else -> Btn("Проверить обновления", { melos.host.Updater.startCheck() }, icon = Ic.refresh)
                }
            }
        }
        Spacer(Modifier.height(20.dp))
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun PreferredServicePicker(services: List<Service>) {
    val p = pal
    FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        services.forEach { s ->
            val on = Look.preferredService == s.id
            Row(
                Modifier
                    .lux({ Look.preferredService = s.id; Look.save() }, R.pill, bloom = !on)
                    .background(if (on) p.acc.copy(alpha = if (p.dark) .22f else .16f) else p.txt.copy(alpha = if (p.dark) .07f else .055f), R.pill)
                    .padding(horizontal = 12.dp, vertical = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(7.dp),
            ) {
                if (Logos.of(s.id) != null) ServiceLogo(s.id, 16.dp)
                Txt(s.name, color = if (on) p.txt else p.txt.copy(alpha = .86f), style = T.small.copy(fontSize = 13.sp, fontWeight = if (on) FontWeight.SemiBold else FontWeight.Normal))
            }
        }
    }
}

// вход живёт дольше карточки: панель закрылась, пока пользователь входит в окне Chromium, — вход не обрывается
private val loginScope = kotlinx.coroutines.CoroutineScope(kotlinx.coroutines.SupervisorJob() + kotlinx.coroutines.Dispatchers.Main)
private val busyLogins = mutableStateMapOf<String, Boolean>()

@Composable
private fun ServiceAccountRow(s: Service) {
    val p = pal
    val login = s.murglar.loginResolver
    val web = login.webLoginVariants
    val variants = login.credentialsLoginVariants
    val canLogin = web.isNotEmpty() || variants.isNotEmpty()
    val pinned = s.id in Look.pinnedServices
    val busy = busyLogins[s.id] == true
    val who = if (login.isLogged) {
        login.loginInfo.removePrefix("Вход выполнен:").trim()
            .takeIf { it.isNotEmpty() && !it.equals(s.name, ignoreCase = true) }
    } else null

    Row(
        Modifier.fillMaxWidth().padding(vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        if (Logos.of(s.id) != null) ServiceLogo(s.id, 22.dp)
        Column(Modifier.weight(1f)) {
            Txt(s.name, style = T.body.copy(fontWeight = FontWeight.Medium), maxLines = 1)
            if (who != null) Txt(who, color = p.muted, style = T.small, maxLines = 1)
        }
        Pill(
            text = if (pinned) "На главной" else "Добавить на главную",
            on = pinned,
            icon = if (pinned) Ic.check else Ic.pin,
        ) {
            Look.togglePinnedService(s.id)
            if (pinned && Nav.section == s.id) Nav.selectSection(MELOS_SECTION)
        }
        if (login.isLogged) {
            if (canLogin) {
                Row(
                    Modifier
                        .lux({ login.logout(); Services.bump() }, R.pill)
                        .background(p.critical.copy(alpha = if (p.dark) .16f else .12f), R.pill)
                        .padding(horizontal = 13.dp, vertical = 8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    Txt("Выйти", color = p.critical, style = T.body.copy(fontSize = 13.5.sp, fontWeight = FontWeight.SemiBold))
                }
            }
        } else if (canLogin) {
            Row(
                Modifier
                    .lux({
                        if (web.isNotEmpty()) {
                            if (busyLogins[s.id] == true) return@lux
                            val w = web.first()
                            busyLogins[s.id] = true
                            loginScope.launch {
                                val ok = runCatching { login.webLogin(w.id, EmbeddedWebView) }
                                busyLogins[s.id] = false
                                ok.onSuccess { done ->
                                    if (done && login.isLogged) { BrainBus.flash(p.ok); Bursts.fire(); Services.bump() }
                                    else if (w.id == melos.builtin.TokenLoginResolver.BROWSER)
                                        Toasts.shortNotify("Завершите вход в открывшемся браузере")
                                    else Toasts.error("${s.name}: окно входа закрыто до завершения")
                                }.onFailure { melos.host.Log.e("Login", "${s.id} ${w.id}", it); Toasts.error("${s.name}: ${it.message}"); BrainBus.shake() }
                            }
                        } else {
                            Nav.loginFor = s.id
                        }
                    }, R.pill, bloom = false, enabled = !busy)
                    .background(p.acc, R.pill)
                    .padding(horizontal = 14.dp, vertical = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Icon(Ic.user, p.accInk, size = 15.dp)
                Txt(if (busy) "Жду входа…" else "Войти", color = p.accInk, style = T.body.copy(fontSize = 13.5.sp, fontWeight = FontWeight.SemiBold))
            }
        }
    }
}

@Composable
private fun CredentialsOnlyLogin(s: Service) {
    val p = pal
    val scope = rememberCoroutineScope()
    val login = s.murglar.loginResolver
    val variants = login.credentialsLoginVariants
    val fields = remember(s.id) { mutableStateMapOf<String, String>() }
    var step by remember(s.id) { mutableStateOf<CredentialLoginStep?>(null) }
    var stepValue by remember(s.id) { mutableStateOf("") }
    var busy by remember { mutableStateOf(false) }
    var variant by remember(s.id) { mutableIntStateOf(0) }

    if (variants.size > 1) Seg(variants.indices.map { it to variants[it].label() }, variant, { variant = it }, Modifier.padding(top = 8.dp), small = true)
    val v = variants[variant.coerceIn(variants.indices)]
    val st = step
    if (st == null) {
        v.credentials.forEach { c ->
            Input(fields[c.id] ?: "", { fields[c.id] = it }, Modifier.fillMaxWidth().padding(top = 8.dp), placeholder = c.label(), secure = c.secure)
        }
    } else {
        if (st is CaptchaRequiredStep) Cover(st.captchaImageUrl, 120.dp, Modifier.padding(top = 8.dp))
        Input(stepValue, { stepValue = it }, Modifier.fillMaxWidth().padding(top = 8.dp), placeholder = if (st is TwoFARequiredStep) st.label else "Текст с картинки")
    }
    Row2(Modifier.padding(top = 8.dp)) {
        PrimaryButton(if (busy) "Вхожу…" else "Войти", {
            if (busy) return@PrimaryButton
            busy = true
            scope.launch {
                val args = when (val cur = step) {
                    null -> fields.toMap()
                    is TwoFARequiredStep -> cur.callbackArgs + (TwoFARequiredStep.TWO_F_A_VALUE to stepValue)
                    is CaptchaRequiredStep -> cur.callbackArgs + (CaptchaRequiredStep.CAPTCHA_VALUE to stepValue)
                    else -> cur.callbackArgs
                }
                val r = runCatching { login.credentialsLogin(v.id, args) }
                busy = false
                r.onSuccess { res ->
                    if (res is SuccessfulLogin) { step = null; fields.clear(); BrainBus.flash(p.ok); Services.bump() }
                    else { step = res; stepValue = "" }
                }.onFailure { Toasts.error("${s.name}: ${it.message}"); BrainBus.shake() }
            }
        })
    }
}

private val presetNames = mapOf(
    "Flat" to "Ровно", "Classical" to "Классика", "Club" to "Клуб", "Dance" to "Танцы", "Full bass" to "Бас", "Full bass and treble" to "Бас и верха",
    "Full treble" to "Верха", "Headphones" to "Наушники", "Large Hall" to "Большой зал", "Live" to "Концерт", "Party" to "Вечеринка",
    "Pop" to "Поп", "Reggae" to "Регги", "Rock" to "Рок", "Ska" to "Ска", "Soft" to "Мягко", "Soft rock" to "Софт-рок", "Techno" to "Техно",
)

// эквалайзер VLC как в Murglar: 11 полос (усил. + 10 частот), шаг 1 дБ, даблклик — сброс, панель над плеером
@Composable
fun EqSheet() {
    val p = pal
    val on by Player.eqOn.collectAsState()
    val preset by Player.eqPreset.collectAsState()
    val amps by Player.eqAmps.collectAsState()
    val preamp by Player.eqPreamp.collectAsState()
    var menu by remember { mutableStateOf(false) }
    fun label(name: String) = if (name == "custom") "Свой" else presetNames[name] ?: name
    fun edit(set: () -> Unit) { set(); Player.eqPreset.value = "custom" }

    val density = androidx.compose.ui.platform.LocalDensity.current
    Box(Modifier.fillMaxSize()) {
        EqMeter.Driver()                      // живой уровень: считаем только пока панель открыта
        Column(Modifier.align(Alignment.BottomCenter).padding(start = 10.dp, end = 10.dp, top = 12.dp, bottom = 112.dp).widthIn(max = 740.dp).fillMaxWidth()
            .enter(0, "eq").shadow(24.dp, R.lg).clip(R.lg).background(lerpC(p.bg, p.card2.copy(alpha = 1f), 0.9f))
            .border(1.dp, p.bd, R.lg)
            .clickable(remember { MutableInteractionSource() }, null) {}.padding(14.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                Box(Modifier.weight(1f)) {
                    Row(Modifier.fillMaxWidth().heightIn(min = 48.dp).lux({ menu = !menu }, R.md, bloom = true)
                        .background(p.card, R.md).padding(horizontal = 16.dp), verticalAlignment = Alignment.CenterVertically) {
                        Txt(label(preset), Modifier.weight(1f), style = T.title)
                        Icon(Ic.right, p.muted, Modifier.graphicsLayer { rotationZ = if (menu) -90f else 90f }, 18.dp)
                    }
                    if (menu) androidx.compose.ui.window.Popup(alignment = Alignment.BottomStart,
                        offset = androidx.compose.ui.unit.IntOffset(0, with(density) { -(56.dp).roundToPx() }),
                        onDismissRequest = { menu = false }, properties = androidx.compose.ui.window.PopupProperties(focusable = true)) {
                        Column(Modifier.width(300.dp).heightIn(max = 420.dp).clip(R.md).background(p.card2.copy(alpha = 1f))
                            .border(1.dp, p.bd, R.md)
                            .verticalScroll(rememberScrollState()).padding(6.dp)) {
                            if (Player.hasMurglarEq) MenuItem("Как в Murglar", on = false) {
                                if (!Player.importMurglarEq()) Toasts.shortNotify("Не удалось прочитать настройки Murglar")
                                menu = false
                            }
                            (listOf("custom") + VlcEngine.presets).forEach { name ->
                                MenuItem(label(name), on = preset == name) { Player.loadEqPreset(name); Player.eqOn.value = true; menu = false }
                            }
                        }
                    }
                }
                Switch(on, { Player.eqOn.value = it })
                IconBtn(Ic.x, { Nav.sheet = null }, size = 20.dp)
            }
            // как в Murglar, эквалайзер громкость не подстраивает: если кривая выше исходного уровня — громкие места перегрузятся
            val over = remember(amps, preamp) { Player.eqOverDb(amps, preamp) }
            if (on && over >= 1f) Txt("Перегруз до +${over.roundToInt()} дБ на громких местах — убавь «Усил.» на ${over.roundToInt()}",
                color = p.warn, style = T.small)
            val bands = VlcEngine.bands
            @Composable fun bar(i: Int) {
                val hz = bands.getOrNull(i - 1) ?: 0f
                if (i == 0) EqBar("Усил.", preamp, reset = Player.VLC_UNITY_PREAMP) { v -> edit { Player.eqPreamp.value = v } }
                else EqBar(if (hz >= 1000) "${(hz / 1000).roundToInt()} кГц" else "${hz.roundToInt()} Гц", amps[i - 1], band = i - 1) { nv ->
                    edit { Player.eqAmps.value = Player.eqAmps.value.toMutableList().also { it[i - 1] = nv } }
                }
            }
            androidx.compose.foundation.layout.BoxWithConstraints(Modifier.fillMaxWidth().graphicsLayer { alpha = if (on) 1f else 0.5f }) {
                if (maxWidth < 680.dp) Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    Row(Modifier.fillMaxWidth().height(170.dp), horizontalArrangement = Arrangement.SpaceBetween) { (0..5).forEach { bar(it) } }
                    Row(Modifier.fillMaxWidth().height(170.dp), horizontalArrangement = Arrangement.SpaceBetween) { (6..10).forEach { bar(it) } }
                } else Row(Modifier.fillMaxWidth().height(250.dp), horizontalArrangement = Arrangement.SpaceBetween) { (0..10).forEach { bar(it) } }
            }
        }
    }
}

@Composable
private fun EqBar(label: String, value: Float, reset: Float = 0f, shownOffset: Float = 0f, band: Int = -1, onChange: (Float) -> Unit) {
    val p = pal
    val change by androidx.compose.runtime.rememberUpdatedState(onChange)
    fun snap(v: Float) = v.roundToInt().toFloat().coerceIn(-20f, 20f)       // шаг 1 дБ, как в Murglar
    Column(Modifier.width(60.dp).fillMaxHeight(), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(8.dp)) {
        // подпись — число как в Murglar (у усиления шкала VLC: 12 = без изменений); дробные — после «Как в Murglar»
        val d = value - shownOffset
        val shown = (if (d > 0.05f) "+" else "") + (if (kotlin.math.abs(d - kotlin.math.round(d)) < 0.05f) d.roundToInt().toString() else "%.1f".format(d))
        Txt("$shown дБ", color = if (kotlin.math.abs(d) >= 0.25f) p.txt else p.txt.copy(alpha = .7f), style = T.num)
        val topCol = remember(p.acc, p.c2) { lerpC(p.acc, p.c2, .5f) }
        val knobCol = if (p.dark) Color.White else p.txt
        Canvas(Modifier.weight(1f).width(44.dp).pointerHoverIcon(PointerIcon.Hand)
            .pointerInput(Unit) {
                detectTapGestures(onDoubleTap = { change(reset) }) { change(snap((1 - it.y / size.height) * 40f - 20f)) }
            }
            .pointerInput(Unit) { detectDragGestures { c, _ -> change(snap((1 - c.position.y / size.height) * 40f - 20f)) } }) {
            val w = 14.dp.toPx(); val x = size.width / 2 - w / 2; val r = androidx.compose.ui.geometry.CornerRadius(w / 2)
            val f = (value + 20f) / 40f
            val y = size.height * (1 - f)
            drawRoundRect(p.txt.copy(alpha = .12f), Offset(x, 0f), Size(w, size.height), r)
            // живой уровень этой частоты читаем прямо в фазе Draw — без 60-120 Гц рекомпозиции EqBar
            val lw = 6.dp.toPx(); val lx = size.width / 2 - lw / 2
            val lv = if (band >= 0) EqMeter.level(band) else 0f
            if (lv > 0.005f) drawRoundRect(p.acc.copy(alpha = .28f),
                Offset(lx, size.height * (1 - lv)), Size(lw, size.height * lv), androidx.compose.ui.geometry.CornerRadius(lw / 2))
            val pk = if (band >= 0) EqMeter.peak(band) else 0f
            if (pk > 0.005f) drawRoundRect(p.acc.copy(alpha = .5f),
                Offset(lx, size.height * (1 - pk) - 1.dp.toPx()), Size(lw, 2.dp.toPx()), androidx.compose.ui.geometry.CornerRadius(1.dp.toPx()))
            if (size.height - y > 0.5f) {
                drawRoundRect(androidx.compose.ui.graphics.Brush.verticalGradient(listOf(topCol, p.acc), startY = y, endY = size.height),
                    Offset(x, y), Size(w, size.height - y), r)
            }
            drawLine(p.txt.copy(alpha = .25f), Offset(x - 4.dp.toPx(), size.height / 2), Offset(x + w + 4.dp.toPx(), size.height / 2), 1.dp.toPx())   // 0 дБ
            val ky = y.coerceIn(2.dp.toPx(), size.height - 2.dp.toPx())
            drawRoundRect(knobCol, Offset(x - 5.dp.toPx(), ky - 2.dp.toPx()), Size(w + 10.dp.toPx(), 4.dp.toPx()), androidx.compose.ui.geometry.CornerRadius(2.dp.toPx()))
        }
        Txt(label, color = p.txt.copy(alpha = .9f), style = T.small)
    }
}
