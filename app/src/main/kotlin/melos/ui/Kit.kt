package melos.ui

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.basicMarquee
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.hoverable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.interaction.collectIsHoveredAsState
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.runtime.DisposableEffect
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.blur
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.draw.scale
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.pointer.PointerIcon
import androidx.compose.ui.input.pointer.pointerHoverIcon
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlin.math.min
import kotlin.math.sin
import kotlinx.coroutines.delay

val pal @Composable get() = LocalPalette.current

@Composable
fun Txt(
    text: String, modifier: Modifier = Modifier, color: Color = pal.txt, style: TextStyle = T.body,
    maxLines: Int = 1, weight: FontWeight? = null,
) = BasicText(
    text, modifier, style.copy(color = color, fontWeight = weight ?: style.fontWeight),
    overflow = TextOverflow.Ellipsis, maxLines = maxLines, softWrap = maxLines > 1,
)

@Composable
fun Txt(
    text: androidx.compose.ui.text.AnnotatedString, modifier: Modifier = Modifier, color: Color = pal.txt, style: TextStyle = T.body,
    maxLines: Int = 1, weight: FontWeight? = null,
) = BasicText(
    text, modifier, style.copy(color = color, fontWeight = weight ?: style.fontWeight),
    overflow = TextOverflow.Ellipsis, maxLines = maxLines, softWrap = maxLines > 1,
)

@Composable
fun Card(modifier: Modifier = Modifier, shape: Shape = R.lg, color: Color = pal.card, pad: Dp = 16.dp, content: @Composable ColumnScope.() -> Unit) =
    Column(modifier.clip(shape).background(color).padding(pad), content = content)

/** Строка, не влезающая в ширину, плавно прокручивается (2 раза на трек; в полноэкране остановлена, чтобы не будить 120 Гц впустую). */
@Composable
fun Modifier.marqueeLine(): Modifier {
    val active = Look.motion && !(Immersion.enabledNow && Immersion.depth > 0.1f)
    return if (active) basicMarquee(iterations = 2, initialDelayMillis = 900, repeatDelayMillis = 3000) else this
}

/** Мягкое растворение верхнего и/или нижнего края списка: на непрозрачной карточке — лёгкий градиент без GPU-буфера Offscreen; в стекле (covered) — альфа-маска. */
@Composable
fun Modifier.verticalEdgeFade(top: Dp = 0.dp, bottom: Dp = 0.dp): Modifier {
    val p = pal
    if (!p.covered) {
        val bg = p.card
        return this.drawWithContent {
            drawContent()
            val topPx = top.toPx()
            if (topPx > 0f && size.height > topPx) {
                drawRect(
                    brush = Brush.verticalGradient(listOf(bg, bg.copy(alpha = 0f)), startY = 0f, endY = topPx),
                    topLeft = Offset.Zero,
                    size = Size(size.width, topPx),
                )
            }
            val botPx = bottom.toPx()
            if (botPx > 0f && size.height > botPx) {
                drawRect(
                    brush = Brush.verticalGradient(listOf(bg.copy(alpha = 0f), bg), startY = size.height - botPx, endY = size.height),
                    topLeft = Offset(0f, size.height - botPx),
                    size = Size(size.width, botPx),
                )
            }
        }
    }
    return this.graphicsLayer(compositingStrategy = CompositingStrategy.Offscreen).drawWithContent {
        drawContent()
        val topPx = top.toPx()
        if (topPx > 0f && size.height > topPx) {
            drawRect(
                brush = Brush.verticalGradient(listOf(Color.Transparent, Color.Black), startY = 0f, endY = topPx),
                topLeft = Offset.Zero,
                size = Size(size.width, topPx),
                blendMode = BlendMode.DstIn,
            )
        }
        val botPx = bottom.toPx()
        if (botPx > 0f && size.height > botPx) {
            drawRect(
                brush = Brush.verticalGradient(listOf(Color.Black, Color.Transparent), startY = size.height - botPx, endY = size.height),
                topLeft = Offset(0f, size.height - botPx),
                size = Size(size.width, botPx),
                blendMode = BlendMode.DstIn,
            )
        }
    }
}

/** Неинтерактивная мета-метка (жанр, длительность): плоская подложка без рамки, чтобы визуально отличаться от кнопок. */
@Composable
fun MetaTag(text: String, num: Boolean = false) {
    val p = pal
    Box(Modifier.clip(R.sm).background(p.txt.copy(alpha = if (p.dark) .08f else .06f)).padding(horizontal = 8.dp, vertical = 2.dp)) {
        Txt(text, color = p.muted, style = (if (num) T.num else T.small).copy(fontSize = 12.sp), maxLines = 1)
    }
}

@Composable
fun Cap(text: String, modifier: Modifier = Modifier) = Txt(text.uppercase(), modifier, pal.muted, T.cap)

// Нажатие — мягкая пружинка, наведение/фокус — лёгкая тональная подсветка без обводок.
@Composable
fun Modifier.lux(onClick: (() -> Unit)?, shape: Shape = R.pill, bloom: Boolean = true, enabled: Boolean = true): Modifier {
    if (onClick == null) return this
    val src = remember { MutableInteractionSource() }
    val hovered by src.collectIsHoveredAsState()
    val pressed by src.collectIsPressedAsState()
    val focused by src.collectIsFocusedAsState()
    // пружинка: нажатие проваливает кнопку, отпускание возвращает с лёгким перелётом — тактильно, как физическая
    val scale by androidx.compose.animation.core.animateFloatAsState(if (pressed && enabled) 0.955f else 1f,
        androidx.compose.animation.core.spring(
            dampingRatio = androidx.compose.animation.core.Spring.DampingRatioMediumBouncy,
            stiffness = androidx.compose.animation.core.Spring.StiffnessMediumLow))
    val p = pal
    val hoverAlpha by animateFloatAsState(
        if ((hovered || focused) && bloom && enabled) (if (p.dark) 0.08f else 0.06f) else 0f,
        tween(200, easing = EaseLux),
    )
    return this
        .graphicsLayer { scaleX = scale; scaleY = scale }
        .clip(shape)
        .drawWithContent {
            drawContent()
            if (hoverAlpha > 0.002f) drawRect(p.txt.copy(alpha = hoverAlpha))
        }
        .alpha(if (enabled) 1f else 0.45f)
        .hoverable(src)
        .clickable(src, indication = null, onClick = onClick, enabled = enabled)
        .pointerHoverIcon(PointerIcon.Hand)
}

fun lerpC(a: Color, b: Color, t: Float) = androidx.compose.ui.graphics.lerp(a, b, t)

@Composable
fun RoundButton(icon: ImageVector, onClick: () -> Unit, modifier: Modifier = Modifier, size: Dp = 44.dp, active: Boolean = false,
                tint: Color? = null, filled: Color? = null, iconSize: Dp = 20.dp, hint: String? = null, shape: Shape? = null) {
    val p = pal
    val sh = shape ?: if (filled != null) CircleShape else R.btn
    val bg = filled ?: if (active) p.acc.copy(alpha = .18f) else p.txt.copy(alpha = if (p.dark) .09f else .07f)
    Box(
        modifier.size(size).lux(onClick, sh, bloom = filled == null)
            .background(bg),
        contentAlignment = Alignment.Center,
    ) { Icon(icon, tint ?: if (active) p.acc else p.txt, size = iconSize) }
}

@Composable
// Иконочная кнопка: цель 40×40; по умолчанию единое скругление R.btn (для лайков передаём CircleShape).
fun IconBtn(icon: ImageVector, onClick: () -> Unit, modifier: Modifier = Modifier, tint: Color = pal.txt.copy(alpha = .86f), size: Dp = 22.dp, active: Boolean = false, shape: Shape = R.btn) {
    val src = remember { MutableInteractionSource() }
    val hovered by src.collectIsHoveredAsState()
    val p = pal
    Box(modifier.size(40.dp).clip(shape).hoverable(src).clickable(src, null, onClick = onClick).pointerHoverIcon(PointerIcon.Hand)
        .background(if (active) p.acc.copy(alpha = .14f) else if (hovered) p.txt.copy(alpha = 0.06f) else Color.Transparent), contentAlignment = Alignment.Center) {
        Icon(icon, if (active) p.acc else if (hovered) p.txt else tint, size = size.coerceAtMost(22.dp))
    }
}

// Акцентная кнопка: ровная заливка акцентом (в моно — белая), чёрный текст; одна высота с secondary.
@Composable
fun PrimaryButton(text: String, onClick: () -> Unit, modifier: Modifier = Modifier, icon: ImageVector? = null, enabled: Boolean = true) {
    val p = pal
    Row(
        modifier.lux(onClick, R.pill, bloom = false, enabled = enabled)
            .shadow(4.dp, R.pill, ambientColor = Color.Black, spotColor = Color.Black.copy(alpha = .35f))
            .background(p.acc, R.pill)
            .heightIn(min = 42.dp)
            .padding(horizontal = 20.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        icon?.let { Icon(it, p.accInk, size = 18.dp) }
        Txt(text, color = p.accInk, style = T.body.copy(fontWeight = FontWeight.SemiBold, fontSize = 15.sp))
    }
}

@Composable
// Secondary: мягкая тональная подложка без обводки; одна высота с primary.
fun Btn(text: String, onClick: () -> Unit, modifier: Modifier = Modifier, icon: ImageVector? = null, danger: Boolean = false, enabled: Boolean = true, wrap: Boolean = false) {
    val p = pal
    val fill = if (danger) p.critical.copy(alpha = if (p.dark) .16f else .12f) else p.txt.copy(alpha = if (p.dark) .09f else .07f)
    Row(
        modifier.lux(onClick, enabled = enabled)
            .background(fill, R.pill)
            .heightIn(min = 42.dp)
            .padding(horizontal = 16.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        icon?.let { Icon(it, if (danger) p.critical else p.txt, size = 17.dp) }
        Txt(text, Modifier.weight(1f, fill = false), color = if (danger) p.critical else p.txt,
            style = T.body.copy(fontWeight = FontWeight.SemiBold, fontSize = 14.sp), maxLines = if (wrap) 2 else 1)
    }
}

@Composable
fun Pill(text: String, modifier: Modifier = Modifier, on: Boolean = false, icon: ImageVector? = null, onClick: (() -> Unit)? = null) {
    val p = pal
    val bg by animateColorAsState(
        if (on) p.acc.copy(alpha = if (p.dark) .22f else .16f) else p.txt.copy(alpha = if (p.dark) .07f else .055f),
        tween(220, easing = EaseLux),
    )
    Row(
        modifier.lux(onClick, bloom = !on).clip(R.pill).background(bg)
            .padding(horizontal = 13.dp, vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(7.dp),
    ) {
        icon?.let { Icon(it, if (on) p.acc else p.txt.copy(alpha = .78f), size = 15.dp) }
        Txt(text, Modifier.widthIn(max = 280.dp), color = if (on) p.txt else p.txt.copy(alpha = .88f), style = T.body.copy(fontSize = 13.5.sp), maxLines = 2)
    }
}

// Сегменты: выбранный — заливка акцентом, единое аккуратное скругление без обводок.
@Composable
fun <T> Seg(options: List<Pair<T, String>>, selected: T, onSelect: (T) -> Unit, modifier: Modifier = Modifier, small: Boolean = false, scrollable: Boolean = false) {
    val p = pal
    val trackShape = RoundedCornerShape(11.dp)
    val itemShape = RoundedCornerShape(8.dp)
    val scroll = if (scrollable) rememberScrollState() else null
    Row(
        modifier.clip(trackShape).background(p.chip)
            .then(if (scroll != null) Modifier.horizontalScroll(scroll) else Modifier)
            .padding(3.dp),
        horizontalArrangement = Arrangement.spacedBy(2.dp),
    ) {
        options.forEach { (value, label) ->
            val on = value == selected
            val src = remember { MutableInteractionSource() }
            val hovered by src.collectIsHoveredAsState()
            val bg by animateColorAsState(when { on -> p.acc; hovered -> p.txt.copy(alpha = .08f); else -> Color.Transparent }, tween(220, easing = EaseLux))
            val cellMod = if (scrollable) Modifier else Modifier.weight(1f, fill = false)
            Box(cellMod.clip(itemShape).background(bg).hoverable(src).clickable(src, null) { onSelect(value) }
                .pointerHoverIcon(PointerIcon.Hand).padding(horizontal = if (small) 12.dp else 16.dp, vertical = if (small) 7.dp else 10.dp),
                contentAlignment = Alignment.Center) {
                Txt(label, color = if (on) p.accInk else if (hovered) p.txt else p.txt.copy(alpha = .8f),
                    style = T.small.copy(fontSize = if (small) 13.sp else 14.sp, fontWeight = if (on) FontWeight.SemiBold else FontWeight.Normal))
            }
        }
    }
}

/** Элемент полосы вкладок с вогнутыми нижними углами (folder tabs). */
data class FolderTab<out T>(
    val id: T,
    val label: String,
    val icon: ImageVector? = null,
    val logoId: String? = null,
    val badge: String? = null,
)

/**
 * Полоса вкладок-«корешков»: активная вкладка плавно перетекает в панель ниже через вогнутые нижние скругления,
 * неактивные при наведении подсвечиваются текстом и иконкой без рамки и подложки.
 */
@Composable
fun <T> FolderTabBar(
    tabs: List<FolderTab<T>>,
    selected: T,
    onSelect: (T) -> Unit,
    modifier: Modifier = Modifier,
    scrollable: Boolean = false,
    trailing: (@Composable () -> Unit)? = null,
) {
    val p = pal
    val stripBg = if (p.dark) p.bg else lerpC(p.bg, p.bd, 0.28f)
    val tabPath = remember { Path() }
    val scroll = if (scrollable) rememberScrollState() else null

    Row(
        modifier
            .fillMaxWidth()
            .height(42.dp)
            .then(if (p.covered) Modifier.graphicsLayer(compositingStrategy = CompositingStrategy.Offscreen) else Modifier)
            .background(stripBg),
        verticalAlignment = Alignment.Bottom,
    ) {
        Row(
            Modifier
                .weight(1f)
                .fillMaxHeight()
                .then(if (scroll != null) Modifier.horizontalScroll(scroll).padding(horizontal = 10.dp) else Modifier),
            verticalAlignment = Alignment.Bottom,
        ) {
            tabs.forEachIndexed { idx, tab ->
                val on = tab.id == selected
                val prevOn = idx > 0 && tabs[idx - 1].id == selected
                val flushLeft = idx == 0 && !scrollable
                val flushRight = idx == tabs.lastIndex && trailing == null && !scrollable
                val src = remember(tab.id) { MutableInteractionSource() }
                val hovered by src.collectIsHoveredAsState()
                val ink by animateColorAsState(if (on || hovered) p.txt else p.muted, tween(180, easing = EaseLux))

                // Тонкий разделитель только между соседними неактивными вкладками
                if (idx > 0 && !on && !prevOn) {
                    Box(
                        Modifier
                            .padding(bottom = 13.dp)
                            .width(1.dp)
                            .height(16.dp)
                            .background(p.bd.copy(alpha = 0.45f)),
                    )
                }

                val slotMod = if (scrollable) Modifier.fillMaxHeight() else Modifier.weight(1f).fillMaxHeight()
                Box(
                    slotMod
                        .then(
                            if (on) {
                                Modifier.drawBehind {
                                    val w = size.width
                                    val h = size.height
                                    val r = 10.dp.toPx().coerceAtMost(w * 0.35f).coerceAtMost(h * 0.45f)
                                    val ear = 11.dp.toPx().coerceAtMost(h * 0.48f)
                                    tabPath.reset()
                                    if (flushLeft) {
                                        // Упираем первую вкладку в левый край панели — без лишнего зазора и левого «ушка»
                                        tabPath.moveTo(0f, h)
                                        tabPath.lineTo(0f, 0f)
                                    } else {
                                        tabPath.moveTo(-ear, h)
                                        tabPath.quadraticTo(0f, h, 0f, h - ear)
                                        tabPath.lineTo(0f, r)
                                        tabPath.quadraticTo(0f, 0f, r, 0f)
                                    }
                                    if (flushRight) {
                                        tabPath.lineTo(w, 0f)
                                        tabPath.lineTo(w, h)
                                    } else {
                                        tabPath.lineTo(w - r, 0f)
                                        tabPath.quadraticTo(w, 0f, w, r)
                                        tabPath.lineTo(w, h - ear)
                                        tabPath.quadraticTo(w, h, w + ear, h)
                                    }
                                    tabPath.close()
                                    // В стеклянном режиме BlendMode.Src убирает двойную прозрачность; на плотном фоне достаточно SrcOver без Offscreen-буфера
                                    drawPath(tabPath, color = p.card, blendMode = if (p.covered) BlendMode.Src else BlendMode.SrcOver)
                                }
                            } else {
                                Modifier
                            },
                        )
                        .hoverable(src)
                        .clickable(src, null) { onSelect(tab.id) }
                        .pointerHoverIcon(PointerIcon.Hand)
                        .padding(horizontal = if (scrollable) 13.dp else 10.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp, Alignment.CenterHorizontally),
                    ) {
                        if (tab.logoId != null && Logos.of(tab.logoId) != null) {
                            ServiceLogo(tab.logoId, 15.dp)
                        } else if (tab.icon != null) {
                            Icon(tab.icon, ink, size = 15.dp)
                        }
                        Txt(
                            tab.label,
                            color = ink,
                            style = T.small.copy(fontSize = 13.sp, fontWeight = if (on) FontWeight.SemiBold else FontWeight.Medium),
                        )
                        if (tab.badge != null) {
                            Txt(tab.badge, color = ink.copy(alpha = 0.62f), style = T.num.copy(fontSize = 11.5.sp))
                        }
                    }
                }
            }
        }
        if (trailing != null) {
            Box(Modifier.padding(end = 6.dp, bottom = 3.dp), contentAlignment = Alignment.Center) { trailing() }
        }
    }
}

@Composable
fun Switch(checked: Boolean, onChange: (Boolean) -> Unit, enabled: Boolean = true) {
    val p = pal
    val x by animateFloatAsState(if (checked) 16f else 0f, tween(200, easing = EaseLux))
    val bg by animateColorAsState(if (checked) p.acc else p.chip, tween(200))
    Box(Modifier.alpha(if (enabled) 1f else .45f).size(48.dp, 28.dp).clip(R.capsule).background(bg)
        .then(if (enabled) Modifier.clickable { onChange(!checked) }.pointerHoverIcon(PointerIcon.Hand) else Modifier)) {
        Box(Modifier.padding(3.dp).graphicsLayer { translationX = x.dp.toPx() * 1.25f }.size(22.dp).clip(CircleShape).background(if (checked) p.accInk else p.muted))
    }
}

@Composable
fun SwitchRow(title: String, checked: Boolean, onChange: (Boolean) -> Unit, hint: String? = null, enabled: Boolean = true) {
    Row(Modifier.fillMaxWidth().padding(top = 12.dp).clickable(enabled = enabled) { onChange(!checked) }, verticalAlignment = Alignment.CenterVertically) {
        Column(Modifier.weight(1f)) {
            Txt(title, style = T.body)
            hint?.let { Txt(it, color = pal.muted, style = T.small, maxLines = 3) }
        }
        Switch(checked, onChange, enabled)
    }
}

@Composable
fun Input(
    value: String, onChange: (String) -> Unit, modifier: Modifier = Modifier, placeholder: String = "", secure: Boolean = false,
    onSubmit: (() -> Unit)? = null, leading: ImageVector? = null, singleLine: Boolean = true,
) {
    val p = pal
    val token = remember { Any() }
    DisposableEffect(Unit) { onDispose { typingFields.remove(token) } }
    BasicTextField(
        value, onChange, modifier.onFocusChanged { if (it.isFocused) typingFields.add(token) else typingFields.remove(token) }, singleLine = singleLine,
        textStyle = T.body.copy(color = p.txt, fontSize = 15.sp), cursorBrush = SolidColor(p.acc),
        visualTransformation = if (secure) PasswordVisualTransformation() else VisualTransformation.None,
        keyboardOptions = KeyboardOptions(imeAction = if (onSubmit != null) ImeAction.Search else ImeAction.Default),
        keyboardActions = KeyboardActions(onAny = { onSubmit?.invoke() }),
        decorationBox = { inner ->
            Row(Modifier.clip(R.md).background(p.txt.copy(alpha = if (p.dark) .07f else .055f)).padding(horizontal = 14.dp, vertical = 11.dp),
                verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                leading?.let { Icon(it, p.muted, size = 18.dp) }
                Box(Modifier.weight(1f)) {
                    if (value.isEmpty()) Txt(placeholder, color = p.muted, style = T.body.copy(fontSize = 14.5.sp))
                    inner()
                }
            }
        },
    )
}

// Каскадное появление: вплывает снизу; анимация читается только в graphicsLayer — без рекомпозиции и пересборки RenderEffect.
@Composable
fun Modifier.enter(index: Int = 0, key: Any? = Unit): Modifier {
    if (!Look.motion) return this
    val a = remember(key) { Animatable(0f) }
    var done by remember(key) { mutableStateOf(false) }
    LaunchedEffect(key) {
        delay(minOf(index, 6) * 55L)
        a.animateTo(1f, tween(560, easing = EaseLux))
        done = true
    }
    if (done) return this
    return this.graphicsLayer {
        val v = a.value
        alpha = v; translationY = (1 - v) * 9.dp.toPx(); scaleX = .985f + .015f * v; scaleY = scaleX
    }
}

@Composable
fun Row2(modifier: Modifier = Modifier, gap: Dp = 8.dp, content: @Composable RowScope.() -> Unit) =
    Row(modifier, verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(gap), content = content)

@Composable
fun Cover(url: String?, size: Dp, modifier: Modifier = Modifier, shape: Shape = R.sm, fallback: ImageVector = Ic.note, round: Boolean = false) {
    val p = pal
    val density = androidx.compose.ui.platform.LocalDensity.current.density
    val img = rememberImage(url, (size.value * density * 1.2f).toInt().coerceAtLeast(64))
    val sh = if (round) CircleShape else shape
    Box(modifier.size(size).clip(sh).background(p.chip), contentAlignment = Alignment.Center) {
        if (img != null) androidx.compose.foundation.Image(img, null, Modifier.size(size), contentScale = androidx.compose.ui.layout.ContentScale.Crop)
        else Icon(fallback, p.muted.copy(alpha = .6f), size = size * 0.4f)
    }
}

fun fmt(ms: Long): String {
    if (ms <= 0) return "0:00"
    val s = ms / 1000
    return if (s >= 3600) "%d:%02d:%02d".format(s / 3600, s / 60 % 60, s % 60) else "%d:%02d".format(s / 60, s % 60)
}

@Composable
fun Empty(text: String, modifier: Modifier = Modifier, content: @Composable ColumnScope.() -> Unit = {}) =
    Column(modifier.padding(24.dp).width(300.dp), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Txt(text, color = pal.muted, style = T.body.copy(textAlign = androidx.compose.ui.text.style.TextAlign.Center), maxLines = 6)
        content()
    }

/** Вздрог влево-вправо после ошибки (сердце при неудачном лайке): вызывать с ключом момента ошибки. */
@Composable
fun Modifier.shake(key: Long): Modifier {
    if (!Look.motion) return this
    val a = remember(key) { Animatable(if (key == 0L) 0f else 1f) }
    LaunchedEffect(key) { if (key > 0L) a.animateTo(0f, tween(500, easing = EaseHeavy)) }
    return graphicsLayer {
        val v = a.value
        translationX = if (v <= 0f) 0f else sin(v * 3 * Math.PI).toFloat() * 6f * v
    }
}

@Composable
fun Divider(modifier: Modifier = Modifier) = Box(modifier.fillMaxWidth().height(1.dp).background(pal.bd))

@Composable
fun Boxed(modifier: Modifier = Modifier, content: @Composable BoxScope.() -> Unit) = Box(modifier, content = content)

val NoPad = PaddingValues(0.dp)
