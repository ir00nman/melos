package melos.core

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.doubleOrNull
import kotlinx.serialization.json.longOrNull
import java.io.File
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit

val json = Json { ignoreUnknownKeys = true; isLenient = true; explicitNulls = false; encodeDefaults = true }

/** Атомарная запись текста: временный файл в той же папке → move(REPLACE_EXISTING) без окна с удалённым файлом. */
fun atomicWriteText(file: File, text: String) {
    file.parentFile?.mkdirs()
    val tmp = File(file.parentFile, "${file.name}.${Thread.currentThread().threadId()}.tmp")
    try {
        tmp.writeText(text)
        try {
            Files.move(tmp.toPath(), file.toPath(), StandardCopyOption.REPLACE_EXISTING, StandardCopyOption.ATOMIC_MOVE)
        } catch (_: Exception) {
            Files.move(tmp.toPath(), file.toPath(), StandardCopyOption.REPLACE_EXISTING)
        }
    } finally {
        if (tmp.exists()) tmp.delete()
    }
}

// Плоское key-value хранилище в JSON-файле. Пишется в фоне, атомарно (через временный файл).
class JsonStore(private val file: File) {
    private val map: MutableMap<String, JsonElement> = if (!file.isFile) mutableMapOf() else runCatching {
        json.parseToJsonElement(file.readText()).let { it as JsonObject }.toMutableMap()
    }.getOrElse { e ->
        // битый файл сохраняем рядом, чтобы не потерять настройки без следа
        runCatching { file.copyTo(File(file.parentFile, "${file.name}.corrupt"), overwrite = true) }
        System.err.println("JsonStore(${file.name}): corrupt JSON (${e.message}), backed up")
        mutableMapOf()
    }

    @Synchronized fun keys(): Set<String> = map.keys.toSet()
    @Synchronized operator fun contains(key: String) = key in map
    @Synchronized fun raw(key: String): JsonElement? = map[key]

    fun string(key: String): String? = (raw(key) as? JsonPrimitive)?.contentOrNull
    fun long(key: String): Long? = (raw(key) as? JsonPrimitive)?.longOrNull
    fun double(key: String): Double? = (raw(key) as? JsonPrimitive)?.doubleOrNull
    fun bool(key: String): Boolean? = (raw(key) as? JsonPrimitive)?.booleanOrNull

    @Synchronized fun put(key: String, value: JsonElement?) {
        if (value == null) map.remove(key) else map[key] = value
        save()
    }

    fun put(key: String, value: String?) = put(key, value?.let(::JsonPrimitive))
    fun put(key: String, value: Number?) = put(key, value?.let(::JsonPrimitive))
    fun put(key: String, value: Boolean?) = put(key, value?.let(::JsonPrimitive))

    @Synchronized fun removeAll(predicate: (String) -> Boolean) {
        map.keys.filter(predicate).forEach(map::remove)
        save()
    }

    private fun save() {
        val text = json.encodeToString(JsonObject.serializer(), JsonObject(map.toMap()))
        runCatching {
            writer.execute {
                runCatching { atomicWriteText(file, text) }
            }
        }
    }

    companion object {
        private val writer = Executors.newSingleThreadExecutor { Thread(it, "melos-store").apply { isDaemon = true } }

        init {
            Runtime.getRuntime().addShutdownHook(Thread({ flush() }, "melos-store-flush"))
        }

        /** Дождаться всех поставленных в очередь записей (вызывается при выходе). */
        fun flush() {
            runCatching { writer.submit {}.get(2, TimeUnit.SECONDS) }
        }
    }
}

// Общие настройки приложения.
object Settings {
    val store = JsonStore(Paths.file("settings.json"))
}
