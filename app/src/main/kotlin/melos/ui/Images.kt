package melos.ui

import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.toComposeImageBitmap
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.future.await
import kotlinx.coroutines.withContext
import org.jetbrains.skia.Bitmap
import org.jetbrains.skia.Image
import org.jetbrains.skia.Rect
import org.jetbrains.skia.Surface
import java.io.File
import java.net.URI
import java.net.http.HttpClient
import java.net.http.HttpRequest
import java.net.http.HttpResponse
import java.time.Duration
import java.util.concurrent.atomic.AtomicInteger

// Загрузка обложек (http и file:): память (лимит по байтам ~12 МБ + до 120 записей) + диск (лимит в PageCache.trim).
object Images {
    private val http by lazy { HttpClient.newBuilder().followRedirects(HttpClient.Redirect.NORMAL).connectTimeout(Duration.ofSeconds(10)).build() }
    private const val MAX_CACHE_BYTES = 12L * 1024 * 1024
    private var cacheBytes = 0L
    private val cache = object : LinkedHashMap<String, ImageBitmap>(128, 0.75f, true) {
        override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, ImageBitmap>?): Boolean {
            val evict = size > 120 || cacheBytes > MAX_CACHE_BYTES
            if (evict && eldest != null) cacheBytes = (cacheBytes - bmpBytes(eldest.value)).coerceAtLeast(0L)
            return evict
        }
    }
    private val skia = object : LinkedHashMap<String, ByteArray>(8, 0.75f, true) {
        override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, ByteArray>?) = size > 3
    }
    private val coversDir: File get() = File(melos.core.Paths.cache, "covers").apply { mkdirs() }
    private val inFlight = java.util.concurrent.ConcurrentHashMap<String, kotlinx.coroutines.CompletableDeferred<ByteArray?>>()
    private val writes = AtomicInteger(0)

    private fun bmpBytes(b: ImageBitmap): Long = b.width.toLong() * b.height.toLong() * 4L
    private fun diskFile(url: String) = File(coversDir, melos.core.PageCache.sha(url))

    fun cached(url: String) = synchronized(cache) { cache[url] }

    private suspend fun fetchBytes(url: String): ByteArray? {
        synchronized(skia) { skia[url] }?.let { return it }
        val f = diskFile(url)
        if (url.startsWith("file:")) return runCatching { File(URI(url)).readBytes() }.getOrNull()?.also { synchronized(skia) { skia[url] = it } }
        if (f.isFile) return runCatching { f.readBytes() }.getOrNull()?.also { synchronized(skia) { skia[url] = it } }
        val mine = kotlinx.coroutines.CompletableDeferred<ByteArray?>()
        val existing = inFlight.putIfAbsent(url, mine)
        if (existing != null) return existing.await()
        return try {
            val bytes = try {
                val req = HttpRequest.newBuilder(URI(url)).header("User-Agent", "Mozilla/5.0 Melos").timeout(Duration.ofSeconds(15)).build()
                http.sendAsync(req, HttpResponse.BodyHandlers.ofByteArray()).await()
                    .takeIf { it.statusCode() in 200..299 }?.body()
            } catch (e: CancellationException) {
                throw e
            } catch (_: Throwable) { null }
            if (bytes != null) {
                synchronized(skia) { skia[url] = bytes }
                runCatching {
                    val tmp = File(coversDir, "${f.name}.${System.nanoTime()}.tmp")
                    tmp.writeBytes(bytes)
                    java.nio.file.Files.move(tmp.toPath(), f.toPath(), java.nio.file.StandardCopyOption.REPLACE_EXISTING)
                    if (writes.incrementAndGet() % 40 == 0) melos.core.PageCache.trim()
                }
            }
            mine.complete(bytes)
            bytes
        } catch (e: CancellationException) {
            mine.complete(null)
            throw e
        } catch (_: Throwable) {
            mine.complete(null)
            null
        } finally {
            inFlight.remove(url, mine)
        }
    }

    suspend fun load(url: String, size: Int = 160): ImageBitmap? = cached("$url@$size") ?: withContext(Dispatchers.IO) {
        val bytes = fetchBytes(url) ?: return@withContext null
        try {
            Image.makeFromEncoded(bytes).use { img ->
                if (img.width <= 0 || img.height <= 0) return@use null
                scaled(img, size).also { bmp ->
                    synchronized(cache) {
                        val key = "$url@$size"
                        cache.put(key, bmp)?.let { old -> cacheBytes = (cacheBytes - bmpBytes(old)).coerceAtLeast(0L) }
                        cacheBytes += bmpBytes(bmp)
                    }
                }
            }
        } catch (e: CancellationException) {
            throw e
        } catch (_: Throwable) { null }
    }

    // уменьшаем один раз, чтобы список из сотни обложек не держал мегапиксели в RAM и GPU-текстурах
    private fun scaled(img: Image, size: Int): ImageBitmap {
        val maxDim = minOf(size * 2, 320)
        if (img.width <= maxDim && img.height <= maxDim) return img.toComposeImageBitmap()
        val k = maxDim.toFloat() / maxOf(img.width, img.height)
        val w = (img.width * k).toInt().coerceAtLeast(1); val h = (img.height * k).toInt().coerceAtLeast(1)
        return Surface.makeRasterN32Premul(w, h).use { surface ->
            surface.canvas.drawImageRect(img, Rect.makeWH(w.toFloat(), h.toFloat()))
            surface.makeImageSnapshot().use { it.toComposeImageBitmap() }
        }
    }

    /** Обложка, ужатая до n×n пикселей ARGB, — из неё мозг собирает обложку точками. */
    suspend fun grid(url: String, n: Int): IntArray? = withContext(Dispatchers.Default) {
        val bytes = fetchBytes(url) ?: return@withContext null
        runCatching {
            Image.makeFromEncoded(bytes).use { img ->
                if (img.width <= 0 || img.height <= 0) return@use null
                Surface.makeRasterN32Premul(n, n).use { surface ->
                    val side = minOf(img.width, img.height).toFloat()
                    surface.canvas.drawImageRect(img, Rect.makeXYWH((img.width - side) / 2, (img.height - side) / 2, side, side), Rect.makeWH(n.toFloat(), n.toFloat()))
                    Bitmap().use { bmp ->
                        bmp.allocN32Pixels(n, n)
                        surface.makeImageSnapshot().use { it.readPixels(bmp, 0, 0) }
                        IntArray(n * n) { bmp.getColor(it % n, it / n) }
                    }
                }
            }
        }.getOrNull()
    }

// подбор палитры из Chrome crawler: до трёх разнесённых оттенков обложки; ч/б — пустой список
    suspend fun paletteOf(url: String): List<Color> = withContext(Dispatchers.Default) {
        val px = grid(url, 32) ?: return@withContext emptyList()
        val buckets = FloatArray(24); val sumR = FloatArray(24); val sumG = FloatArray(24); val sumB = FloatArray(24)
        for (c in px) {
            val r = (c shr 16 and 0xff) / 255f; val g = (c shr 8 and 0xff) / 255f; val b = (c and 0xff) / 255f
            val max = maxOf(r, g, b); val min = minOf(r, g, b); val sat = if (max == 0f) 0f else (max - min) / max
            if (sat < 0.22f || max < 0.16f) continue
            val hue = when (max) { r -> ((g - b) / (max - min) + 6) % 6; g -> (b - r) / (max - min) + 2; else -> (r - g) / (max - min) + 4 } / 6f
            val k = (hue * 24).toInt().coerceIn(0, 23)
            val w = sat * sat * max
            buckets[k] += w; sumR[k] += r * w; sumG[k] += g * w; sumB[k] += b * w
        }
        val picked = mutableListOf<Int>()
        for (k in buckets.indices.sortedByDescending { buckets[it] }) {
            if (buckets[k] < 0.6f || picked.size == 3) break
            if (picked.none { minOf(kotlin.math.abs(it - k), 24 - kotlin.math.abs(it - k)) < 3 }) picked += k
        }
        val colors = picked.map { Color(sumR[it] / buckets[it], sumG[it] / buckets[it], sumB[it] / buckets[it]) }
        if (colors.isEmpty()) return@withContext emptyList()
        // недостающие оттенки — соседи главного по кругу, чтобы градиенты не были плоскими
        colors + List(3 - colors.size) { i -> androidx.compose.ui.graphics.lerp(colors.first(), if (i == 0) Color(0xFF7C8CFF) else Color(0xFFFF7CB8), 0.45f) }
    }

    suspend fun accentOf(url: String): Color? = paletteOf(url).firstOrNull()
}

@Composable
fun rememberImage(url: String?, size: Int = 160): ImageBitmap? {
    var img by remember(url, size) { mutableStateOf(url?.let { Images.cached("$it@$size") }) }
    LaunchedEffect(url, size) { if (url != null && img == null) img = Images.load(url, size) }
    return img
}
