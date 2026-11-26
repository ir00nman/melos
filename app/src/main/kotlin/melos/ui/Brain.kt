package melos.ui

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.drawIntoCanvas
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.input.pointer.PointerEventType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionInWindow
import melos.player.Player
import melos.player.Status
import org.jetbrains.skia.BlendMode
import org.jetbrains.skia.FilterMipmap
import org.jetbrains.skia.FilterMode
import org.jetbrains.skia.FilterTileMode
import org.jetbrains.skia.MipmapMode
import org.jetbrains.skia.Paint
import org.jetbrains.skia.PaintMode
import org.jetbrains.skia.Shader
import org.jetbrains.skia.Surface
import org.jetbrains.skia.VertexMode
import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.ceil
import kotlin.math.cos
import kotlin.math.exp
import kotlin.math.floor
import kotlin.math.hypot
import kotlin.math.max
import kotlin.math.min
import kotlin.math.pow
import kotlin.math.roundToInt
import kotlin.math.sin
import kotlin.math.sqrt

// рендер «звёздной сети» (art-net.js): музыка вместо состояний агента
@Composable
fun Brain(modifier: Modifier = Modifier, interactive: Boolean = true, center: Offset = Offset(0.5f, 0.46f), scaleK: Float = 1f, light: Float = 1f, textBottomInset: Float = 0f, textScale: Float = 1f, saySide: Boolean = false, calmCamera: Boolean = false, immersionHost: Boolean = false) {
    if (Net.debugSpin) androidx.compose.runtime.DisposableEffect(Unit) {
        Net.brainInstances++
        onDispose { Net.brainInstances-- }
    }
    val p = pal
    val appear = remember { Animatable(if (Look.motion) 0f else 1f) }
    var appearDone by remember { mutableStateOf(!Look.motion) }
    LaunchedEffect(Unit) {
        if (appear.value < 1f) appear.animateTo(1f, tween(650, easing = EaseLux))
        appearDone = true
    }
    Canvas(modifier
        .then(if (appearDone) Modifier else Modifier.graphicsLayer { alpha = appear.value; scaleX = 0.96f + 0.04f * appear.value; scaleY = scaleX })
        .clipToBounds()                                                  // искры и кольца не вылетают на сайдбар и плеер
        .onGloballyPositioned { Net.origin = it.positionInWindow() }
        .then(if (!interactive) Modifier else Modifier.pointerInput(Unit) {
            awaitEachGesture {
                val down = awaitFirstDown(requireUnconsumed = false)
                if (down.isConsumed) return@awaitEachGesture
                Net.wake()
                if (!Look.motion) return@awaitEachGesture
                val g = Net.Grab(Net.origin.x + down.position.x, Net.origin.y + down.position.y, System.currentTimeMillis()); Net.grab = g
                do {
                    val ev = awaitPointerEvent()
                    ev.changes.firstOrNull()?.let { if (g.releasedAt == 0L) { g.x = Net.origin.x + it.position.x; g.y = Net.origin.y + it.position.y } }
                } while (ev.changes.any { it.pressed })
                if (!g.active) { Net.grab = null; Net.wave(1f); Net.poke() }          // короткий клик — пульс
                else if (g.releasedAt == 0L) { g.releasedAt = System.currentTimeMillis(); Net.wave(0.6f); Net.poke() }
            }
        }.pointerInput(Unit) {
            awaitPointerEventScope { while (true) { val e = awaitPointerEvent(); if (e.type == PointerEventType.Move) Net.wake() } }
        })) {
        (if (interactive) Net.frame else Net.subFrame).let { }
        render(p, center, scaleK, light, textBottomInset, textScale, saySide, calmCamera, immersionHost)
    }
}

internal const val CIRCLE_TEX = 32f
internal const val CIRCLE_UV_MID = 16f
internal const val CIRCLE_QUAD_SCALE = 16f / 14.5f // 1.5 px чистого поля вокруг круга радиуса 14.5 px для идеального AA без обрезки
private const val HALO_TEX = 64f

// Единый белый сглаженный кружок 32×32 с трилинейным mipmap (~4 КБ) — даёт идеально круглые точки мозга и фона в 1 GPU draw call.
internal val circleShader: Shader by lazy {
    val surf = Surface.makeRasterN32Premul(32, 32)
    val p = Paint().apply { isAntiAlias = true; color = 0xFFFFFFFF.toInt() }
    surf.canvas.drawCircle(16f, 16f, 14.5f, p)
    p.close()
    val img = surf.makeImageSnapshot()
    surf.close()
    val sh = img.makeShader(FilterTileMode.CLAMP, FilterTileMode.CLAMP, FilterMipmap(FilterMode.LINEAR, MipmapMode.LINEAR))
    img.close()
    sh
}

// Единый мягкий радиальный ореол 64×64 (~16 КБ) — без аллокации Shader.makeRadialGradient на каждый ореол в кадре.
private val haloShader: Shader by lazy {
    val surf = Surface.makeRasterN32Premul(64, 64)
    val g = Shader.makeRadialGradient(
        32f, 32f, 31f,
        intArrayOf(0xFFFFFFFF.toInt(), 0x40FFFFFF, 0x00FFFFFF),
        floatArrayOf(0f, 0.5f, 1f),
    )
    val p = Paint().apply { isAntiAlias = true; shader = g }
    surf.canvas.drawCircle(32f, 32f, 31f, p)
    p.close(); g.close()
    val img = surf.makeImageSnapshot()
    surf.close()
    val sh = img.makeShader(FilterTileMode.CLAMP, FilterTileMode.CLAMP, FilterMipmap(FilterMode.LINEAR, MipmapMode.LINEAR))
    img.close()
    sh
}

// Все круглые точки мозга, звёзды и ореолы собираются в один вершинный буфер (DrawVerticesOp с circleShader/haloShader):
// 1 GPU draw call вместо ~3000 CircleOp; передаём 2 треугольника (6 вершин) на квад с indices=null,
// чтобы обойти утечку JNI GetShortArrayElements внутри Skiko _nDrawVertices!
private class QuadBatch {
    var pos = FloatArray(2048 * 12)
    var tex = FloatArray(2048 * 12)
    var col = IntArray(2048 * 6)
    var quads = 0
    fun clear() { quads = 0 }
    private fun ensure(q: Int): Int {
        val pi = q * 12
        if (pi + 12 > pos.size) {
            val cap = max(pos.size * 2, pi + 12)
            pos = pos.copyOf(cap)
            tex = tex.copyOf(cap)
            col = col.copyOf(cap ushr 1)
        }
        return pi
    }
    fun addCircle(cx: Float, cy: Float, radius: Float, argb: Int) {
        val q = quads
        val pi = ensure(q)
        val h = radius * CIRCLE_QUAD_SCALE
        val l = cx - h; val t = cy - h; val r = cx + h; val b = cy + h
        pos[pi] = l;      pos[pi + 1] = t
        pos[pi + 2] = r;  pos[pi + 3] = t
        pos[pi + 4] = r;  pos[pi + 5] = b
        pos[pi + 6] = l;  pos[pi + 7] = t
        pos[pi + 8] = r;  pos[pi + 9] = b
        pos[pi + 10] = l; pos[pi + 11] = b
        tex[pi] = 0f;         tex[pi + 1] = 0f
        tex[pi + 2] = CIRCLE_TEX; tex[pi + 3] = 0f
        tex[pi + 4] = CIRCLE_TEX; tex[pi + 5] = CIRCLE_TEX
        tex[pi + 6] = 0f;         tex[pi + 7] = 0f
        tex[pi + 8] = CIRCLE_TEX; tex[pi + 9] = CIRCLE_TEX
        tex[pi + 10] = 0f;        tex[pi + 11] = CIRCLE_TEX
        val ci = q * 6
        col[ci] = argb;     col[ci + 1] = argb; col[ci + 2] = argb
        col[ci + 3] = argb; col[ci + 4] = argb; col[ci + 5] = argb
        quads = q + 1
    }
    fun addHalo(cx: Float, cy: Float, rad: Float, argb: Int) {
        val q = quads
        val pi = ensure(q)
        val l = cx - rad; val t = cy - rad; val r = cx + rad; val b = cy + rad
        pos[pi] = l;      pos[pi + 1] = t
        pos[pi + 2] = r;  pos[pi + 3] = t
        pos[pi + 4] = r;  pos[pi + 5] = b
        pos[pi + 6] = l;  pos[pi + 7] = t
        pos[pi + 8] = r;  pos[pi + 9] = b
        pos[pi + 10] = l; pos[pi + 11] = b
        tex[pi] = 0f;       tex[pi + 1] = 0f
        tex[pi + 2] = HALO_TEX; tex[pi + 3] = 0f
        tex[pi + 4] = HALO_TEX; tex[pi + 5] = HALO_TEX
        tex[pi + 6] = 0f;       tex[pi + 7] = 0f
        tex[pi + 8] = HALO_TEX; tex[pi + 9] = HALO_TEX
        tex[pi + 10] = 0f;      tex[pi + 11] = HALO_TEX
        val ci = q * 6
        col[ci] = argb;     col[ci + 1] = argb; col[ci + 2] = argb
        col[ci + 3] = argb; col[ci + 4] = argb; col[ci + 5] = argb
        quads = q + 1
    }
    /** Плавный луч звезды от центра к кончику (с затуханием в прозрачность через цвета вершин, UV в белом центре кружка). */
    fun addRay(x0: Float, y0: Float, x1: Float, y1: Float, halfW: Float, cCenter: Int, cTip: Int) {
        val q = quads
        val pi = ensure(q)
        val dx = x1 - x0; val dy = y1 - y0
        val len = hypot(dx, dy)
        if (len < 0.01f) return
        val nx = -dy / len * halfW; val ny = dx / len * halfW
        val ax = x0 + nx; val ay = y0 + ny
        val bx = x1 + nx; val by = y1 + ny
        val cx2 = x1 - nx; val cy2 = y1 - ny
        val dx2 = x0 - nx; val dy2 = y0 - ny
        pos[pi] = ax;      pos[pi + 1] = ay
        pos[pi + 2] = bx;  pos[pi + 3] = by
        pos[pi + 4] = cx2; pos[pi + 5] = cy2
        pos[pi + 6] = ax;  pos[pi + 7] = ay
        pos[pi + 8] = cx2; pos[pi + 9] = cy2
        pos[pi + 10] = dx2; pos[pi + 11] = dy2
        for (i in 0 until 12) tex[pi + i] = CIRCLE_UV_MID
        val ci = q * 6
        col[ci] = cCenter;     col[ci + 1] = cTip; col[ci + 2] = cTip
        col[ci + 3] = cCenter; col[ci + 4] = cTip; col[ci + 5] = cCenter
        quads = q + 1
    }
    fun draw(nc: org.jetbrains.skia.Canvas, p: Paint, sh: Shader = circleShader) {
        val n = quads
        if (n == 0) return
        p.mode = PaintMode.FILL; p.isAntiAlias = false; p.shader = sh; p.color = 0xFFFFFFFF.toInt()
        nc.drawVertices(VertexMode.TRIANGLES, pos.copyOf(n * 12), col.copyOf(n * 6), tex.copyOf(n * 12), null, BlendMode.MODULATE, p)
        p.shader = null
    }
    fun drawTinted(nc: org.jetbrains.skia.Canvas, p: Paint, rgbColor: Int, alphaMul: Float, sh: Shader = circleShader) {
        val n = quads
        if (n == 0) return
        p.mode = PaintMode.FILL; p.isAntiAlias = false; p.shader = sh; p.color = 0xFFFFFFFF.toInt()
        val rgb = rgbColor and 0x00FFFFFF
        val vc = n * 6
        val cSlice = IntArray(vc)
        for (k in 0 until vc) {
            val a = (((col[k] ushr 24) * alphaMul).toInt()).coerceIn(0, 255)
            cSlice[k] = (a shl 24) or rgb
        }
        nc.drawVertices(VertexMode.TRIANGLES, pos.copyOf(n * 12), cSlice, tex.copyOf(n * 12), null, BlendMode.MODULATE, p)
        p.shader = null
    }
}

private val starBatch = QuadBatch()
private val haloBatch = QuadBatch()
private val dotBatch = QuadBatch()
private val edgeU = FloatArray(Net.edges.size)                 // предрасчитанная фаза импульса на ребро (140 вместо ~5000 вычислений)
private val halos = ArrayList<FloatArray>()
private var gridV = FloatArray(0)
private var gridD = FloatArray(0)
private var gridUsed = IntArray(0)
private var gridN = 0
private val paint = Paint().apply { isAntiAlias = false }

private fun fastFloor(x: Float): Int {
    val i = x.toInt()
    return if (x < i) i - 1 else i
}

private fun frac01(x: Float): Float = x - fastFloor(x)

private fun lerpArgb(c0: Int, c1: Int, mix: Float, alpha: Float): Int {
    val k = mix.coerceIn(0f, 1f)
    val a = (alpha.coerceIn(0f, 1f) * 255f + 0.5f).toInt()
    val r0 = (c0 ushr 16) and 0xFF; val g0 = (c0 ushr 8) and 0xFF; val b0 = c0 and 0xFF
    val r1 = (c1 ushr 16) and 0xFF; val g1 = (c1 ushr 8) and 0xFF; val b1 = c1 and 0xFF
    val r = (r0 + (r1 - r0) * k + 0.5f).toInt()
    val g = (g0 + (g1 - g0) * k + 0.5f).toInt()
    val b = (b0 + (b1 - b0) * k + 0.5f).toInt()
    return (a shl 24) or (r shl 16) or (g shl 8) or b
}

private fun withAlphaArgb(rgb: Int, alpha: Float): Int =
    (((alpha.coerceIn(0f, 1f) * 255f + 0.5f).toInt()) shl 24) or (rgb and 0x00FFFFFF)

/**
 * Вынесенный горячий цикл проекции ~3500 точек сети: компактный байткод (< 2 КБ) гарантирует JIT-компиляцию
 * в HotSpot (render() целиком > 8 КБ попадал под HugeMethodLimit и крутился в интерпретаторе!).
 */
private fun rasterizePoints(
    n: Net,
    assemble: Float, coreSwell: Float, coreJit: Float, coreTotalMul: Float, outroMul: Float,
    time: Float, kickAmp: Float, kickFront: Float,
    ca: Float, sa: Float, ct: Float, stt: Float,
    cx: Float, cy: Float, R: Float, cell: Float, GW: Int, GH: Int,
    playing: Boolean, mDir: Float, mHeads: Float, rwFront: Float,
    fronts: List<FloatArray>,
) {
    val chDisp = Choreo.disp; val chUx = Choreo.ux; val chUy = Choreo.uy; val chUz = Choreo.uz
    val chGlow = Choreo.glow
    val scanOn = Choreo.scanOn; val scanS = Choreo.scanS; val scanI = Choreo.scanI
    val sax = Choreo.sax; val say = Choreo.say; val saz = Choreo.saz
    val assembled = assemble >= 1f
    if (assembled) {
        val pc = n.pulseClock
        for (ed in n.edges) edgeU[ed.idx] = frac01(pc + ed.phase)
    }
    val jitterActive = coreJit > 0.0005f
    val sinT = sin(time * 1.3f); val cosT = cos(time * 1.1f)
    val ptCount = n.ptCount
    val ptX = n.ptX; val ptY = n.ptY; val ptZ = n.ptZ
    val ptW = n.ptW; val ptT = n.ptT; val ptR = n.ptR
    val ptJ = n.ptJ; val ptAppear = n.ptAppear
    val ptEdgeIdx = n.ptEdgeIdx; val ptCore = n.ptCore; val ptEdgeOut = n.ptEdgeOut
    val hasEdgeWalk = n.edgeWalkTotal > 0
    val hasFronts = fronts.isNotEmpty()
    val ewCnt = n.edgeWalkCnt; val ewPos = n.edgeWalkPos; val ewDir = n.edgeWalkDir
    val gV = gridV; val gD = gridD; val gUsed = gridUsed
    var gN = gridN
    val invCell = 1f / cell
    val gwM1 = GW - 1; val ghM1 = GH - 1
    val hasKick = kickAmp > 0f
    val hasRewire = rwFront >= 0f
    val dirPos = mDir > 0f
    val headThr = 0.045f * mHeads
    val headV = if (playing) 1.18f else 1.6f
    val walkHeadV = if (playing) 1.38f else 1.75f
    val walkTailK = if (playing) 0.14f else 0.3f
    for (pi in 0 until ptCount) {
        val appearP = ptAppear[pi]
        val age = assemble - appearP
        if (age < 0f) continue
        var x = ptX[pi]; var y = ptY[pi]; var z = ptZ[pi]
        val isCore = ptCore[pi]
        if (isCore) {
            if (jitterActive) {
                val dj = (ptJ[pi] - 3.14f) * 0.31f
                x = x * coreSwell + sinT * dj * coreJit
                y = y * coreSwell - cosT * dj * coreJit
            } else {
                x *= coreSwell; y *= coreSwell
            }
        }
        val eIdx = ptEdgeIdx[pi]
        var dispVal = 0f
        if (eIdx >= 0) {
            dispVal = chDisp[eIdx]
            if (dispVal != 0f) { x += chUx[eIdx] * dispVal; y += chUy[eIdx] * dispVal; z += chUz[eIdx] * dispVal }
        }
        var px0 = x; var py0 = y; var pz0 = z
        if (hasKick) {
            val rr = sqrt(px0 * px0 + py0 * py0 + pz0 * pz0)
            val dd = (rr - kickFront) * 7.142857f
            val f = 1f + kickAmp * exp(-dd * dd)
            px0 *= f; py0 *= f; pz0 *= f
        }
        val x1 = px0 * ca - pz0 * sa
        val z1 = px0 * sa + pz0 * ca
        val y2 = py0 * ct - z1 * stt
        val z2 = py0 * stt + z1 * ct
        val pk = 2.6f / max(0.15f, 2.6f + z2)
        val sx = cx + x1 * R * pk
        val sy = cy + y2 * R * pk

        var v = ptW[pi] * min(1f, 0.35f + age * 22f)
        if (age < 0.018f) v = 1.6f
        if (eIdx >= 0 && assembled) {
            val tVal = ptT[pi]
            val along0 = if (ptEdgeOut[pi]) tVal else 1f - tVal
            val along = if (dirPos) along0 else 1f - along0
            val m = frac01((along - edgeU[eIdx]) * mHeads)
            if (min(m, 1f - m) < headThr && v < headV) v = headV
            if (hasEdgeWalk) {
                val cnt = ewCnt[eIdx]
                if (cnt > 0) {
                    val baseO = eIdx shl 2
                    for (wi in 0 until cnt) {
                        val d = (ewPos[baseO + wi] - tVal) * ewDir[baseO + wi]
                        if (d >= -0.03f && d < 0.04f) {
                            if (v < walkHeadV) v = walkHeadV
                            if (!playing && d > -0.005f && d < 0.012f) halos += floatArrayOf(sx, sy, cell * 4.2f, 1f)
                        } else if (d >= 0.04f && d < 0.22f) {
                            val tv = 1.0f + walkTailK * (1f - (d - 0.04f) * 5.5555553f)
                            if (v < tv) v = tv
                        }
                    }
                }
            }
            if (dispVal > 0.04f) v *= 0.8f
            val gl = chGlow[eIdx]
            if (gl > 0.02f) { val gv = 1.35f + 0.65f * gl; if (v < gv) v = gv }
            if (scanOn) {
                val dd = scanS - (ptX[pi] * sax + ptY[pi] * say + ptZ[pi] * saz)
                if (abs(dd) < 0.06f) { val sv = 1.4f + 0.35f * scanI; if (v < sv) v = sv }
                else if (dd >= 0.06f && dd <= 0.4f) { val sv = 1f + 0.4f * scanI * (1f - (dd - 0.06f) * 2.9411764f); if (v < sv) v = sv }
            }
        }
        if (isCore) v *= coreTotalMul
        if (outroMul != 1f) v *= outroMul
        if (hasRewire) {
            if (appearP > rwFront) v *= 0.45f
            else if (rwFront - appearP < 0.03f && v < 1.6f) v = 1.6f
        }
        if (hasFronts) {
            val pr = ptR[pi]
            for (fi in fronts.indices) {
                val fr = fronts[fi]
                if (abs(pr - fr[0]) < 0.045f) { val fv = 1.45f + 0.3f * fr[1]; if (v < fv) v = fv }
            }
        }
        val gx = fastFloor(sx * invCell)
        val gy = fastFloor(sy * invCell)
        if (gx >= -1 && gy >= -1 && gx < gwM1 && gy < ghM1) {
            val gk = (gy + 1) * GW + gx + 1
            val o = gV[gk]
            if (o == 0f) gUsed[gN++] = gk
            if (o < v) { gV[gk] = v; gD[gk] = z2 }
        }
    }
    gridN = gN
}

/** Вынесенная сборка вершинного буфера клеток мозга (компактный байткод -> мгновенная JIT-компиляция). */
private fun buildDotBatch(
    n: Net, GW: Int, GH: Int, cell: Float,
    off: Float, offHot: Float, halfDot: Float, halfHot: Float,
    baseRgb: Int, hiRgb: Int, dimEf: Float, glitch: Float,
) {
    dotBatch.clear()
    val gV = gridV; val gD = gridD; val gUsed = gridUsed; val cnt = gridN
    val hasGlitch = glitch > 0f
    val hotCol = lerpArgb(baseRgb, hiRgb, 0.95f, 1f)
    for (i in 0 until cnt) {
        val k = gUsed[i]; val v = gV[k]; val depth = gD[k]
        val near = (0.5f - depth * 0.55f).coerceIn(0f, 1f)
        val hot = v > 1.3f
        val isLine = v >= 0.95f && !hot
        var gx = (k % GW) - 1; val gy = (k / GW) - 1
        if (hasGlitch) for (q in 0..2) {
            val row = (n.glitchRows[q] * GH).toInt()
            if (gy in row until row + 3 + q * 2) gx += (n.glitchShift[q] * glitch).roundToInt()
        }
        if (v >= 1.7f) {
            dotBatch.addCircle(gx * cell + offHot, gy * cell + offHot, halfHot, hotCol)
            continue
        }
        val mix = if (hot) 0.9f else near * (if (isLine) 0.6f else 0.4f)
        val alpha = max(0.12f, min(1f, (0.25f + near * 0.75f) * min(1f, v) * (if (isLine) 1.15f else 1f)))
        val bright = if (hot) 0.55f + 0.45f * dimEf else dimEf
        dotBatch.addCircle(gx * cell + off, gy * cell + off, halfDot, lerpArgb(baseRgb, hiRgb, mix, alpha * bright))
    }
}

/** Вынесенная сборка и отрисовка звёздного поля и ореолов (компактный байткод -> JIT). */
private fun drawStarsAndHalos(
    nc: org.jetbrains.skia.Canvas, n: Net,
    motion: Boolean, aliveT: Float, time: Float, dimEf: Float,
    w: Float, h: Float, density: Float, baseRgb: Int, txtRgb: Int, base: Color, hiCol: Color,
) {
    val since = if (!motion) 99f else aliveT
    if (since > 0f) {
        starBatch.clear()
        val drift = n.starDrift
        for (st in n.stars) {
            val vis = smooth((since - st.appear * 0.2f) / (Net.ALIVE_S * 0.8f))
            if (vis <= 0f) continue
            val a = vis * st.base * (0.55f + 0.45f * sin(time * st.tw + st.ph)) * dimEf
            if (a <= 0.03f) continue
            val x = frac01(st.x - drift) * w; val y = st.y * h
            val r = max(0.75f, st.r * density)
            val rgb = if (st.tint) baseRgb else txtRgb
            starBatch.addCircle(x, y, r, withAlphaArgb(rgb, a))
            if (st.spark) {
                val L = r * 5.2f
                val halfW = max(0.5f, r * 0.28f)
                val cMid = withAlphaArgb(rgb, (a * 0.55f).coerceAtMost(1f))
                val cTip = rgb and 0x00FFFFFF
                starBatch.addRay(x, y, x - L, y, halfW, cMid, cTip)
                starBatch.addRay(x, y, x + L, y, halfW, cMid, cTip)
                starBatch.addRay(x, y, x, y - L, halfW, cMid, cTip)
                starBatch.addRay(x, y, x, y + L, halfW, cMid, cTip)
            }
        }
        starBatch.draw(nc, paint, circleShader)
    }
    if (halos.isNotEmpty()) {
        haloBatch.clear()
        val hcRgb = lerpC(base, hiCol, 0.6f).toArgb()
        for (hl in halos) {
            val rad = hl[2] * 0.5f; val a = (0.22f * hl[3]).coerceIn(0f, 1f)
            if (rad < 1f || a < 0.01f) continue
            haloBatch.addHalo(hl[0], hl[1], rad, withAlphaArgb(hcRgb, a))
        }
        haloBatch.draw(nc, paint, haloShader)
        halos.clear()
    }
}

private fun cellHash(x: Float, y: Float): Float { val v = sin(x * 127.1 + y * 311.7) * 43758.5453; return (v - floor(v)).toFloat() }
private fun smooth(t: Float): Float { val v = t.coerceIn(0f, 1f); return v * v * (3 - 2 * v) }
private fun ease(t: Float): Float = 1 - (1 - t.coerceIn(0f, 1f)).pow(3)
private fun easeInOut(t: Float): Float { val v = t.coerceIn(0f, 1f); return if (v < 0.5f) 4f * v * v * v else 1f - (-2f * v + 2f).pow(3) / 2f }

private fun DrawScope.render(p: Palette, center: Offset, scaleK: Float, light: Float, textBottomInset: Float, textScale: Float, saySide: Boolean = false, calmCamera: Boolean = false, immersionHost: Boolean = false) {
    val n = Net
    val now = System.currentTimeMillis()
    val dt = if (n.last == 0L) 0.016f else ((now - n.last) / 1000f).coerceIn(0f, 0.1f)
    n.last = now
    val motion = Look.motion

    while (true) {
        when (val e = BrainBus.events.poll() ?: break) {
            is BrainBus.Wave -> { n.wave(e.strength); n.activeAt = now }
            is BrainBus.Say -> n.pendingSay = e.text
            is BrainBus.Flash -> { n.flashColor(e.color, 900f); n.wave(0.8f); n.activeAt = now }
            is BrainBus.React -> n.react(e.kind, p)
            BrainBus.Tick -> { n.poke(); n.activeAt = now }
            BrainBus.Typed -> {
                n.typedAt = now; n.activeAt = now
                if (now - n.lastListenAt >= 70 && n.listens.size <= 10) { n.lastListenAt = now; n.listens += Net.Listen(now, x = null) }
            }
            BrainBus.Heart -> { n.heartAt = now; n.heartBurst = false; n.flashColor(p.acc, 700f); n.activeAt = now }
            BrainBus.Absorb -> Ripples.last?.let { (o, at) ->
                if (now - at < 1500 && motion) n.absorb = Net.Absorb(now, o.x - n.origin.x, o.y - n.origin.y)
            }
        }
    }

    val status = Player.status.value
    val playing = status == Status.PLAYING
    val loading = status == Status.OPENING || status == Status.BUFFERING
    if (status != n.lastStatus) {
        if (status == Status.ERROR) { n.errorAt = now; n.react("error", p) }
        // пауза — только лёгкое сжатие и затухание (restK, ease in-out), вращение плавно гаснет там, где было; никаких доворотов и возвратов.
        // пуск — волна, сжатие и яркость возвращаются
        if (status == Status.PLAYING && n.lastStatus == Status.PAUSED && motion) { n.wave(1f); n.poke() }
        n.lastStatus = status
    }
    val trackId = Player.current.value?.mediaId
    if (trackId != n.lastTrack) {
        val hadTrack = n.lastTrack != null
        n.lastTrack = trackId; n.lastTimeAt = 0L
        n.scrubAt = 0L; n.scrubDir = 0f          // скачок времени от смены трека — не «перемотка»
        n.dropKickAt = 0L
        n.lastDropSeq = Pulse.dropSeq
        Net.spin.reset()
        Choreo.reset()
        if (hadTrack && motion) { n.rewireAt = now; n.rewireFront = 0f; n.spin.kick(0.10f) }
    }
    val tNow = Player.time.value
    if (playing && n.wasPlaying && n.lastTimeAt > 0) {                 // перемотка: время прыгнуло — мозг прокручивается в ту же сторону
        val jump = tNow - (n.lastTime + (now - n.lastTimeAt))
        if (abs(jump) > 2500) { n.scrubAt = now; n.scrubDir = if (jump > 0) 1f else -1f }
    }
    if (tNow != n.lastTime || !playing) { n.lastTime = tNow; n.lastTimeAt = now }
    n.wasPlaying = playing
    // покой: прогресс 0..1 по времени, ease считается разом; он же гасит аудио-вклады в масштаб (ниже по fade)
    val restTarget = if (!playing && !loading && n.grab == null && n.absorb == null && status != Status.ERROR && now - n.errorAt > 1500) 1f else 0f
    val restDur = if (restTarget > n.restP) 1.1f else 0.8f
    n.restP += (restTarget - n.restP).coerceIn(-dt / restDur, dt / restDur)
    val restK = easeInOut(n.restP)
    // на паузе значения Pulse замирают (Vibe держит их до смены трека) — гасим их тем же ease покоя, а не обнуляем за кадр:
    // иначе вклады в масштаб (дроп, tension, тихая часть, финал) исчезают мгновенно и мозг дёргается к исходному размеру
    val fade = 1f - restK
    val bands = Pulse.bands
    val bass = if (playing) Pulse.bass else 0f
    val level = if (playing) Pulse.level else 0f
    // фазы структуры трека (BeatStructure): дроп — наибольший из карты и трекера
    val stD = if (playing && motion) Pulse.stDrop else 0f
    val drop = if (motion) max(Pulse.drop, stD) * fade else 0f
    val treble = if (playing) Pulse.treble else 0f
// бочка — панч сети, малый/хэт — хроматический сдвиг и глитч, бас разбухает ядро, дроп — взрыв и тряска
    val punch = if (motion) Pulse.punch(now) * (1 + 0.8f * drop) * fade else 0f
    // ударная волна от центра — редко: только сильная бочка и не чаще раза в ~1,3 с (раньше била на каждую бочку и надоедала)
    if (playing && motion && Pulse.kickAt != n.lastKickSeen) {
        n.lastKickSeen = Pulse.kickAt
        if (Pulse.kickPower >= 0.78f && Pulse.kickAt - n.shockAt > 1300L) { n.shockAt = Pulse.kickAt; n.shockPower = Pulse.kickPower }
    }
    val kickT = (now - n.shockAt) / 1000f
    val kickFront = kickT / 0.32f * 1.4f
    val energy = if (playing) Pulse.energy.coerceIn(0f, 1f) else 0f
    val tension = if (motion) max(Pulse.tension, Pulse.stTension) * fade else 0f
    val inhale = if (motion) Pulse.stInhale * fade else 0f
    val kickAmp = if (playing && motion && kickT in 0f..0.45f) n.shockPower * (0.04f + 0.08f * energy + 0.15f * drop) * (1 - kickT / 0.45f) else 0f
// дроп — взрыв, толчок через губернатор и однократный кувырок наклона (с защитой от двойного срабатывания)
    val dropHit = (Pulse.dropSeq != n.lastDropSeq || (Pulse.dropAt != n.lastDropAt && now - Pulse.dropAt < 400)) && now - n.dropKickAt > 400
    if (playing && motion && dropHit) {
        n.lastDropSeq = Pulse.dropSeq
        n.lastDropAt = Pulse.dropAt; n.dropKickAt = now
        n.spin.kick(0.18f); n.wave(1.5f)                                     // волна от ядра на максимальной амплитуде
        if (n.sparks.size < (if (immersionHost) 48 else 200)) repeat(if (immersionHost) 12 else 24) { // искры по всей сети
            val i = (Math.random() * n.nodes.size).toInt()
            n.nodes[i].fireAt = now
            n.sparks += Net.Spark(n.nodeWin[i * 2] - n.origin.x, n.nodeWin[i * 2 + 1] - n.origin.y,
                ((Math.random() - 0.5) * 500 * density).toFloat(), ((Math.random() - 0.5) * 500 * density).toFloat(), now, 0.5f + (Math.random() * 0.4f).toFloat())
        }
    }
    val secE = Pulse.sectionEnergy               // на паузе замирает — вклад тихой части не исчезает скачком
    // BREAKDOWN: провал и по карте (тихая часть), и по трекеру структуры — берём сильнейший
    val calm = max(((0.5f - secE) / 0.3f).coerceIn(0f, 1f), Pulse.stCalm * fade)
    val antic = if (motion) Pulse.antic * fade else 0f
    val outro = if (motion) Pulse.outro * fade else 0f
    if (playing && motion && Pulse.sectionAt != n.lastSectionAt && now - Pulse.sectionAt < 600) {
        n.lastSectionAt = Pulse.sectionAt
        n.yawDir = if (Math.random() < 0.5) -1f else 1f
        n.yawTo += n.yawDir * (PI.toFloat() / 2) * (0.7f + 0.6f * secE)        // четверть оборота: громкая часть — размашистее
        n.tiltTo = ((Math.random() - 0.5) * 0.5).toFloat() + (if (secE > 0.7f) 0.12f else -0.05f)
        n.wave(0.6f + 0.6f * secE); n.activeAt = now
    }
    if (playing && motion && Pulse.phraseAt != n.lastPhraseAt && now - Pulse.phraseAt < 400) {
        n.lastPhraseAt = Pulse.phraseAt
        n.yawTo += n.yawDir * 0.35f * (0.5f + secE)
        n.tiltTo += ((Math.random() - 0.5) * 0.16).toFloat()
        n.tiltTo = n.tiltTo.coerceIn(-0.3f, 0.35f)
    }
    if (playing && motion && Pulse.downAt != n.lastDownAt && now - Pulse.downAt < 300) {
        n.lastDownAt = Pulse.downAt
        n.yawTo += n.yawDir * 0.05f * (0.3f + energy + drop) * (1 - calm * 0.7f)
    }
    // поза догоняет цель мягко: поворот ~0,6 с, наклон ~1 с; тихая часть — ещё плавнее
    // покой: на паузе доворот к цели затухает вместе с вращением, мозг замирает, а не «доезжает» остаток
    n.yaw += (n.yawTo - n.yaw) * min(1f, dt * (3.2f - 1.4f * calm) * (1f - restK))
    // yaw/yawTo копят повороты всех секций/фраз/долей и раньше росли без предела (десятки рад после пачки треков).
    // Сворачиваем оба на одно и то же целое число оборотов: картинка и разность yawTo−yaw не меняются.
    run {
        val twoPi = 2f * PI.toFloat()
        val turns = floor(n.yaw / twoPi) * twoPi
        if (turns != 0f) { n.yaw -= turns; n.yawTo -= turns }
    }
    n.tiltOff += (n.tiltTo - n.tiltOff) * min(1f, dt * 1.6f * (1f - restK))      // на паузе наклон не доезжает к цели — замирает
    val bangT = (now - n.dropKickAt) / 1000f
    val bang = if (n.dropKickAt > 0 && bangT in 0f..2.5f && motion) 0.75f * exp(-bangT * 3.2f) * cos(bangT * 10f) else 0f
    val bangFlash = if (n.dropKickAt > 0 && bangT in 0f..1f && motion) exp(-bangT * 4f) else 0f
    // кувырок на дропе: вместо резкого переворота на 180° (глаз терял грани) — собранный наклон и плавный возврат
    val dropT = ((now - n.dropKickAt).coerceAtLeast(0L)) / 1000f
    val flip = if (n.dropKickAt > 0L && dropT < 2.0f)
        0.38f * (if (dropT < 0.55f) ease(dropT / 0.55f) else 1f - smooth((dropT - 0.55f) / 1.45f))
    else 0f
    // глитч и непрерывный фонтан пыли на дропе убраны: на плотных треках они превращали фигуру в шум (остаётся один короткий залп на сам удар дропа)

    val target: Net.Mood = when {
        n.absorb != null -> Net.MOODS.getValue("absorbing")
        now < n.thinkUntil -> Net.MOODS.getValue("thinking")
        status == Status.ERROR || now - n.errorAt < 1500 -> Net.MOODS.getValue("error")
        loading -> Net.MOODS.getValue("thinking")
        // нарастание (по карте трека): сеть «заряжается» — импульсы бегут к ядру, вращение ускоряется, ядро разгорается
        playing -> Net.Mood((1.0f + energy * 0.55f + drop * 0.85f + tension * 0.9f) * (1 - 0.45f * calm) * (1 - 0.6f * antic) * (1 - 0.7f * outro),
            (0.22f + energy * 0.18f + drop * 0.25f) * (1 - 0.4f * calm),
            1f, if (tension > 0.25f) -1f else 1f, 1.1f + bass * 0.5f + drop * 0.45f + tension * 0.45f, 0f, 0f, 1f)
        now - n.typedAt < 1400 -> Net.MOODS.getValue("listening")
        status == Status.PAUSED -> Net.MOODS.getValue("paused")
        else -> Net.MOODS.getValue("idle")
    }
    if (target.tint > 0) n.tintColor = p.critical
    val tk = min(1f, dt * 3)
    val tv = floatArrayOf(target.spin, target.pulse, target.heads, target.dir, target.core, target.blink, target.tint, target.walk)
    for (i in 0..7) if (i == 2 || i == 3) n.mood[i] = tv[i] else n.mood[i] += (tv[i] - n.mood[i]) * tk
    val mSpin = n.mood[0]; val mPulse = n.mood[1]; val mHeads = n.mood[2]; val mDir = n.mood[3]
    val mCore = n.mood[4]; val mBlink = n.mood[5]; val mTint = n.mood[6]; val mWalk = n.mood[7]
    n.pulseClock += dt * mPulse
    n.blinkClock += dt * 0.9f

    n.clearEdgeWalk()
    if (mWalk < 0.3f || !motion) n.walkers.clear() else {
        val count: Int; val speed: Float
        when {
            now < n.thinkUntil || loading -> { count = 28; speed = 3.4f }
            playing -> {
                // во время музыки — минимум фоновых «огоньков» (3–6 шт), чтобы не перебивать ритм граней и рёбер
                count = ((2 + energy * 3 + drop * 2) * (1 - 0.5f * calm) * (1 - 0.8f * outro)).toInt().coerceIn(2, 6)
                speed = (1.35f + energy * 0.45f + drop * 0.5f) * (1 - 0.3f * calm)
            }
            else -> { count = 4; speed = 1.9f }
        }
        while (n.walkers.size > count) n.walkers.removeAt(n.walkers.lastIndex)
        while (n.walkers.size < count) {
            val from = if (n.spawnFrom.isNotEmpty()) n.spawnFrom[n.walkers.size % n.spawnFrom.size] else (Math.random() * n.nodes.size).toInt()
            val opts = n.adj[from]
            if (opts.isEmpty()) continue
            val o = opts[(Math.random() * opts.size).toInt()]
            n.walkers += Net.Walker(from, o.to, o.e, o.len, if (n.spawnFrom.isNotEmpty()) 0f else (Math.random() * 0.5).toFloat())
            if (n.spawnFrom.isNotEmpty()) n.nodes[from].fireAt = now
        }
        n.spawnFrom = emptyList()
        for (w in n.walkers) {
            w.t += dt * speed / max(0.15f, w.len)
            if (w.t >= 1) {
                if (!playing) n.nodes[w.to].fireAt = now   // во время музыки вершины вспыхивают только от реальных событий хореографии
                val opts = n.adj[w.to].filter { it.to != w.from }.ifEmpty { n.adj[w.to] }
                val o = opts[(Math.random() * opts.size).toInt()]
                w.from = w.to; w.to = o.to; w.e = o.e; w.len = o.len; w.t = 0f
            }
            val pos = if (w.e.a == w.from) w.t else 1 - w.t
            n.addEdgeWalk(w.e.idx, pos, if (w.e.a == w.from) 1f else -1f)
        }
    }

    val asleep = !playing && !loading && n.absorb == null && now - n.activeAt > Net.SLEEP_AFTER
    n.sleep += ((if (asleep) 1f else 0f) - n.sleep) * min(1f, dt * (if (asleep) 0.35f else 4f))
    val dimTarget = (if (n.absorb != null) 0.9f else 1f) * (1 - 0.5f * n.sleep) * (1f - 0.3f * restK)     // пауза — слегка тухнет
    n.dim += (dimTarget - n.dim) * min(1f, dt * 2.5f)
    val aliveT = (now - n.startAt - (Net.ASSEMBLE_MS - Net.ALIVE_LEAD_MS)) / 1000f
    val live = if (!motion) 1f else smooth(aliveT / Net.ALIVE_S)
    val kt = (aliveT - Net.KICK_DELAY) / Net.KICK_TAU
    val kick = if (!motion || kt <= 0 || kt > 12) 0f else Net.KICK * kt * exp(1 - kt)
    val pk = (now - n.pokeAt) / 500f
    val poke = if (!motion || pk < 0 || pk > 1) 0f else 3 * sin(PI.toFloat() * pk)
    val sq = n.squeeze
    val sqAge = (now - n.squeezeAt).toFloat()
    val frozen = if (sq != null && sq[3] > 0 && sqAge < sq[3]) 0f else 1f
    val scrubK = (1 - (now - n.scrubAt) / 700f).coerceIn(0f, 1f)
    val rewireK = (1 - (now - n.rewireAt) / 900f).coerceIn(0f, 1f)
// вращение — только через губернатор: потолок 0.35 рад/с, толчки через kick(), «вдох» замирает
    if (motion) {
        val omega = Net.spin.step(dt, playing, bass, calm, tension) * frozen * (1f - 0.8f * n.sleep) * (1f - restK) * (1f - 0.9f * inhale)
        n.lastGovernorOmega = omega
        val dAngle = omega * dt + n.scrubDir * 3f * scrubK * scrubK * dt
        n.angle += dAngle
        n.starDrift = (n.starDrift + dAngle * 0.012f) % 1f
        if (abs(n.angle) > 2 * PI.toFloat()) n.angle %= (2 * PI.toFloat())      // угол не должен расти бесконечно
    }

    // хореография граней/рёбер (BrainChoreo.kt): грани и скан-линия, затишье перед дропом — пачки рёбер расходятся, на дропе защёлкиваются
    // ребра фигуры отцепляются только перед настоящим дропом из карты трека: эвристика по энергии (BeatStructure) на струнных и
    // тихих треках ловила «нарастания» на ровном месте, и рёбра дёргались туда-сюда
    val choreoTension = if (Pulse.mapActive) Pulse.tension * fade else 0f
    Choreo.update(now, dt, playing && motion, energy, choreoTension, calm, outro, bass, n.dropKickAt, secE)

    val w = size.width; val h = size.height
    val cell = max(2f, (Net.CELL * density).roundToInt().toFloat())
    n.cellPx = cell
    val zt = (aliveT / Net.ALIVE_S).coerceIn(0f, 1f)
    val zoom = if (!motion) 1f else 1 + Net.ZOOM_IN * (1 - zt).pow(3)
    val sqk = if (sq == null) 1f else sqAge / sq[1]
    if (sq != null && sqk >= 1) n.squeeze = null
    val shrinkK = if (sq != null && sqk < 1) sq[2] * (if (sqk < 0.18f) smooth(sqk / 0.18f) else 1 - smooth((sqk - 0.18f) / 0.82f)) else 0f
    val time = (now % 10_000_000L) / 1000f
    val g = n.grab
    val leanOn = g != null && g.active && g.releasedAt == 0L
    val imm = if (immersionHost) Immersion.depth else 0f
    val immEase = smooth(imm)
    val stage = if (immersionHost) Immersion.stageRect else null
    val baseCx: Float; val baseCy: Float; val hostScaleK: Float
    if (immersionHost && stage != null && stage.width > 10f && stage.height > 10f) {
        // В режиме 4-й стены центр и масштаб плавно перетекают из Stage на всё окно;
        // при наличии текста мозг держится строго в левой половине (< 48% ширины), оставляя чистый коридор под титры справа
        val stCx = stage.left + stage.width * 0.5f
        val stCy = stage.top + stage.height * 0.45f
        val L = Immersion.layoutLeft
        val fullCx = w * (0.50f - 0.25f * L)
        val fullCy = h * 0.48f
        baseCx = stCx + (fullCx - stCx) * immEase
        baseCy = stCy + (fullCy - stCy) * immEase
        val stPlayScale = if (stage.width > stage.height * 1.2f) 1.3f else 1.15f
        val stBaseR = min(stage.width, stage.height * 0.92f)
        val fullBaseR = max(1f, min(w, h * 0.92f))
        val matchedScale = (stBaseR / fullBaseR) * stPlayScale
        val maxLeftScale = (w * 0.195f) / max(1f, fullBaseR * 0.36f)
        val targetFullScale = 1.12f + (min(0.90f, maxLeftScale) - 1.12f) * L
        hostScaleK = matchedScale + (targetFullScale - matchedScale) * immEase
        Immersion.brainCenter = Offset(baseCx, baseCy)
    } else {
        baseCx = w * center.x; baseCy = h * center.y; hostScaleK = scaleK
    }
    val leanK = 1f - exp(-dt * 7.6f)                                         // одинаковая плавность на 60 и 120 Гц
    val leanCap = 34f * density
    val targetLeanX = if (leanOn) ((g!!.x - n.origin.x - baseCx) * 0.06f).coerceIn(-leanCap, leanCap) else 0f
    val targetLeanY = if (leanOn) ((g!!.y - n.origin.y - baseCy) * 0.06f).coerceIn(-leanCap, leanCap) else 0f
    n.leanX += (targetLeanX - n.leanX) * leanK
    n.leanY += (targetLeanY - n.leanY) * leanK
    // тряска — только при взрыве дропа и плавная; в режиме погружения камера спокойная без толчков
    val shake = if (calmCamera) 0f else bangFlash * 12f * density
    // мини-окно: пока жив текст смены трека — мозг объезжает влево, освобождая правую половину; подобрал — возвращается
    val sayOn = n.say != null || n.pendingSay != null
    n.sayShift += ((if (sayOn && saySide) 1f else 0f) - n.sayShift) * min(1f, dt * 3.5f)
    val cx = baseCx - smooth(n.sayShift) * min(baseCx, w - baseCx) * 0.52f + n.leanX + sin(time * 70f) * shake; val cy = baseCy + n.leanY + cos(time * 90f) * shake
    n.lastCx = cx; n.lastCy = cy
    // масштаб: пульс бита ≤3%, дроп — пружина 1.0→1.06→1.0, BREAKDOWN до 95%, «вдох» −4%
    val immScale = 1f + 0.08f * immEase * (0.35f + 0.65f * drop)
    val R = min(w, h * 0.92f) * 0.36f * hostScaleK * immScale * zoom * (1 - shrinkK) * (1f - 0.05f * restK) * (1 + punch * (0.02f + 0.01f * energy) + drop * 0.06f + max(0f, bang) * 0.08f - tension * 0.12f
        - antic * 0.06f - outro * 0.1f - 0.05f * calm - 0.04f * inhale)
    while (n.waves.isNotEmpty() && now - n.waves.first().first > Net.WAVE_MS) n.waves.removeFirst()
    val fronts = n.waves.map { (at, s) -> floatArrayOf(max(0f, (now - at).toFloat()) / Net.WAVE_MS * 1.35f, s * (1f - 0.5f * calm)) }
    val assemble = if (!motion) 1f else min(1f, (now - n.startAt) / Net.ASSEMBLE_MS)
    val yaw = n.angle + n.yaw
    val tilt = 0.32f + sin(time * 0.21f) * 0.08f * live + flip + n.tiltOff
    val roll = 0f
    val ca = cos(yaw); val sa = sin(yaw)
    val ct = cos(tilt); val stt = sin(tilt)
    val cr = cos(roll); val sr = sin(roll)
    if (Net.debugSpin) {
        val yawTotal = yaw + roll
        val dYaw = if (n.lastYawAt > 0) (yawTotal - n.lastYaw) / max(1, now - n.lastYawAt) * 1000f else 0f
        n.lastYaw = yawTotal; n.lastYawAt = now
        if (now - n.lastSpinLog > 500) {
            n.lastSpinLog = now
            val pos = melos.player.Player.positionMs()
            melos.host.Log.i("Spin",
                "трек=${(trackId ?: "-").takeLast(8)} pos=${pos / 1000}с dt=${"%.3f".format(dt)} omega=${"%.3f".format(n.lastGovernorOmega)} " +
                    "реал=${"%.2f".format(dYaw)} yaw=${"%.2f".format(n.yaw)} flip=${"%.2f".format(flip)} tilt=${"%.2f".format(n.tiltOff)} " +
                    "bass=${"%.2f".format(bass)} level=${"%.2f".format(level)} calm=${"%.2f".format(calm)} tens=${"%.2f".format(tension)} " +
                    "фаза=${Pulse.stPhase} restK=${"%.2f".format(restK)} стат=${melos.player.Player.status.value} мозга=${Net.brainInstances} пульс=${Net.pulseDrivers}")
        }
    }

    val GW = ceil(w / cell).toInt() + 2; val GH = ceil(h / cell).toInt() + 2; val gsize = GW * GH
    if (gridV.size < gsize) { gridV = FloatArray(gsize); gridD = FloatArray(gsize); gridUsed = IntArray(gsize); gridN = 0 }
    for (i in 0 until gridN) gridV[gridUsed[i]] = 0f
    gridN = 0
    fun put(gx: Int, gy: Int, v: Float, depth: Float) {
        if (gx < -1 || gy < -1 || gx >= GW - 1 || gy >= GH - 1) return
        val k = (gy + 1) * GW + gx + 1
        val o = gridV[k]
        if (o == 0f) gridUsed[gridN++] = k
        if (o < v) { gridV[k] = v; gridD[k] = depth }
    }
    fun putPx(x: Float, y: Float, v: Float, depth: Float) = put(floor(x / cell).toInt(), floor(y / cell).toInt(), v, depth)
    var qx = 0f; var qy = 0f; var qd = 0f; var qk = 0f
    fun project(x0: Float, y0: Float, z0: Float) {
        var x = x0; var y = y0; var z = z0
        if (kickAmp > 0f) {
            val r = sqrt(x * x + y * y + z * z); val d = (r - kickFront) / 0.14f
            val f = 1 + kickAmp * exp(-d * d); x *= f; y *= f; z *= f
        }
        val x1 = x * ca - z * sa; val z1 = x * sa + z * ca
        val y2 = y * ct - z1 * stt; val z2 = y * stt + z1 * ct
        val xr: Float; val yr: Float
        if (sr != 0f) { xr = x1 * cr - y2 * sr; yr = x1 * sr + y2 * cr } else { xr = x1; yr = y2 }
        val k = 2.6f / max(0.15f, 2.6f + z2)
        qx = cx + xr * R * k; qy = cy + yr * R * k; qd = z2; qk = k
    }
    fun nearest(bx: Float, by: Float, take: Int): List<Int> =
        n.nodes.indices.sortedBy { i -> project(n.nodes[i].x, n.nodes[i].y, n.nodes[i].z); hypot(qx - bx, qy - by) }.take(take)

    val rwFront = if (n.rewireAt > 0 && now - n.rewireAt < 900) (now - n.rewireAt) / 900f * 1.05f else -1f
    val prevFront = n.rewireFront; if (rwFront >= 0) n.rewireFront = rwFront
    val chDisp = Choreo.disp; val chUx = Choreo.ux; val chUy = Choreo.uy; val chUz = Choreo.uz
    // инварианты кадра для точек ядра (считаем 1 раз вместо ~900 раз на кадр)
    val coreJit = 0.008f * live * (1 + bass * 0.9f + drop * 0.9f)
    val coreSwell = 1 + bass * 0.22f + punch * 0.12f
    val coreAbsorb = n.absorb?.let { val f = (now - it.start) / Net.ABSORB_MS; f > Net.GROW_F && f < Net.PULL_F } == true
    val coreMoodMul = 0.75f + 0.25f * mCore * (1 + 0.25f * sin(time * 3.2f) * max(0f, mCore - 1.2f))
    val coreBpmMul = if (playing && Pulse.bpm > 0f) {
        val breath = if (calm > 0.5f) 0.5 else 1.0
        val ph = (now.toDouble() / 60_000.0 * Pulse.bpm * breath * 2.0 * PI) % (2.0 * PI)
        0.88f + 0.24f * (0.5f + 0.5f * sin(ph).toFloat())
    } else 1f
    val coreSleepMul = if (n.sleep > 0) 1 - 0.35f * n.sleep * (0.5f + 0.5f * sin(time * 0.9f)) else 1f
    val coreTotalMul = (if (coreAbsorb) 1.25f else 1f) * coreMoodMul * coreBpmMul * coreSleepMul
    val outroMul = if (outro > 0f) 1 - 0.35f * outro else 1f
    rasterizePoints(
        n, assemble, coreSwell, coreJit, coreTotalMul, outroMul,
        time, kickAmp, kickFront, ca, sa, ct, stt, cx, cy, R, cell, GW, GH,
        playing, mDir, mHeads, rwFront, fronts,
    )

    // подсвеченные грани: редкие мерцающие точки внутри — грань читается яркой плоскостью, а не только рёбрами
    for (fx in Choreo.faceFx) {
        val env = fx.env
        if (env < 0.05f || assemble < 1f) continue
        val fl = fx.f.fill
        var j = 0
        while (j + 2 < fl.size) {
            project(fl[j], fl[j + 1], fl[j + 2])
            val tw = 0.6f + 0.4f * sin(time * 9f + j * 0.37f)
            put(floor(qx / cell).toInt(), floor(qy / cell).toInt(), 0.5f + 1.0f * env * tw, qd)
            j += 3
        }
    }

    // узлы-сгустки: набираются по пикселю, дышат своей полосой спектра, синапс — вспышка с ореолом
    for (nd in n.nodes) {
        project(nd.x, nd.y, nd.z)
        n.nodeWin[nd.idx * 2] = n.origin.x + qx; n.nodeWin[nd.idx * 2 + 1] = n.origin.y + qy
        val grow = if (!motion) 1f else (now - n.startAt - nd.appear * Net.ASSEMBLE_MS) / Net.NODE_GROW_MS
        if (grow <= 0) continue
        val px = qx; val py = qy; val pd = qd; val pkk = qk
        val fr = if (nd.fireAt > 0) (now - nd.fireAt) / 320f else 9f
        val band = if (playing) bands[nd.band] else 0f
        val r = (nd.size * 0.62f + sin(time * 1.6f + nd.beat) * 0.2f + (if (fr in 0f..1f) 0.5f * (1 - fr) else 0f) + band * (0.3f + 0.7f * drop) + Choreo.nodeGlow[nd.idx] * 0.45f) * pkk
        val g0x = floor(px / cell).toInt(); val g0y = floor(py / cell).toInt(); val ri = ceil(r).toInt()
        var nodeV = 1.05f
        if (rwFront >= 0) { if (nd.appear > rwFront) nodeV = 0.6f; if (nd.appear in prevFront..rwFront) nd.fireAt = now }
        if (mBlink > 0.05f) { val b = (n.blinkClock - nd.order) % 1; if ((b + 1) % 1 < 0.07f) nodeV = 1.05f + 0.6f * mBlink }
        if (fr >= 0 && fr < 1) {
            nodeV = max(nodeV, if (fr < 0.45f) 1.75f else 1.75f - 0.6f * (fr - 0.45f) / 0.55f)
            halos += floatArrayOf(px, py, cell * (5 + nd.size * 2) * pkk, 1.2f * (1 - fr))
        }
        val cg = Choreo.nodeGlow[nd.idx]
        if (cg > 0.05f) { nodeV = max(nodeV, 1.05f + 0.7f * cg); if (cg > 0.3f) halos += floatArrayOf(px, py, cell * (4 + nd.size * 2) * pkk, 0.9f * cg) }
        val pkn = (now - n.pokeAt) / 350f
        if (pkn in 0f..1f && cellHash(nd.idx * 3.1f, n.pokeSeed.toFloat()) < 0.3f) nodeV = max(nodeV, 1.65f - 0.5f * pkn)
        for (f in fronts) if (abs(nd.r - f[0]) < 0.09f) { nodeV = max(nodeV, 1.75f); halos += floatArrayOf(px, py, cell * (4 + nd.size * 2) * pkk, f[1]) }
        for (dy in -ri..ri) for (dx in -ri..ri) {
            val dd = (dx * dx + dy * dy).toFloat()
            if (dd > r * r) continue
            val at = 0.25f * sqrt(dd) / max(1f, r) + 0.75f * cellHash(dx + nd.beat * 13, dy.toFloat())
            val age = grow - at
            if (age < 0) continue
            put(g0x + dx, g0y + dy, if (age < 0.12f && grow < 1.1f) 1.4f else nodeV, pd - 0.05f)
        }
    }
    n.drawnAt = now

    // подключение к треку: линии от трёх ближайших вершин к месту клика, пакеты бегут в сеть
    n.absorb?.let { ab ->
        val f = (now - ab.start) / Net.ABSORB_MS
        if (f >= 1) { ab.links?.let { n.spawnFrom = it }; n.thinkUntil = now + 1200; n.absorb = null; return@let }
        val bx = ab.x.coerceIn(cell, max(cell, w - cell)); val by = ab.y.coerceIn(cell, max(cell, h - cell))
        val links = ab.links ?: nearest(bx, by, 3).also { ab.links = it }
        val reach = if (f < Net.GROW_F) f / Net.GROW_F else if (f < Net.PULL_F) 1f else 1 - (f - Net.PULL_F) / (1 - Net.PULL_F)
        links.forEachIndexed { li, i ->
            val nd = n.nodes[i]; project(nd.x, nd.y, nd.z)
            val px = qx; val py = qy
            val len = hypot(bx - px, by - py); val steps = max(4, (len / cell).roundToInt())
            var k = 0
            while (k <= steps * reach) {
                val t = k / steps.toFloat()
                if (!(k % 2 == 1 && t < reach - 0.05f)) putPx(px + (bx - px) * t, py + (by - py) * t, if (t > reach - 0.05f) 1.6f else 1.0f, -0.6f)
                k++
            }
            if (f >= Net.GROW_F && f < Net.PULL_F) {
                val pf = (f - Net.GROW_F) / (Net.PULL_F - Net.GROW_F)
                for (j in 0 until 4) {
                    val u = 1 - ((pf * 3.2f + j / 4f + li * 0.13f) % 1)
                    val x = px + (bx - px) * u; val y = py + (by - py) * u
                    putPx(x, y, 1.75f, -0.8f); putPx(x + cell, y, 1.4f, -0.8f)
                }
                nd.fireAt = now - (120 * Math.random()).toLong()
            }
        }
        if (f < Net.PULL_F + 0.08f) {
            val pr = 2 + sin(time * 9) * 0.6f; val gx0 = floor(bx / cell).toInt(); val gy0 = floor(by / cell).toInt()
            for (dy in -3..3) for (dx in -3..3) if (dx * dx + dy * dy <= pr * pr) put(gx0 + dx, gy0 + dy, 1.5f, -0.8f)
        }
    }

    // «слушает»: искра от низа холста (поле поиска) к одной из нижних вершин
    val li = n.listens.iterator()
    while (li.hasNext()) {
        val ls = li.next()
        val f = max(0f, (now - ls.start) / Net.LISTEN_MS)
        if (f >= 1) { if (ls.node >= 0) n.nodes[ls.node].fireAt = now; li.remove(); continue }
        val bx = ls.x ?: (w / 2); val by = h - cell
        if (ls.node < 0) { val near = nearest(bx, by, 5); ls.node = near[(Math.random() * near.size).toInt()] }
        val nd = n.nodes[ls.node]; project(nd.x, nd.y, nd.z)
        val u = smooth(f)
        for (k in 0 until 4) {
            val t = (u - k * 0.04f).coerceIn(0f, 1f)
            putPx(bx + (qx - bx) * t, by + (qy - by) * t, if (k > 0) 1.35f - k * 0.1f else 1.75f, -0.8f)
        }
    }

    // схваченный курсор: состояние и выбор 3 ближайших вершин обновляются здесь, а сами «лапки» рисует полноэкранный GrabLayer
    // поверх всего окна — так нити свободно тянутся из мозга на сайдбар, правую панель и плеер
    if (g != null && !g.active && g.releasedAt == 0L && now - g.down > Net.GRAB_DELAY) g.active = true
    if (g != null && g.active) {
        val reach = if (g.releasedAt > 0) 1 - ((now - g.releasedAt) / Net.GRAB_RELEASE).coerceIn(0f, 1f)
            else ease((now - g.down - Net.GRAB_DELAY) / Net.GRAB_GROW)
        if (g.releasedAt > 0 && reach <= 0) n.grab = null
        else if (g.nodes == null) {
            val list = nearest(g.x - n.origin.x, g.y - n.origin.y, 3)
            g.nodes = list
            list.forEach { n.nodes[it].fireAt = now }
        }
    }

    if (motion && assemble >= 1) {
        // сердце из точек на лайк: вырастает в ядре, держится, рассыпается искрами
        val hk = now - n.heartAt
        if (hk in 0..1100) {
            val grow = ease(hk / 260f); val sc = cell * 2 * grow
            for ((hy, row) in HEART.withIndex()) for ((hx, ch) in row.withIndex()) {
                if (ch != '1') continue
                val x = cx + (hx - 4f) * sc; val y = cy + (hy - 3.5f) * sc
                if (hk > 850) continue
                for (dy in 0..1) for (dx in 0..1) putPx(x + dx * cell * grow, y + dy * cell * grow, 1.25f, -0.9f)
            }
            if (hk > 850 && !n.heartBurst) {
                n.heartBurst = true
                for ((hy, row) in HEART.withIndex()) for ((hx, ch) in row.withIndex()) if (ch == '1') {
                    val x = cx + (hx - 4f) * cell * 2; val y = cy + (hy - 3.5f) * cell * 2
                    val dx0 = x - cx; val dy0 = y - cy + 0.01f; val l0 = max(1f, hypot(dx0, dy0)); val sp = R * (0.8f + Math.random().toFloat())
                    n.sparks += Net.Spark(x, y, dx0 / l0 * sp, dy0 / l0 * sp, now, 0.8f)
                }
            }
        }
        // искры: летят от центра, тормозят и гаснут (торможение не зависит от Гц экрана)
        val drag = 0.94f.pow(dt * 60f)
        val it = n.sparks.iterator()
        while (it.hasNext()) {
            val sp = it.next()
            val age = (now - sp.born) / 1000f
            if (age > sp.life) { it.remove(); continue }
            sp.x += sp.vx * dt; sp.y += sp.vy * dt; sp.vx *= drag; sp.vy *= drag
            putPx(sp.x, sp.y, 1.75f * (1 - age / sp.life) + 0.2f, -0.8f)
        }
    }

    val tint = mTint * (0.75f + 0.25f * sin(time * 4))
    // тембр: светлый звук уводит цвет ко второму цвету обложки, басовитый — к третьему (тёплый/тёмный)
    val bright = if (playing && motion) (Pulse.brightness - 0.5f) * 2f else 0f
    val timbre = if (bright >= 0) lerpC(p.acc, p.c2, bright * 0.35f) else lerpC(p.acc, p.c3, -bright * 0.3f)
    val hiCol = if (p.dark) Color.White else p.txt
    var base = lerpC(lerpC(timbre, n.tintColor, tint), hiCol, bangFlash * 0.85f)
    if (stD > 0f) base = lerpC(base, p.acc, 0.35f * stD)                     // DROP: цвет — акцент
    val dimEf = n.dim * (1f - 0.6f * calm)                                   // BREAKDOWN: точки и рёбра до ~40%
    n.flash?.let { (at, dur, c) ->
        val ff = max(0f, (now - at) / dur)
        if (ff >= 1) n.flash = null
        else base = lerpC(base, c, (if (ff < 0.2f) ff / 0.2f else 1 - (ff - 0.2f) / 0.8f).coerceIn(0f, 1f) * 0.85f)
    }
    // размер самой точки фигуры (не вершины: сгустки-вершины ужимаются в radius узлов, см. цикл узлов)
    val dot = max(1f, (cell * 0.72f).roundToInt().toFloat()); val dotHot = max(dot + 1, (dot * 1.35f).roundToInt().toFloat())
    val glitch = if (motion) (1 - (now - n.glitchAt) / 110f).coerceIn(0f, 1f) else 0f
    val off = floor((cell - dot) / 2) + dot / 2; val offHot = floor((cell - dotHot) / 2) + dotHot / 2
    // раскладка — от полностью смещённого влево положения: текст сразу занимает правую половину
    val sayCx = if (saySide) baseCx - min(baseCx, w - baseCx) * 0.52f else cx
    n.pendingSay?.let { text ->
        n.pendingSay = null
        if (motion) { n.say = layoutSay(text, w, h - textBottomInset * density, cell * textScale, sayCx, cy, R, density, side = saySide); n.saySize = Offset(w, h) }
    }
    // при ресайзе окна / переключении в мини-плеер перераскладываем активную фразу, чтобы не уезжала на кнопки
    n.say?.let { s ->
        if (s.text.isNotEmpty() && (abs(w - n.saySize.x) > 8f || abs(h - n.saySize.y) > 8f)) {
            n.say = layoutSay(s.text, w, h - textBottomInset * density, cell * textScale, sayCx, cy, R, density, startAt = s.start, side = saySide)
            n.saySize = Offset(w, h)
        }
    }

// свет — лёгкий слой: в NORMAL почти невидим, заметнее на BUILD/DROP, на подэкранах выключен
    if (light > 0f && motion) {
        val eff = ((0.12f + 0.5f * tension + 0.45f * drop + 0.15f * bangFlash) * light).coerceAtMost(0.85f)
        if (eff > 0.02f) {
            val lc = if (!p.dark) p.acc else if (Look.accent == Accent.AUTO && p.covered) lerpC(p.acc, Color.White, 0.35f) else Color.White
            drawCoreGlow(Offset(cx, cy), R * 0.5f, lc, eff * 0.55f, p.dark)
            // лучи из центра убраны (drawLightRays в BrainFx.kt оставлен, но не вызывается)
        }
    }

    drawIntoCanvas { canvas ->
        val nc = canvas.nativeCanvas
        val baseRgb = base.toArgb()
        val txtRgb = p.txt.toArgb()
        drawStarsAndHalos(nc, n, motion, aliveT, time, dimEf, w, h, density, baseRgb, txtRgb, base, hiCol)
        val hiRgb = (if (p.dark) Color.White else p.txt).toArgb()
        val halfDot = dot * 0.5f
        val halfHot = dotHot * 0.5f
        buildDotBatch(n, GW, GH, cell, off, offHot, halfDot, halfHot, baseRgb, hiRgb, dimEf, glitch)
        // фраза из точек: символы вылетают из ядра по очереди и едут вместе с мозгом, если он смещается влево
        n.say?.let { s ->
            val k = (now - s.start).toFloat(); val back = s.outEnd + Net.SAY_HOLD
            val dxSay = if (saySide) 0f else cx - s.originCx
            val dySay = if (saySide) 0f else cy - s.originCy
            val sayColFull = lerpArgb(baseRgb, hiRgb, 0.85f, 1f)
            val sayColMid = lerpArgb(baseRgb, hiRgb, 0.85f, 0.85f)
            for (d in s.dots) {
                val f = if (k < back) ease(max(0f, (k - d[2]) / Net.SAY_OUT)) else { val t = ((k - back - d[3]) / Net.SAY_IN).coerceIn(0f, 1f); 1 - t * t }
                if (f <= 0) continue
                val tx = d[0] + dxSay; val ty = d[1] + dySay
                val x = cx + (tx - cx) * f; val y = cy + (ty - cy) * f - sin(PI.toFloat() * f) * d[4] * density
                if (f > 0.97f) dotBatch.addCircle((x - halfDot).roundToInt() + halfDot, (y - halfDot).roundToInt() + halfDot, halfDot, sayColFull)
                else dotBatch.addCircle((x - halfHot).roundToInt() + halfHot, (y - halfHot).roundToInt() + halfHot, halfHot, sayColMid)
            }
            if (k > back + Net.SAY_IN + Net.SAY_JITTER) n.say = null
        }
        // хроматический сдвиг: только короткий акцент в сам момент удара дропа (переиспользуем готовый вершинный буфер)
        val split = (bangFlash * 3.4f) * density
        if (split > 0.7f && (p.c2 != p.acc || p.c3 != p.acc)) {
            nc.save(); nc.translate(split, 0f)
            dotBatch.drawTinted(nc, paint, p.c2.toArgb(), 0.28f)
            nc.restore()
            nc.save(); nc.translate(-split, 0f)
            dotBatch.drawTinted(nc, paint, p.c3.toArgb(), 0.28f)
            nc.restore()
        }
        dotBatch.draw(nc, paint)
    }
}

private const val DOT_GAP = 1
private const val DOT_SPACE = 3
private const val DOT_LINE = 11

// Раскладка фразы матричным шрифтом: под ядром (обычный режим) или в правой половине (мини-окно, мозг уехал влево).
private fun layoutSay(text: String, w: Float, h: Float, cell: Float, cx: Float, cy: Float, R: Float, density: Float = 1f, startAt: Long = System.currentTimeMillis(), side: Boolean = false): Net.Say? {
    fun glyph(ch: Char) = DOT_FONT[ch] ?: DOT_FONT[ch.uppercaseChar()]
    fun width(word: String) = word.foldIndexed(0) { i, acc, ch -> acc + (glyph(ch)?.first ?: DOT_SPACE) + if (i > 0) DOT_GAP else 0 }
    // ширина — не больше самой сети и не шире холста; центр — под ядром; в мини — свободная правая половина
    val cxt: Float; val half: Float
    if (side) {
        val x0 = cx + R * 1.08f; cxt = (x0 + w - 12f) / 2f; half = (w - 12f - x0) / 2f
    } else {
        // при маленьком R (мини) берём доступную ширину холста, чтобы названия не резались в 8 букв
        cxt = cx; half = min(min(cx, w - cx) - 10f * density, max(R * 1.25f, min(cx, w - cx) * 0.88f)).coerceAtLeast(10f)
    }
    val maxW = max(10, (half * 2 / cell).toInt())
    val lines = mutableListOf<String>()
    for (word in text.replace("…", "...").split(Regex("\\s+")).filter { it.isNotEmpty() }) {
        val cur = lines.lastOrNull()
        if (cur != null && width(cur) + DOT_SPACE + 2 * DOT_GAP + width(word) <= maxW) lines[lines.lastIndex] = "$cur $word" else lines += word
    }
    val shown = lines.take(2).toMutableList()
    if (lines.size > 2 && shown.isNotEmpty()) shown[1] = shown[1].trimEnd() + "..."
    for (i in shown.indices) {
        if (width(shown[i]) > maxW) {
            var base = shown[i].removeSuffix("...").trimEnd()
            while (base.length > 1 && width("$base...") > maxW) base = base.dropLast(1).trimEnd()
            shown[i] = "$base..."
        }
    }
    if (shown.isEmpty()) return null
    val bh = (shown.size - 1) * DOT_LINE + 7
    // по вертикали: обычно — под ядром, в мини — по центру слева-освобождённой правой половины
    val pad = 6f * density
    val maxY = max(pad, h - bh * cell - pad)
    val oy = if (side) (cy - bh * cell / 2f).coerceIn(pad, maxY) else min(cy + R * 1.02f + 12f * cell / 2.5f, maxY).coerceAtLeast(pad)
    val dots = mutableListOf<FloatArray>()
    var order = 0
    shown.forEachIndexed { lineIdx, line ->
        var gx = ((cxt / cell) - width(line) / 2f).roundToInt()
        for (ch in line) {
            val gl = glyph(ch)
            gl?.second?.forEach { xy ->
                dots += floatArrayOf((gx + xy[0] + 0.5f) * cell, oy + (lineIdx * DOT_LINE + xy[1] + 0.5f) * cell,
                    order * Net.SAY_CHAR + (Math.random() * 40).toFloat(), (Math.random() * Net.SAY_JITTER).toFloat(), ((Math.random() - 0.5) * 22).toFloat())
            }
            gx += (gl?.first ?: DOT_SPACE) + DOT_GAP
            order++
        }
        order++
    }
    if (dots.isEmpty()) return null
    return Net.Say(startAt, dots, dots.maxOf { it[2] } + Net.SAY_OUT, text, originCx = cx, originCy = cy)
}

// Сердце 9×8 для реакции на лайк — тем же языком точек, что и фраза.
private val HEART = listOf("011000110", "111101111", "111111111", "111111111", "011111110", "001111100", "000111000", "000010000")
