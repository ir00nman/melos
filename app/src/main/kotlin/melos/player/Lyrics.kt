package melos.player

/** Строка синхронного текста: когда начинается (мс от начала трека) и что поётся. */
class LyricLine(val ms: Long, val text: String)

object Lyrics {
    private val tag = Regex("""\[(\d{1,3}):(\d{2})(?:[.:](\d{1,3}))?]""")

    /** Разбор LRC («[mm:ss.xx] текст», допускаются несколько меток на строку). Служебные теги ([ar:], [ti:]) пропускаются. */
    fun parseLrc(lrc: String): List<LyricLine> {
        val out = ArrayList<LyricLine>()
        for (raw in lrc.lineSequence()) {
            val marks = tag.findAll(raw).toList()
            if (marks.isEmpty()) continue
            val text = raw.substring(marks.last().range.last + 1).trim()
            for (m in marks) {
                val frac = m.groupValues[3]
                val msFrac = if (frac.isEmpty()) 0L else (frac.padEnd(3, '0').take(3)).toLong()
                out += LyricLine(m.groupValues[1].toLong() * 60_000 + m.groupValues[2].toLong() * 1000 + msFrac, text)
            }
        }
        return out.sortedBy { it.ms }
    }
}
