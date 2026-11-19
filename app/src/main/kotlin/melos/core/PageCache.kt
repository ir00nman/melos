package melos.core

import java.io.File
import java.io.ObjectInputStream
import java.io.ObjectOutputStream
import java.security.MessageDigest

// Дисковый кэш страниц списков и снимков Медиатеки (java-сериализация Node из Murglar).
// Ключ строит вызывающий: сервис + узел + страница + аккаунт. Токены и настройки сюда не пишутся.
object PageCache {
    private val dir: File get() = File(Paths.cache, "pages").apply { mkdirs() }

    val usedBytes: Long get() = dir.walkBytes() + coversBytes()

    private fun coversBytes() = runCatching { File(Paths.cache, "covers").walkBytes() }.getOrDefault(0L)

    private fun File.walkBytes(): Long = walkBottomUp().filter { it.isFile }.fold(0L) { s, f -> s + f.length() }

    /** Совместный лимит кэша (страницы + обложки), МБ. */
    var limitMb: Long
        get() = Settings.store.long("cache.limit.mb") ?: 500
        set(v) = Settings.store.put("cache.limit.mb", v)

    /** Срок жизни страниц списков, ч. */
    val ttlHours: Long get() = Settings.store.long("cache.pages.hours") ?: 24

    private fun fileFor(key: String) = File(dir, sha(key) + ".bin")

    internal fun sha(s: String): String = MessageDigest.getInstance("SHA-256").digest(s.toByteArray())
        .joinToString("") { "%02x".format(it) }.substring(0, 32)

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
            val tmp = File(dir, f.name + ".tmp")
            ObjectOutputStream(tmp.outputStream().buffered(1 shl 16)).use { it.writeObject(value) }
            if (!tmp.renameTo(f)) { f.delete(); tmp.renameTo(f) }
            trim()
        }
    }

    /** Выкидываем самые старые файлы кэша, пока суммарно не влезем в лимит. */
    fun trim() {
        val all = (dir.listFiles()?.toList() ?: emptyList()) + (File(Paths.cache, "covers").listFiles()?.toList() ?: emptyList())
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
        File(Paths.cache, "covers").listFiles()?.forEach { it.delete() }
    }
}
