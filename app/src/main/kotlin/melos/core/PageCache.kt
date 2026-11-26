package melos.core

import java.io.File
import java.io.ObjectInputStream
import java.io.ObjectOutputStream
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.security.MessageDigest
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicInteger

// Дисковый кэш страниц списков и снимков Медиатеки (java-сериализация Node из Murglar).
// Ключ строит вызывающий: сервис + узел + страница + аккаунт. Токены и настройки сюда не пишутся.
object PageCache {
    private val dir: File by lazy { File(Paths.cache, "pages").apply { mkdirs() } }
    private val coversDir: File by lazy { File(Paths.cache, "covers").apply { mkdirs() } }
    private val trimExec = Executors.newSingleThreadExecutor { Thread(it, "melos-cache").apply { isDaemon = true } }
    private val putCount = AtomicInteger(0)
    private val shaLocal = ThreadLocal.withInitial { MessageDigest.getInstance("SHA-256") }
    private val hexChars = "0123456789abcdef"

    val usedBytes: Long get() = dir.walkBytes() + coversBytes()

    private fun coversBytes() = runCatching { coversDir.walkBytes() }.getOrDefault(0L)

    private fun File.walkBytes(): Long = walkBottomUp().filter { it.isFile }.fold(0L) { s, f -> s + f.length() }

    /** Совместный лимит кэша (страницы + обложки), МБ. */
    var limitMb: Long
        get() = Settings.store.long("cache.limit.mb") ?: 500
        set(v) = Settings.store.put("cache.limit.mb", v)

    /** Срок жизни страниц списков, ч. */
    val ttlHours: Long get() = Settings.store.long("cache.pages.hours") ?: 24

    private fun fileFor(key: String) = File(dir, sha(key) + ".bin")

    internal fun sha(s: String): String {
        val d = shaLocal.get().digest(s.toByteArray())
        val out = CharArray(32)
        for (i in 0 until 16) {
            val b = d[i].toInt() and 0xFF
            out[i * 2] = hexChars[b ushr 4]
            out[i * 2 + 1] = hexChars[b and 0x0F]
        }
        return String(out)
    }

    @Suppress("UNCHECKED_CAST")
    fun <T> get(key: String): T? {
        val f = fileFor(key)
        if (!f.isFile) return null
        if (System.currentTimeMillis() - f.lastModified() > ttlHours * 3600_000L) { f.delete(); return null }
        return runCatching { ObjectInputStream(f.inputStream().buffered(1 shl 16)).use { it.readObject() as T } }
            .onFailure { f.delete() }.getOrNull()
    }

    fun put(key: String, value: Any) {
        val f = fileFor(key)
        runCatching {
            val tmp = File(dir, "${f.name}.${Thread.currentThread().threadId()}.tmp")
            try {
                ObjectOutputStream(tmp.outputStream().buffered(1 shl 16)).use { it.writeObject(value) }
                Files.move(tmp.toPath(), f.toPath(), StandardCopyOption.REPLACE_EXISTING)
            } finally {
                if (tmp.exists()) tmp.delete()
            }
            if (putCount.incrementAndGet() % 25 == 0) trimExec.execute { runCatching { trim() } }
        }
    }

    /** Выкидываем самые старые файлы кэша, пока суммарно не влезем в лимит. */
    fun trim() {
        val all = (dir.listFiles()?.toList() ?: emptyList()) + (coversDir.listFiles()?.toList() ?: emptyList())
        var total = all.filter { it.isFile }.fold(0L) { s, f -> s + f.length() }
        val cap = limitMb * 1_000_000
        if (total <= cap) return
        all.filter { it.isFile }.sortedBy { it.lastModified() }.forEach { f ->
            if (total <= cap) return
            val n = f.length(); if (f.delete()) total -= n
        }
    }

    fun clear() {
        dir.listFiles()?.forEach { it.delete() }
        coversDir.listFiles()?.forEach { it.delete() }
    }
}
