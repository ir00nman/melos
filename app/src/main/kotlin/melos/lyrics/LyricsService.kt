package melos.lyrics

import com.badmanners.murglar.lib.core.model.tag.Lyrics
import com.badmanners.murglar.lib.core.model.track.BaseTrack
import kotlinx.coroutines.CancellationException
import melos.host.Log
import melos.host.Services

// Текст: сначала у самого сервиса (как в Murglar), затем у плагинов-поставщиков текстов, первым — LRCLIB.
object LyricsService {
    private val cache = object : LinkedHashMap<String, Lyrics?>(64, 0.75f, true) {
        override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, Lyrics?>?) = size > 64
    }

    suspend fun find(track: BaseTrack): Lyrics? {
        synchronized(cache) { if (cache.containsKey(track.mediaId)) return cache[track.mediaId] }
        val murglar = Services.forTrack(track)?.murglar
        var anyError = false
        val own = murglar?.takeIf {
            try { it.hasLyrics(track) } catch (e: CancellationException) { throw e } catch (_: Throwable) { false }
        }?.let { m ->
            try { m.getLyrics(track) } catch (e: CancellationException) { throw e } catch (e: Throwable) {
                anyError = true; Log.d("Lyrics", "${m.id}: ${e.message}"); null
            }
        }
        var best: Lyrics? = own
        if (best?.hasSynced != true) {
            for (p in Services.lyricsProviders.value) {
                val cand = try { p.searchLyrics(track)?.lyrics } catch (e: CancellationException) { throw e } catch (e: Throwable) {
                    anyError = true; Log.d("Lyrics", "${p.id}: ${e.message}"); null
                } ?: continue
                if (cand.hasSynced) { best = cand; break }
                if (best == null) best = cand
            }
        }
        // при временной ошибке сети не кэшируем null навсегда
        if (best != null || !anyError) synchronized(cache) { cache[track.mediaId] = best }
        return best
    }
}
