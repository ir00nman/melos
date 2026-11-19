package melos.host

import com.sun.jna.Callback
import com.sun.jna.Function
import com.sun.jna.Library
import com.sun.jna.Memory
import com.sun.jna.Native
import com.sun.jna.NativeLibrary
import com.sun.jna.Pointer
import com.sun.jna.ptr.PointerByReference
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.onEach
import kotlinx.coroutines.launch

// macOS: Melos для системы — медиаплеер: MPNowPlayingInfoCenter (название, исполнитель, альбом, обложка,
// длительность, позиция) и MPRemoteCommandCenter (play/pause/toggle, дальше/назад, перемотка, лайк).
// Работает и при неактивном окне. CGEventTap (MacMediaHub) остаётся рядом: он ловит медиа-клавиши
// даже там, где системная команда до нас не доходит.
// addTarget и обложка принимают ObjC-блоки — собираем глобальные блоки руками по ABI блока.
object MacNowPlaying {
    private const val TAG = "NowPlaying"
    private const val UTF8 = 0x08000166

    private interface ObjC : Library {
        fun objc_getClass(name: String): Pointer?
        fun sel_registerName(name: String): Pointer?
    }
    private interface CF : Library {
        fun CFStringCreateWithCString(alloc: Pointer?, s: String, enc: Int): Pointer?
    }
    private interface IOKit : Library {
        fun IOPMAssertionCreateWithName(type: Pointer, level: Int, reason: Pointer, id: PointerByReference): Int
        fun IOPMAssertionRelease(id: Int): Int
    }

    private var objc: ObjC? = null
    private var cf: CF? = null
    private var iok: IOKit? = null
    private var msgSend: Function? = null

    private fun cls(n: String) = objc?.objc_getClass(n)
    private fun sel(n: String) = objc?.sel_registerName(n)
    private fun send(o: Pointer?, s: Pointer?, vararg a: Any?): Pointer? =
        msgSend?.invoke(Pointer::class.java, arrayOf(o, s, *a)) as? Pointer?
    private fun sendDouble(o: Pointer?, s: Pointer?, vararg a: Any?): Double =
        msgSend?.invoke(Double::class.java, arrayOf(o, s, *a)) as? Double ?: 0.0
    private fun sendLong(o: Pointer?, s: Pointer?, vararg a: Any?): Long =
        msgSend?.invoke(Long::class.java, arrayOf(o, s, *a)) as? Long ?: 0L

    private fun nsstr(s: String): Pointer? = send(cls("NSString"), sel("stringWithUTF8String:"), s)
    private fun num(d: Double): Pointer? = send(cls("NSNumber"), sel("numberWithDouble:"), d)

    private val globalBlockIsa: Pointer? by lazy {
        listOf("libSystem.B.dylib", "libsystem_blocks.dylib").firstNotNullOfOrNull { lib ->
            runCatching { NativeLibrary.getInstance(lib).getGlobalVariableAddress("_NSConcreteGlobalBlock") }.getOrNull()
        }
    }

    // блоки и калбеки должны жить столько, сколько зарегистрированы команды
    private val kept = mutableListOf<Any>()

    /** ObjC-блок без захватов, собранный по ABI: isa = _NSConcreteGlobalBlock, invoke = трамплин JNA-калбека. */
    private fun block(cb: Callback): Pointer? {
        val isa = globalBlockIsa ?: return null
        val invoke = com.sun.jna.CallbackReference.getFunctionPointer(cb) ?: return null
        val desc = Memory(16); desc.setLong(0, 0); desc.setLong(8, 32)   // (reserved, size)
        val b = Memory(32)
        b.setPointer(0, isa)
        b.setInt(8, 0x10000000); b.setInt(12, 0)                        // BLOCK_IS_GLOBAL (1<<28)
        b.setPointer(16, invoke)
        b.setPointer(24, desc)
        kept += b; kept += desc; kept += cb
        return b
    }

    private fun loadFramework(name: String) = runCatching {
        NativeLibrary.getInstance("/System/Library/Frameworks/$name.framework/$name")
    }.getOrNull()

    // --- Now Playing ---

    private var center: Pointer? = null
    private var artwork: Pointer? = null
    @Volatile private var artworkFor: String? = null
    private var lastSentAt = 0L
    private var lastKey = ""
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

    /** true — команды системы зарегистрированы: медиа-клавиши идут через них, CGEventTap не нужен. */
    fun init(): Boolean {
        if (!melos.core.Paths.isMac || System.getenv("MELOS_NOWPLAYING") == "0") return false
        return runCatching { bootstrap() }.onFailure { Log.w(TAG, "недоступен: ${it.message}") }.getOrDefault(false)
    }

    private fun bootstrap(): Boolean {
        objc = Native.load("objc", ObjC::class.java)
        cf = Native.load("CoreFoundation", CF::class.java)
        msgSend = NativeLibrary.getInstance("objc").getFunction("objc_msgSend")
        if (loadFramework("MediaPlayer") == null) { Log.w(TAG, "MediaPlayer не загрузился"); return false }
        center = send(cls("MPNowPlayingInfoCenter"), sel("defaultCenter"))
        if (center == null) { Log.w(TAG, "MPNowPlayingInfoCenter недоступен"); return false }

        val cc = send(cls("MPRemoteCommandCenter"), sel("sharedCommandCenter"))
        var commands = false
        if (cc != null) {
            // NSException из Java не поймать: каждый селектор проверяем, прежде чем звать
            fun responds(c: String, selName: String) =
                sendLong(cls(c), sel("instancesRespondToSelector:"), sel(selName)) and 0xffL == 1L
            fun cmd(name: String, body: (Pointer?) -> Long) {
                if (!responds("MPRemoteCommand", "addTargetWithHandler:")) return
                val command = send(cc, sel(name)) ?: return
                val cb = object : Callback {
                    fun invoke(self: Long, event: Pointer?): Long =
                        runCatching { body(event) }.getOrElse { Log.w(TAG, "$name: ${it.message}"); -1 }
                }
                val b = block(cb) ?: return
                send(command, sel("addTargetWithHandler:"), b)
            }
            cmd("togglePlayPauseCommand") { melos.player.Player.toggle(); 0L }
            cmd("playCommand") { if (melos.player.Player.status.value != melos.player.Status.PLAYING) melos.player.Player.toggle(); 0L }
            cmd("pauseCommand") { if (melos.player.Player.status.value == melos.player.Status.PLAYING) melos.player.Player.toggle(); 0L }
            cmd("nextTrackCommand") { melos.player.Player.next(); 0L }
            cmd("previousTrackCommand") { melos.player.Player.prev(); 0L }
            cmd("changePlaybackPositionCommand") { ev ->
                val sec = ev?.let { sendDouble(it, sel("positionTime")) } ?: return@cmd 0L
                melos.player.Player.seek((sec * 1000).toLong()); 0L
            }
            cmd("likeCommand") { melos.player.Player.current.value?.let { melos.player.Player.toggleLike(it) }; 0L }
            commands = true
            Log.i(TAG, "команды зарегистрированы")
        }
        iok = runCatching { Native.load("IOKit", IOKit::class.java) }.getOrNull()
        if (iok == null) Log.w(TAG, "IOKit не загрузился — сна не держим")
        watch()
        Log.i(TAG, "Now Playing готов")
        return commands
    }

    private fun watch() {
        val P = melos.player.Player
        scope.launch {
            combine(P.current, P.status, P.time, P.length) { t, s, time, len ->
                val playing = s == melos.player.Status.PLAYING
                setPlaying(playing)
                if (t != null && artworkFor != t.mediaId) fetchArtwork(t)
                val now = System.currentTimeMillis()
                val key = "${t?.mediaId}|$playing"
                if (now - lastSentAt > 900 || key != lastKey) {
                    lastSentAt = now; lastKey = key
                    updateInfo(t, playing, time, len)
                }
            }.collect { _ -> }
        }
    }

    private fun updateInfo(t: com.badmanners.murglar.lib.core.model.track.BaseTrack?, playing: Boolean, positionMs: Long, lengthMs: Long) {
        val c = center ?: return
        runCatching {
            val d = send(cls("NSMutableDictionary"), sel("dictionary")) ?: return@runCatching
            fun put(k: String, v: Pointer?) { if (v != null) send(d, sel("setObject:forKey:"), v, nsstr(k)) }
            t?.let {
                put("title", nsstr(it.fullTitle))
                put("artist", nsstr(it.artists))
                it.albumName?.let { a -> put("albumTitle", nsstr(a)) }
                if (it.durationMs > 0) put("duration", num(it.durationMs / 1000.0))
            }
            put("elapsedPlaybackTime", num(positionMs / 1000.0))
            put("playbackRate", num(if (playing) 1.0 else 0.0))
            artwork?.let { put("artwork", it) }
            send(c, sel("setNowPlayingInfo:"), d)
        }.onFailure { Log.w(TAG, "updateInfo: ${it.message}") }
    }

    /** Обложка для панели: грузим картинку и оборачиваем в MPMediaItemArtwork (класс есть не везде — тогда без обложки). */
    private fun fetchArtwork(t: com.badmanners.murglar.lib.core.model.track.BaseTrack) {
        artworkFor = t.mediaId
        val url = t.bigCoverUrl ?: t.smallCoverUrl ?: return
        scope.launch {
            runCatching {
                val bytes = java.net.http.HttpClient.newHttpClient().send(
                    java.net.http.HttpRequest.newBuilder(java.net.URI(url))
                        .header("User-Agent", "Mozilla/5.0 Melos").build(),
                    java.net.http.HttpResponse.BodyHandlers.ofByteArray()).body()
                artwork = makeArtwork(bytes)
                lastSentAt = 0L                                   // следующий кадр отправит инфо уже с обложкой
            }.onFailure { Log.w(TAG, "обложка: ${it.message}") }
        }
    }

    private fun makeArtwork(bytes: ByteArray): Pointer? {
        val artCls = cls("MPMediaItemArtwork") ?: run { Log.i(TAG, "MPMediaItemArtwork в системе нет — панель без обложки"); return null }
        val buf = Memory(bytes.size.toLong()); buf.write(0, bytes, 0, bytes.size)
        val data = send(cls("NSData"), sel("dataWithBytes:length:"), buf, bytes.size.toLong()) ?: return null
        // UIImage есть на новых macOS, на остальных — NSImage
        val img = send(cls("UIImage"), sel("imageWithData:"), data)
            ?: send(cls("NSImage"), sel("alloc"))?.let { send(it, sel("initWithData:"), data) }
            ?: return null
        val artCb = object : Callback {
            fun invoke(self: Long, sel: Long, w: Double, h: Double): Pointer? = img   // CGSize по значению, размеры игнорируем
        }
        val blk = block(artCb) ?: return null
        val art = send(artCls, sel("alloc")) ?: return null
        // CGSize идёт по значению: на arm64 — два double в векторных регистрах, на x86_64 — два целых
        val sizeArgs: Array<Any> = if (melos.core.Paths.isMac && System.getProperty("os.arch") == "aarch64")
            arrayOf(64.0, 64.0) else arrayOf(java.lang.Double.doubleToLongBits(64.0), java.lang.Double.doubleToLongBits(64.0))
        return send(art, sel("initWithBoundsSize:requestHandler:"), *sizeArgs, blk)
    }

    // --- сон: пока играет — системе нельзя засыпать, на паузе отпускаем ---

    private var assertionId = 0
    private var asserted = false

    private fun setPlaying(on: Boolean) {
        val k = iok ?: return
        if (on == asserted) return
        asserted = on
        runCatching {
            if (on) {
                val type = cf!!.CFStringCreateWithCString(null, "NoIdleSleep", UTF8) ?: return
                val reason = cf!!.CFStringCreateWithCString(null, "Melos играет музыку", UTF8) ?: return
                val id = PointerByReference()
                val hr = k.IOPMAssertionCreateWithName(type, 255, reason, id)
                if (hr == 0) assertionId = id.value.getInt(0) else Log.w(TAG, "assertion: hr=$hr")
            } else if (assertionId != 0) {
                k.IOPMAssertionRelease(assertionId); assertionId = 0
            }
        }.onFailure { Log.w(TAG, "сон: ${it.message}") }
    }
}
