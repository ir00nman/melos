package melos.host

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import com.badmanners.murglar.lib.core.model.node.Node
import melos.core.Paths
import java.io.File
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.util.concurrent.Executors

// Закреплённое (разделы, плейлисты, альбомы — «Закрепить» в меню страницы) и последний открытый раздел.
// Узлы сериализуемы (java.io.Serializable) — живём одним файлом на каждое хранилище.
object Pins {
    private val writer = Executors.newSingleThreadExecutor { Thread(it, "melos-pins").apply { isDaemon = true } }

    val list = mutableStateListOf<Node>().apply { addAll(loadList("pins.bin")) }

    /** Последний открытый раздел — плитка «продолжить обзор» на Главной. */
    var last: Node? by mutableStateOf(loadNode("last-node.bin"))
        private set

    fun pinned(node: Node) = list.any { it.nodePath == node.nodePath }

    fun toggle(node: Node) {
        if (pinned(node)) list.removeAll { it.nodePath == node.nodePath } else list += node
        save("pins.bin", ArrayList(list))
    }

    fun rememberLast(node: Node) {
        last = node
        save("last-node.bin", node)
    }

    private fun loadNode(name: String): Node? = runCatching {
        java.io.ObjectInputStream(Paths.file(name).inputStream().buffered(1 shl 16)).use { it.readObject() as? Node }
    }.getOrNull()

    private fun loadList(name: String): List<Node> = runCatching {
        java.io.ObjectInputStream(Paths.file(name).inputStream().buffered(1 shl 16)).use {
            when (val obj = it.readObject()) {
                is List<*> -> obj.filterIsInstance<Node>()
                is Node -> listOf(obj)
                else -> emptyList()
            }
        }
    }.getOrDefault(emptyList())

    private fun save(name: String, value: Any) {
        writer.execute {
            runCatching {
                val f = Paths.file(name)
                val tmp = File(f.parentFile, "$name.tmp")
                java.io.ObjectOutputStream(tmp.outputStream().buffered(1 shl 16)).use { it.writeObject(value) }
                try {
                    Files.move(tmp.toPath(), f.toPath(), StandardCopyOption.REPLACE_EXISTING, StandardCopyOption.ATOMIC_MOVE)
                } catch (_: Exception) {
                    Files.move(tmp.toPath(), f.toPath(), StandardCopyOption.REPLACE_EXISTING)
                }
            }
        }
    }
}
