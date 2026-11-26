package melos.host

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import melos.core.Settings
import java.net.InetSocketAddress
import java.net.Socket

// сеть нужна для офлайн-приоритетов; Яндекс может лежать при рабочем интернете — проверяем три хоста по TCP:443
object NetStatus {
    private val hosts = listOf("api.music.yandex.net", "api.vk.com", "soundcloud.com")

    val offline = MutableStateFlow(Settings.store.bool("offline.manual") == true)

    private var _manualOffline by mutableStateOf(Settings.store.bool("offline.manual") == true)

    /** Ручной режим: true — сеть считается недоступной, что бы ни было на самом деле. */
    var manualOffline: Boolean
        get() = _manualOffline
        set(v) {
            _manualOffline = v
            Settings.store.put("offline.manual", v)
            if (v) offline.value = true else { offline.value = false; recheck() }
        }

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

    /** Асинхронная перепроверка — безопасно звать из UI. */
    fun recheck() {
        scope.launch { recheckBlocking() }
    }

    suspend fun recheckBlocking() = withContext(Dispatchers.IO) {
        if (manualOffline) { offline.value = true; return@withContext }
        // TCP connect на 443 вместо InetAddress.isReachable (ICMP/порт 7 часто закрыты фаерволом и без root)
        val reachable = hosts.any { host ->
            runCatching { Socket().use { it.connect(InetSocketAddress(host, 443), 1500) }; true }.getOrDefault(false)
        }
        offline.value = manualOffline || !reachable
    }

    /** Периодическая проверка — стартует раз в жизни приложения. */
    fun start() {
        scope.launch {
            recheckBlocking()
            while (isActive) {
                delay(30_000)
                recheckBlocking()
            }
        }
    }
}
