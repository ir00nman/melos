package melos.search

import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.doubleOrNull
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import melos.builtin.getJson
import melos.core.json
import melos.host.HttpNetwork
import melos.host.Log
import java.util.concurrent.ConcurrentHashMap

/**
 * Поиск песен по строчке из текста (LRCLIB API — открытый, без ключей).
 * Возвращает треки с найденным фрагментом текста (приоритет тем, где совпало именно в тексте песни).
 */
object LyricSearch {
    data class Hit(
        val title: String,
        val artist: String,
        val album: String?,
        val durationMs: Long,
        val snippet: String,
        val inLyrics: Boolean,
    )

    private val cache = ConcurrentHashMap<String, List<Hit>>()
    private val timeTag = Regex("""\[\d{1,3}:\d{2}(?:[.:]\d{1,3})?]""")
    private val nonWord = Regex("(?U)[^\\p{L}\\p{N}]+")

    private fun norm(s: String) = s.lowercase().replace('ё', 'е').replace(nonWord, " ").trim()

    suspend fun search(query: String, limit: Int = 12): List<Hit> {
        val q = query.trim()
        if (q.length < 3) return emptyList()
        val key = norm(q)
        if (key.length < 3) return emptyList()
        cache[key]?.let { return it.take(limit) }

        val el = runCatching {
            HttpNetwork.getJson("https://lrclib.net/api/search", mapOf("q" to q))
        }.onFailure { Log.w("LyricSearch", "lrclib: ${it.message}") }.getOrNull() ?: return emptyList()

        val arr = runCatching { el.jsonArray }.getOrNull() ?: return emptyList()
        val hits = parseArray(arr, q)
        if (hits.isNotEmpty()) {
            if (cache.size > 64) cache.clear()
            cache[key] = hits
        }
        return hits.take(limit)
    }

    internal fun parseResponse(body: String, query: String): List<Hit> {
        val arr = runCatching { json.parseToJsonElement(body).jsonArray }.getOrNull() ?: return emptyList()
        return parseArray(arr, query)
    }

    private fun parseArray(arr: JsonArray, query: String): List<Hit> {
        val qNorm = norm(query)
        val qWords = qNorm.split(' ').filter { it.length >= 2 }
        if (qWords.isEmpty()) return emptyList()

        val seen = HashSet<String>()
        val scored = ArrayList<Pair<Int, Hit>>()

        for (el in arr) {
            val o = runCatching { el.jsonObject }.getOrNull() ?: continue
            val title = o.str("trackName")?.trim()?.takeIf { it.isNotEmpty() } ?: continue
            val artist = o.str("artistName")?.trim()?.takeIf { it.isNotEmpty() } ?: continue
            val album = o.str("albumName")?.trim()?.takeIf { it.isNotEmpty() }
            val durMs = ((o["duration"]?.jsonPrimitive?.doubleOrNull ?: 0.0) * 1000.0).toLong()
            val plain = o.str("plainLyrics")?.takeIf { it.isNotBlank() }
                ?: o.str("syncedLyrics")?.let { timeTag.replace(it, "") }?.takeIf { it.isNotBlank() }
                ?: continue

            val dedup = "${norm(artist)}|${norm(title)}"
            if (!seen.add(dedup)) continue

            val match = extractSnippet(plain, qNorm, qWords)
            val titleArtistNorm = "${norm(artist)} ${norm(title)}"
            val inMetaOnly = !match.matched && qWords.all { it in titleArtistNorm }
            if (!match.matched && !inMetaOnly) continue

            val score = match.score + if (match.matched) 100 else 0
            scored += score to Hit(title, artist, album, durMs, match.snippet, match.matched)
        }
        return scored.sortedByDescending { it.first }.map { it.second }
    }

    internal data class SnippetMatch(val snippet: String, val score: Int, val matched: Boolean)

    internal fun extractSnippet(plainLyrics: String, qNorm: String, qWords: List<String>): SnippetMatch {
        val lines = plainLyrics.lineSequence().map { it.trim() }.filter { it.isNotEmpty() }.toList()
        if (lines.isEmpty()) return SnippetMatch("", 0, false)

        // 1) Точное вхождение фразы внутри одной строки или на стыке двух соседних строк
        for (i in lines.indices) {
            val n1 = norm(lines[i])
            if (qNorm.length >= 4 && qNorm in n1) {
                return SnippetMatch(lines[i], 200, true)
            }
            if (i + 1 < lines.size) {
                val pairNorm = "$n1 ${norm(lines[i + 1])}"
                if (qNorm.length >= 5 && qNorm in pairNorm) {
                    return SnippetMatch("${lines[i]} / ${lines[i + 1]}", 180, true)
                }
            }
        }

        // 2) Лучшее окно из 1–2 строк по числу совпавших слов запроса
        var bestScore = 0
        var bestText = ""
        for (i in lines.indices) {
            val l1 = lines[i]
            val n1 = norm(l1)
            val c1 = qWords.count { it in n1 }
            if (c1 > bestScore) { bestScore = c1; bestText = l1 }
            if (i + 1 < lines.size) {
                val pairNorm = "$n1 ${norm(lines[i + 1])}"
                val c2 = qWords.count { it in pairNorm }
                if (c2 > c1 && c2 > bestScore) { bestScore = c2; bestText = "$l1 / ${lines[i + 1]}" }
            }
        }

        val minNeeded = if (qWords.size <= 2) qWords.size else ((qWords.size * 2 + 2) / 3).coerceAtLeast(2)
        val matched = bestScore >= minNeeded
        val fallback = lines.firstOrNull().orEmpty()
        return SnippetMatch(if (matched) bestText else fallback, bestScore * 20, matched)
    }

    private fun JsonObject.str(key: String): String? =
        runCatching { this[key]?.jsonPrimitive?.content }.getOrNull()?.takeIf { it != "null" }
}
