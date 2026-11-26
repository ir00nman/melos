package melos.download

import kotlinx.serialization.Serializable
import kotlinx.serialization.builtins.MapSerializer
import kotlinx.serialization.builtins.serializer
import kotlinx.serialization.json.Json
import melos.core.Paths
import melos.library.Snap
import java.io.File

// Постоянный индекс загрузок: mediaId -> файл и слепок трека. Даёт «скачано» в списках,
// офлайн-игру с диска и офлайн-Медиатеку. Файл читается один раз; битые записи
// (файл пропал) выбрасываются при обращении.
object DownloadIndex {
    @Serializable
    class Entry(val path: String, val snap: Snap)

    private val json = Json { ignoreUnknownKeys = true }
    private val serializer = MapSerializer(String.serializer(), Entry.serializer())

    // подменяемо для тестов
    @Volatile internal var file: File = Paths.file("download-index.json")

    private val lock = Any()
    private var map: MutableMap<String, Entry> = load()

    private fun load(): MutableMap<String, Entry> = runCatching {
        json.decodeFromString(serializer, file.readText())
            .filterValues { File(it.path).isFile }
            .toMutableMap()
    }.getOrDefault(mutableMapOf())

    private fun saveLocked() = runCatching {
        melos.core.atomicWriteText(file, json.encodeToString(serializer, map.toMap()))
    }.onFailure { melos.host.Log.w("DownloadIndex", "save: ${it.message}") }

    /** Запись трека, если файл ещё лежит на диске. */
    fun get(mediaId: String): Entry? = synchronized(lock) {
        val e = map[mediaId] ?: return null
        if (File(e.path).isFile) e else { map.remove(mediaId); saveLocked(); null }
    }

    fun has(mediaId: String): Boolean = get(mediaId) != null

    fun add(mediaId: String, file: File, snap: Snap) = synchronized(lock) {
        map[mediaId] = Entry(file.path, snap); saveLocked()
    }

    fun remove(mediaId: String) = synchronized(lock) {
        if (map.remove(mediaId) != null) saveLocked()
    }

    /** Все живые записи (файл существует). */
    fun all(): List<Entry> = synchronized(lock) {
        val dead = map.entries.filter { !File(it.value.path).isFile }.map { it.key }
        if (dead.isNotEmpty()) { dead.forEach(map::remove); saveLocked() }
        map.values.toList()
    }

    /** Кто из индекса занимает этот путь: тот же mediaId — «уже скачано», чужой — нужен суффикс. */
    fun ownerOf(path: String): String? = synchronized(lock) {
        val e = map.entries.firstOrNull { it.value.path == path } ?: return null
        if (File(e.value.path).isFile) e.key else { map.remove(e.key); saveLocked(); null }
    }

    /** Тесты: перечитать с диска. */
    internal fun reload() = synchronized(lock) {
        map = load()
    }
}
