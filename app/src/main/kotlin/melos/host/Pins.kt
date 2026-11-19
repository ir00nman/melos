package melos.host

import androidx.compose.runtime.mutableStateListOf
import com.badmanners.murglar.lib.core.model.node.Node
import melos.core.Paths

// Закреплённое (разделы, плейлисты, альбомы — «Закрепить» в меню страницы) и последний открытый раздел.
// Узлы сериализуемы (java.io.Serializable) — живём одним файлом на каждое хранилище.
object Pins {
    private val restored = load("pins.bin")
    val list = mutableStateListOf<Node>().apply { restored?.let { add(it) } }

    /** Последний открытый раздел — плитка «продолжить обзор» на Главной. */
    var last: Node? = load("last-node.bin")
        private set

    fun pinned(node: Node) = list.any { it.nodePath == node.nodePath }

    fun toggle(node: Node) {
        if (pinned(node)) list.removeAll { it.nodePath == node.nodePath } else list += node
        save("pins.bin", list.toList())
    }

    fun rememberLast(node: Node) {
        last = node
        save("last-node.bin", node)
    }

    private fun load(name: String): Node? = runCatching {
        java.io.ObjectInputStream(Paths.file(name).inputStream().buffered(1 shl 16)).use { it.readObject() as? Node }
    }.getOrNull()

    private fun save(name: String, value: Any) {
        runCatching {
            val f = Paths.file(name)
            val tmp = java.io.File(f.parentFile, "$name.tmp")
            java.io.ObjectOutputStream(tmp.outputStream().buffered(1 shl 16)).use { it.writeObject(value) }
            if (!tmp.renameTo(f)) { f.delete(); tmp.renameTo(f) }
        }
    }
}
