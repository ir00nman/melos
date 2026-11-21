package melos.ui

import kotlin.math.abs
import kotlin.math.exp
import kotlin.math.max
import kotlin.math.min
import kotlin.math.sin
import kotlin.math.sqrt

/**
 * Хореография граней и рёбер «мозга» — осознанно немного действий, каждое читается:
 *
 *  ГРАНИ (яркие, с заливкой точками внутри — читаются плоскостью, а не только рёбрами):
 *    бочка (kp > 0.45)         — вспыхивает пятиугольник внутреннего додекаэдра (бас живёт во внутренней оболочке);
 *    каждая 4-я сильная доля   — волна треугольников внешнего икосаэдра по новой оси;
 *    новая часть / дроп        — волна граней.
 *  СКАН-ЛИНИЯ: яркая плоскость проходит сквозь фигуру по новой оси в начале фразы; на дропе — вертикальный проход.
 *  ЗАТИШЬЕ ПЕРЕД ДРОПОМ — отсоединение пачками: по мере роста tension от вершин расходятся ВСЕ грани. Четыре пачки по 5 треугольников
 *    внешнего икосаэдра (пороги tension 0.06 / 0.16 / 0.26 / 0.36), затем все 12 пятиугольников внутреннего додекаэдра (0.48).
 *    Висят в стороне и тускнеют; с tension > 0.2 сканы и волны молчат. На дропе все пачки защёлкиваются обратно (жёсткая пружина,
 *    перелёт внутрь) со вспышкой рёбер, вершин и граней: сначала внешние, через 80 мс — внутренние.
 *
 * Бас: бочка ведёт грани, интенсивность растёт с энергией; в тихих местах (k мал) эффектов нет совсем — только фоновая механика Brain.
 * Состояние глобальное (как Net). update() — раз в кадр (повторные вызовы в том же кадре игнорируются).
 * Читает Brain.kt: disp (смещение рёбер), pointBoost (яркость точек), nodeGlow (вершины), faceFx (заливка граней).
 */
object Choreo {
    private val E = Net.edges
    private val N = Net.nodes
    private val ne = E.size
    private val nn = N.size

    // ── что читает Brain.kt ──
    val glow = FloatArray(ne)        // яркость ребра 0..1 (грани, защёлкивание)
    val disp = FloatArray(ne)        // радиальное смещение ребра целиком, модельные единицы
    val nodeGlow = FloatArray(nn)    // вспышка вершины 0..1
    val ux = FloatArray(ne); val uy = FloatArray(ne); val uz = FloatArray(ne)   // «наружу» для середины ребра
    var scanOn = false; var scanS = 0f; var scanI = 0f
    var sax = 0f; var say = 1f; var saz = 0f

    // ── геометрия ──
    /** fill — точки внутри грани (x,y,z подряд, модельные координаты): заливка при подсветке. */
    class Face(val edges: IntArray, val nodes: IntArray, val dx: Float, val dy: Float, val dz: Float, val fill: FloatArray)
    class FaceFx(val f: Face, val start: Long, val durMs: Float, val amp: Float) { var env = 0f }

    private val edgeOf = HashMap<Int, Int>()
    private val iFaces = ArrayList<Face>()      // 20 треугольников икосаэдра
    private val dFaces = ArrayList<Face>()      // 12 пятиугольников додекаэдра
    private val spreadIco = ArrayList<Face>()   // треугольники вразброс: каждый следующий — дальше от выбранных (для пачек)
    private val hash = FloatArray(ne)
    private val rnd = java.util.Random(4242)

    init {
        for (e in E) edgeOf[e.a * 64 + e.b] = e.idx
        for (e in E) {
            val a = N[e.a]; val b = N[e.b]
            val mx = (a.x + b.x) / 2; val my = (a.y + b.y) / 2; val mz = (a.z + b.z) / 2
            val l = sqrt(mx * mx + my * my + mz * mz)
            if (l < 1e-4f) { ux[e.idx] = 0f; uy[e.idx] = 1f; uz[e.idx] = 0f } else { ux[e.idx] = mx / l; uy[e.idx] = my / l; uz[e.idx] = mz / l }
            hash[e.idx] = ((e.idx * 7919) % 1000) / 1000f
        }
        fun centroid(vs: List<Int>): FloatArray {
            var x = 0f; var y = 0f; var z = 0f
            for (v in vs) { x += N[v].x; y += N[v].y; z += N[v].z }
            val l = max(1e-6f, sqrt(x * x + y * y + z * z)); return floatArrayOf(x / l, y / l, z / l)
        }
        // внутренние точки треугольника (a,b,c — точки в модельных координатах), решётка n×n
        fun lattice(out: ArrayList<Float>, a: FloatArray, b: FloatArray, c: FloatArray, n: Int) {
            for (i in 1 until n) for (j in 1 until n - i) {
                val wa = i / n.toFloat(); val wb = j / n.toFloat(); val wc = 1f - wa - wb
                out += a[0] * wa + b[0] * wb + c[0] * wc; out += a[1] * wa + b[1] * wb + c[1] * wc; out += a[2] * wa + b[2] * wb + c[2] * wc
            }
        }
        fun pos(v: Int) = floatArrayOf(N[v].x, N[v].y, N[v].z)
        // грани — по графу рёбер (в этой фигуре додекаэдр не дуален икосаэдру по ориентации):
        // треугольник = тройка вершин икосаэдра, попарно соединённых; пятиугольник = 5-цикл из рёбер додекаэдра
        for (p in 0 until 12) for (q in p + 1 until 12) for (r in q + 1 until 12) {
            val pq = edgeOf[p * 64 + q]; val qr = edgeOf[q * 64 + r]; val pr = edgeOf[p * 64 + r]
            if (pq != null && qr != null && pr != null) {
                val c = centroid(listOf(p, q, r)); val fill = ArrayList<Float>()
                lattice(fill, pos(p), pos(q), pos(r), 10)
                iFaces += Face(intArrayOf(pq, qr, pr), intArrayOf(p, q, r), c[0], c[1], c[2], fill.toFloatArray())
            }
        }
        val seenPent = HashSet<List<Int>>()
        fun dfs(path: ArrayList<Int>) {
            val last = path.last()
            if (path.size == 5) {
                val closing = edgeOf[min(last, path[0]) * 64 + max(last, path[0])]
                if (closing != null && E[closing].cls == 1 && seenPent.add(path.sorted())) {
                    val es = IntArray(5) { h -> val a2 = path[h]; val b2 = path[(h + 1) % 5]; edgeOf.getValue(min(a2, b2) * 64 + max(a2, b2)) }
                    val c = centroid(path)
                    var mx = 0f; var my = 0f; var mz = 0f
                    for (v in path) { mx += N[v].x / 5; my += N[v].y / 5; mz += N[v].z / 5 }
                    val mid = floatArrayOf(mx, my, mz); val fill = ArrayList<Float>()
                    for (h in 0 until 5) lattice(fill, mid, pos(path[h]), pos(path[(h + 1) % 5]), 6)
                    dFaces += Face(es, path.toIntArray(), c[0], c[1], c[2], fill.toFloatArray())
                }
                return
            }
            for (a in Net.adj[last]) {
                if (a.e.cls != 1 || a.to in path) continue
                path += a.to; dfs(path); path.removeAt(path.lastIndex)
            }
        }
        for (s0 in 12 until 32) dfs(arrayListOf(s0))
        // треугольники вразброс (для пачек отсоединения)
        val pool = ArrayList(iFaces)
        if (pool.isNotEmpty()) {
            spreadIco += pool.removeAt(0)
            while (pool.isNotEmpty()) {
                var best = 0; var bestD = -1f
                for (i in pool.indices) {
                    val f = pool[i]
                    val dmin = spreadIco.minOf { o -> 1f - (f.dx * o.dx + f.dy * o.dy + f.dz * o.dz) }
                    if (dmin > bestD) { bestD = dmin; best = i }
                }
                spreadIco += pool.removeAt(best)
            }
        }
    }

    // ── состояние ──
    private var lastNow = 0L
    private var lastKick = 0L; private var lastDown = 0L; private var lastPhrase = 0L; private var lastSection = 0L; private var lastDropKick = 0L
    private var lastFaceWave = 0L; private var lastScan = 0L; private var lastKickFace = 0L
    private var faceRot = 0; private var downCount = 0
    private val dPos = FloatArray(ne); private val dVel = FloatArray(ne); private val dTarget = FloatArray(ne)
    private val armed = BooleanArray(ne); private val hi = BooleanArray(ne)     // armed — ждёт защёлкивания; hi — ребро успело отойти заметно
    private val edgeBatch = IntArray(ne) { -1 }                                 // к какой пачке относится ребро (-1 — ни к какой)
    private val batchFaces = ArrayList<Face>()
    private var looseOn = false
    private var stiffUntil = 0L
    private var scanSpeed = 2.4f
    private val faceList = ArrayList<FaceFx>()
    val faceFx: List<FaceFx> get() = faceList

    private fun randUnit(): FloatArray {
        val x = rnd.nextGaussian().toFloat(); val y = rnd.nextGaussian().toFloat(); val z = rnd.nextGaussian().toFloat()
        val l = max(1e-4f, sqrt(x * x + y * y + z * z)); return floatArrayOf(x / l, y / l, z / l)
    }
    private fun fire(node: Int, now: Long, v: Float) { nodeGlow[node] = max(nodeGlow[node], v); N[node].fireAt = now }
    private fun addFace(f: Face, start: Long, dur: Float, amp: Float) { if (faceList.size < 40) faceList += FaceFx(f, start, dur, amp) }

    private fun faceWave(now: Long, outer: Boolean, k: Float) {
        if (faceList.size > 26) return
        lastFaceWave = now
        val list = if (outer) iFaces else dFaces
        if (list.isEmpty()) return
        val ax = randUnit()
        val order = list.sortedBy { it.dx * ax[0] + it.dy * ax[1] + it.dz * ax[2] }
        val step = if (outer) 40f else 60f
        order.forEachIndexed { r, f -> addFace(f, now + (r * step).toLong(), 520f, 0.7f + 0.3f * k) }
    }

    private fun startScan(now: Long, k: Float, vertical: Boolean) {
        lastScan = now; scanOn = true; scanS = -1.15f; scanI = (0.7f + 0.5f * k).coerceAtMost(1.2f)
        val bpm = if (Pulse.bpm > 40f) Pulse.bpm else 120f
        scanSpeed = 2.3f * (bpm / 120f).coerceIn(0.6f, 1.5f)
        if (vertical) { sax = 0f; say = 1f; saz = 0f } else { val a = randUnit(); sax = a[0]; say = a[1]; saz = a[2] }
    }

    /** Выбор пачек: все 20 треугольников икосаэдра вразброс — 4 пачки по 5; затем все пятиугольники додекаэдра — пятая пачка.
     *  Ребро относится к самой ранней пачке, куда оно входит. */
    private fun pickBatches() {
        batchFaces.clear()
        for (i in edgeBatch.indices) edgeBatch[i] = -1
        if (spreadIco.isEmpty()) return
        val start = rnd.nextInt(spreadIco.size)
        for (j in spreadIco.indices) batchFaces += spreadIco[(start + j) % spreadIco.size]
        for (j in batchFaces.indices) for (e in batchFaces[j].edges) if (edgeBatch[e] < 0) edgeBatch[e] = min(3, j / 5)
        for (f in dFaces) { batchFaces += f; for (e in f.edges) if (edgeBatch[e] < 0) edgeBatch[e] = 4 }
        looseOn = true
    }

    private fun releaseSoft() {
        for (i in 0 until ne) if (edgeBatch[i] >= 0) { dTarget[i] = 0f; edgeBatch[i] = -1 }
        batchFaces.clear(); looseOn = false
    }

    private fun onDrop(now: Long) {
        if (looseOn) {
            // защёлкивание: все пачки разом, жёсткая пружина, вспышка рёбер/вершин и граней
            stiffUntil = now + 1500
            for (i in 0 until ne) if (edgeBatch[i] >= 0) {
                dTarget[i] = 0f; dVel[i] -= 0.6f; armed[i] = true; hi[i] = dPos[i] > 0.03f
            }
            for (f in batchFaces) addFace(f, now + (if (f.edges.size == 5) 140 else 60), 560f, 1f)       // внешние, затем внутренние
            batchFaces.clear(); for (i in 0 until ne) edgeBatch[i] = -1
            looseOn = false
        } else faceWave(now, true, 1f)
        startScan(now, 1f, true)
    }

    private fun smooth(x: Float): Float { val t = x.coerceIn(0f, 1f); return t * t * (3f - 2f * t) }

    /**
     * Раз в кадр. on — играет и движение включено. energy — общая энергия 0..1; tension — нарастание 0..1;
     * dropKickAt — момент последнего дропа из Brain (n.dropKickAt); secE — энергия части.
     */
    fun update(now: Long, dt0: Float, on: Boolean, energy: Float, tension: Float, calm: Float, outro: Float, bass: Float, dropKickAt: Long, secE: Float) {
        if (now == lastNow) return
        lastNow = now
        val dt = dt0.coerceIn(0.001f, 0.05f)
        val tsec = (now % 1_000_000L) / 1000f

        val dg = exp(-dt * 3.0f)
        for (i in 0 until ne) { glow[i] *= dg; if (glow[i] < 0.01f) glow[i] = 0f }
        val dn = exp(-dt * 4.0f)
        for (i in 0 until nn) nodeGlow[i] *= dn

        // общая интенсивность: тише музыка и спокойнее часть — меньше эффектов; в затишье перед дропом сканы/волны молчат
        val k = if (on) ((0.3f + 0.7f * energy) * (1f - 0.8f * calm) * (1f - 0.7f * outro)).coerceIn(0f, 1f) else 0f
        val hush = on && tension > 0.2f

        // ── события ──
        if (on && Pulse.kickAt != lastKick && now - Pulse.kickAt < 150) {
            lastKick = Pulse.kickAt
            val kp = Pulse.kickPower.coerceIn(0f, 1.2f) * (0.35f + 0.65f * k)
            if (kp > 0.45f && dFaces.isNotEmpty() && now - lastKickFace > 220) {
                lastKickFace = now
                addFace(dFaces[(faceRot++ * 5 + 3) % dFaces.size], now, 420f, (0.7f + 0.3f * min(1f, kp)) * (if (hush) 0.6f else 1f))
            }
        }
        if (on && Pulse.downAt != lastDown && now - Pulse.downAt < 300) {
            lastDown = Pulse.downAt; downCount++
            if (!hush && downCount % 4 == 0 && energy > 0.45f && k > 0.4f && now - lastFaceWave > 900) faceWave(now, true, k)
        }
        if (on && Pulse.phraseAt != lastPhrase && now - Pulse.phraseAt < 400) {
            lastPhrase = Pulse.phraseAt
            if (!hush && energy > 0.25f && k > 0.25f && now - lastScan > 1500) startScan(now, k, false)
        }
        if (on && Pulse.sectionAt != lastSection && now - Pulse.sectionAt < 600) {
            lastSection = Pulse.sectionAt
            if (!hush) { if (secE > 0.5f) faceWave(now, true, 1f) else if (energy > 0.25f && now - lastScan > 1500) startScan(now, k * 0.6f, false) }
            if (looseOn) releaseSoft()                                   // новая часть — подводка начинается заново
        }
        if (on && dropKickAt > 0L && dropKickAt != lastDropKick) { lastDropKick = dropKickAt; onDrop(now) }

        // ── затишье перед дропом: пачки граней расходятся вместе с ростом tension ──
        if (on && tension > 0.06f && !looseOn && now - lastDropKick > 1500) pickBatches()
        if (looseOn) {
            if (!on || tension < 0.02f) releaseSoft()
            else for (i in 0 until ne) {
                val b = edgeBatch[i]
                if (b < 0) continue
                val th = if (b < 4) 0.06f + 0.10f * b else 0.48f
                val amp = if (b < 4) 0.16f + 0.14f * hash[i] else 0.10f + 0.08f * hash[i]      // внутренние уходят меньше: они под внешней оболочкой
                dTarget[i] = amp * smooth((tension - th) / 0.10f)
            }
        }

        // ── физика пружин: мягкая — плывут наружу, жёсткая — защёлкиваются ──
        val stiff = now < stiffUntil
        val kc = if (stiff) 120f else 26f; val cc = if (stiff) 9.5f else 5.2f
        for (i in 0 until ne) {
            val pos = dPos[i]; var vel = dVel[i]
            if (pos == 0f && vel == 0f && dTarget[i] == 0f) { disp[i] = 0f; continue }
            vel += (-kc * (pos - dTarget[i]) - cc * vel) * dt
            val np = pos + vel * dt
            if (np > 0.02f) hi[i] = true
            if (armed[i] && hi[i] && np <= 0f) {                // защёлкнулось: вспышка ребра и обеих вершин
                armed[i] = false; hi[i] = false; glow[i] = 1f
                fire(E[i].a, now, 1f); fire(E[i].b, now, 1f)
            }
            dPos[i] = np; dVel[i] = vel
            if (abs(np) < 0.0004f && abs(vel) < 0.004f && dTarget[i] == 0f) { dPos[i] = 0f; dVel[i] = 0f; armed[i] = false; hi[i] = false }
            // повисшее ребро медленно покачивается
            disp[i] = dPos[i] + (if (dTarget[i] > 0.02f) 0.012f * sin(tsec * 2.2f + i * 1.3f) else 0f)
        }

        // ── грани ──
        val fi = faceList.iterator()
        while (fi.hasNext()) {
            val fx = fi.next()
            val u = (now - fx.start) / fx.durMs
            if (u < 0f) { fx.env = 0f; continue }
            if (u > 1f) { fi.remove(); continue }
            val env = if (u < 0.18f) u / 0.18f else (1f - u) / 0.82f
            fx.env = fx.amp * env
            for (e in fx.f.edges) glow[e] = max(glow[e], fx.env)
            for (nd in fx.f.nodes) nodeGlow[nd] = max(nodeGlow[nd], fx.env * 0.7f)
        }

        // ── скан-линия ──
        if (scanOn) {
            scanS += dt * scanSpeed
            if (scanS > 1.2f) scanOn = false
            else for (i in 0 until nn) {
                val nd = N[i]
                if (abs(nd.x * sax + nd.y * say + nd.z * saz - scanS) < 0.07f) nodeGlow[i] = max(nodeGlow[i], 0.85f * scanI)
            }
        }
    }

    /** Яркость точки ребра: подсвеченные грани (ярко), оторванные рёбра тускнеют, скан-линия. */
    fun pointBoost(e: Net.Edge, pt: Net.Pt, v0: Float): Float {
        var v = v0
        val i = e.idx
        if (disp[i] > 0.04f) v *= 0.8f
        val gl = glow[i]
        if (gl > 0.02f) v = max(v, 1.35f + 0.65f * gl)
        if (scanOn) {
            val dd = scanS - (pt.x * sax + pt.y * say + pt.z * saz)
            if (abs(dd) < 0.06f) v = max(v, 1.4f + 0.35f * scanI)
            else if (dd in 0.06f..0.4f) v = max(v, 1f + 0.4f * scanI * (1f - (dd - 0.06f) / 0.34f))
        }
        return v
    }
}
