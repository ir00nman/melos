package melos.host

import com.sun.jna.Callback
import com.sun.jna.CallbackReference
import com.sun.jna.Function
import com.sun.jna.Library
import com.sun.jna.Memory
import com.sun.jna.Native
import com.sun.jna.Pointer
import com.sun.jna.platform.win32.Kernel32 as WinKernel32
import com.sun.jna.platform.win32.User32
import com.sun.jna.platform.win32.WinDef
import com.sun.jna.platform.win32.WinUser
import com.sun.jna.ptr.PointerByReference
import com.sun.jna.win32.StdCallLibrary
import com.sun.jna.win32.W32APIOptions
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.launch
import melos.core.Settings
import java.io.File
import java.net.URI
import java.net.http.HttpClient
import java.net.http.HttpRequest
import java.net.http.HttpResponse
import java.security.MessageDigest
import java.time.Duration
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.LinkedBlockingQueue

// Windows:
//  1) Глобальные медиа-клавиши (Play/Pause, Next, Prev, Stop) — RegisterHotKey с фоллбэком на WH_KEYBOARD_LL,
//     работают даже когда окно свернуто или не в фокусе (и с наушников/мультимедийных клавиатур).
//  2) SystemMediaTransportControls (WinRT поверх JNA) — название, исполнитель, альбом, обложка и кнопки в системном оверлее.
//  3) Блокировка сна (SetThreadExecutionState) пока музыка играет.
object WinMediaHub {
    private const val TAG = "Smtc"
    private const val S_OK = 0
    private val E_NOINTERFACE = 0x80004002.toInt()
    private const val MOD_NOREPEAT = 0x4000
    private const val VK_MEDIA_NEXT_TRACK = 0xB0
    private const val VK_MEDIA_PREV_TRACK = 0xB1
    private const val VK_MEDIA_STOP = 0xB2
    private const val VK_MEDIA_PLAY_PAUSE = 0xB3
    private const val WM_HOTKEY = 0x0312
    private const val WM_KEYDOWN = 0x0100
    private const val WM_SYSKEYDOWN = 0x0104
    private const val WM_QUIT = 0x0012

    // IID интерфейсов — из метаданных Windows SDK (windows-rs .rdl); ленивые, чтобы класс безопасно грузился на любой ОС
    private val IID_IUNKNOWN by lazy { guid("00000000-0000-0000-c000-000000000046") }
    private val IID_SMTC by lazy { guid("99fa3ff4-1742-42a6-902e-087d41f965ec") }
    private val IID_SMTC_INTEROP by lazy { guid("ddb0472d-c911-4a1f-86d9-dc3d71a95f5a") }
    private val IID_STREAM_REF_STATICS by lazy { guid("857309dc-3fbf-4e7d-986f-ef3b1a07a964") }
    private val IID_URI_FACTORY by lazy { guid("44a9796f-723e-4fdf-a218-033e75b0c084") }

    // GUID параметризованного TypedEventHandler<SMTC, SMTCButtonPressedEventArgs> — считаем по правилу pinterface
    private val IID_BUTTON_HANDLER by lazy {
        typedHandlerGuid(
            "rc(Windows.Media.SystemMediaTransportControls;{99fa3ff4-1742-42a6-902e-087d41f965ec})",
            "rc(Windows.Media.SystemMediaTransportControlsButtonPressedEventArgs;{b7f47116-a56f-4dc8-9e11-92031f4a87c2})"
        )
    }

    private interface Combase : Library {
        fun WindowsCreateString(src: String, len: Int, out: PointerByReference): Int
        fun WindowsDeleteString(h: Pointer): Int
        fun RoGetActivationFactory(classId: Pointer, iid: Pointer, factory: PointerByReference): Int
    }
    private interface Ole32Lite : Library { fun CoInitializeEx(reserved: Pointer?, mode: Int): Int }
    private interface Kernel32Lite : Library { fun SetThreadExecutionState(flags: Int): Int }

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val http = HttpClient.newBuilder()
        .followRedirects(HttpClient.Redirect.NORMAL)
        .connectTimeout(Duration.ofSeconds(10))
        .build()

    private var combase: Combase? = null
    private var kernel32: Kernel32Lite? = null
    private var smtc: Pointer? = null
    private var updater: Pointer? = null
    private val hub = LinkedBlockingQueue<Runnable>()
    private val kept = mutableListOf<Any>()
    private var artwork: Pointer? = null
    private var coverFetchedFor: String? = null
    private var smtcThread: Thread? = null
    @Volatile private var keyThreadId = 0
    @Volatile private var started = false
    @Volatile private var running = false
    @Volatile private var llHookProc: WinUser.LowLevelKeyboardProc? = null   // удерживаем от GC
    private val lastActionAt = ConcurrentHashMap<String, Long>()

    fun init(hwndGetter: () -> Long) {
        if (!melos.core.Paths.isWindows || Settings.store.bool("mediakeys.enabled") == false) return
        if (started) return
        started = true
        runCatching {
            // медиа-клавиши регистрируем независимо от SMTC, чтобы работали всегда
            registerMediaKeys()
            if (System.getenv("MELOS_SMTC") == "0") return
            combase = Native.load("combase", Combase::class.java, W32APIOptions.UNICODE_OPTIONS)
            kernel32 = Native.load("kernel32", Kernel32Lite::class.java)
            running = true
            smtcThread = Thread({
                runCatching {
                    val ole = Native.load("ole32", Ole32Lite::class.java)
                    ole.CoInitializeEx(null, 0)                             // COINIT_MULTITHREADED
                    initSmtc(hwndGetter)
                }.onFailure { Log.w(TAG, "SMTC не поднялся: ${it.message}") }
                // единый поток-потребитель очереди COM/сна (SetThreadExecutionState привязан к потоку)
                try {
                    while (running) {
                        val task = hub.take()
                        runCatching { task.run() }.onFailure { Log.w(TAG, "task: ${it.message}") }
                    }
                } catch (_: InterruptedException) {
                    // штатное завершение
                } finally {
                    setSleep(false)
                    releaseCom(artwork); artwork = null
                    releaseCom(updater); updater = null
                    releaseCom(smtc); smtc = null
                }
            }, "melos-smtc").apply { isDaemon = true }.also { it.start() }
            watchPlayer()
        }.onFailure { Log.w(TAG, "недоступен: ${it.message}") }
    }

    fun shutdown() {
        if (!started) return
        running = false
        smtcThread?.interrupt()
        val tid = keyThreadId
        if (tid != 0) runCatching { User32.INSTANCE.PostThreadMessage(tid, WM_QUIT, WinDef.WPARAM(0), WinDef.LPARAM(0)) }
    }

    private fun initSmtc(hwndGetter: () -> Long) {
        val c = combase ?: return
        val factory = PointerByReference()
        val hrFactory = withHString("Windows.Media.SystemMediaTransportControls") { clsId ->
            c.RoGetActivationFactory(clsId, IID_SMTC_INTEROP, factory)
        } ?: return
        if (hrFactory != S_OK || factory.value == null) {
            Log.w(TAG, "RoGetActivationFactory не дал interop: hr=0x%08x".format(hrFactory)); return
        }
        val interop = factory.value
        try {
            val hwnd = hwndGetter()
            if (hwnd == 0L) { Log.w(TAG, "окно не найдено — SMTC выключен"); return }
            val smtcRef = PointerByReference()
            val vfn = interop.getPointer(0).getPointer((6 * Native.POINTER_SIZE).toLong())
            val hr = Function.getFunction(vfn, Function.ALT_CONVENTION)
                .invoke(Int::class.java, arrayOf(interop, Pointer.createConstant(hwnd), IID_SMTC, smtcRef)) as Int
            if (hr != S_OK || smtcRef.value == null) { Log.w(TAG, "GetForWindow: hr=0x%08x".format(hr)); return }
            smtc = smtcRef.value
            setup()
        } finally {
            releaseCom(interop)
        }
    }

    /** Единый антидребезг: исключает двойное срабатывание, если нажатие пришло и из SMTC, и из хоткея. */
    private fun trigger(name: String, action: () -> Unit) {
        val now = System.currentTimeMillis()
        val prev = lastActionAt.put(name, now) ?: 0L
        if (now - prev < 180) return
        Log.i(TAG, "медиа-команда: $name")
        action()
    }

    private inline fun <T> withHString(s: String, block: (Pointer) -> T): T? {
        val c = combase ?: return null
        val out = PointerByReference()
        if (c.WindowsCreateString(s, s.length, out) != S_OK) return null
        val h = out.value ?: return null
        return try { block(h) } finally { runCatching { c.WindowsDeleteString(h) } }
    }

    // --- vtable-вызовы WinRT ---
    private fun callI(o: Pointer, idx: Int, vararg args: Any?): Int {
        val fn = o.getPointer(0).getPointer(idx.toLong() * Native.POINTER_SIZE)
        return Function.getFunction(fn, Function.ALT_CONVENTION).invoke(Int::class.java, arrayOf(o, *args)) as Int
    }
    private fun callOut(o: Pointer, idx: Int, vararg args: Any?): Pointer? {
        val out = PointerByReference()
        if (callI(o, idx, *args, out) != S_OK) return null
        return out.value
    }
    private fun releaseCom(p: Pointer?) {
        if (p != null) runCatching { callI(p, 2) }                          // IUnknown::Release
    }

    private fun setup() {
        val s = smtc ?: return
        callI(s, 13, 1.toByte())        // put_IsPlayEnabled
        callI(s, 17, 1.toByte())        // put_IsPauseEnabled
        callI(s, 25, 1.toByte())        // put_IsPreviousEnabled
        callI(s, 27, 1.toByte())        // put_IsNextEnabled
        updater = callOut(s, 8)         // get_DisplayUpdater
        // обработчик кнопок системной панели
        val delegate = makeDelegate { _, args -> onButton(args); S_OK }
        val token = Memory(8)
        callI(s, 32, delegate, token)   // add_ButtonPressed
        Log.i(TAG, "SMTC готов")
    }

    private fun onButton(args: Pointer?) {
        if (args == null) return
        val out = Memory(4)
        if (callI(args, 6, out) != S_OK) return         // args.get_Button
        val P = melos.player.Player
        when (out.getInt(0)) {
            0 -> trigger("play") { if (P.status.value != melos.player.Status.PLAYING) P.toggle() }
            1 -> trigger("pause") { if (P.status.value == melos.player.Status.PLAYING) P.toggle() }
            2 -> trigger("stop") { P.stop() }
            6 -> trigger("next") { P.next() }
            7 -> trigger("prev") { P.prev() }
        }
    }

    // --- данные трека и статус ---
    private fun watchPlayer() {
        val P = melos.player.Player
        scope.launch {
            combine(P.current, P.status) { t, s -> t to s }.collect { (t, s) ->
                hub.put {
                    val nowPlaying = s == melos.player.Status.PLAYING
                    setPlaybackStatus(s)
                    setSleep(nowPlaying)
                    if (t != null) setTrack(t)
                }
            }
        }
    }

    private fun setPlaybackStatus(s: melos.player.Status) {
        val v = when (s) {
            melos.player.Status.PLAYING -> 3; melos.player.Status.PAUSED -> 4
            melos.player.Status.IDLE, melos.player.Status.ENDED -> 0
            else -> 1
        }
        smtc?.let { callI(it, 7, v) }                    // put_PlaybackStatus
    }

    private fun setTrack(t: com.badmanners.murglar.lib.core.model.track.BaseTrack) {
        val u = updater ?: return
        runCatching {
            callI(u, 7, 1)                               // put_Type(Music)
            val music = callOut(u, 12) ?: return         // get_MusicProperties
            try {
                withHString(t.fullTitle) { callI(music, 7, it) }            // put_Title
                withHString(t.artists) { callI(music, 11, it) }             // put_Artist
                t.albumName?.let { a -> withHString(a) { callI(music, 13, it) } }   // put_AlbumTitle
            } finally {
                releaseCom(music)
            }
            fetchArtwork(t, u)
            callI(u, 17)                                 // Update
        }.onFailure { Log.w(TAG, "трек: ${it.message}") }
    }

    private fun fetchArtwork(t: com.badmanners.murglar.lib.core.model.track.BaseTrack, u: Pointer) {
        if (coverFetchedFor == t.mediaId) return
        coverFetchedFor = t.mediaId
        val url = t.bigCoverUrl ?: t.smallCoverUrl ?: return
        val expectedId = t.mediaId
        scope.launch {
            runCatching {
                val resp = http.send(
                    HttpRequest.newBuilder(URI(url)).header("User-Agent", "Mozilla/5.0 Melos").timeout(Duration.ofSeconds(15)).build(),
                    HttpResponse.BodyHandlers.ofByteArray()
                )
                if (resp.statusCode() !in 200..299 || resp.body().isEmpty()) return@runCatching
                val dir = File(melos.core.Paths.cache, "smtc-cover").apply { mkdirs() }
                val tmp = File(dir, "${melos.core.PageCache.sha(expectedId)}.jpg").apply { writeBytes(resp.body()) }
                // чистим старые временные обложки, оставляя последнюю пару
                dir.listFiles()?.sortedBy { it.lastModified() }?.dropLast(3)?.forEach { it.delete() }
                if (coverFetchedFor == expectedId) hub.put { setThumbnail(u, tmp.toPath().toUri().toString()) }
            }.onFailure { Log.w(TAG, "обложка: ${it.message}") }
        }
    }

    /** Обложка: Uri → RandomAccessStreamReference → SetThumbnail → Update. */
    private fun setThumbnail(u: Pointer, uri: String) {
        if (!running) return
        runCatching {
            val c = combase ?: return
            val refStatics = PointerByReference()
            val hr1 = withHString("Windows.Storage.Streams.RandomAccessStreamReference") {
                c.RoGetActivationFactory(it, IID_STREAM_REF_STATICS, refStatics)
            } ?: return
            if (hr1 != S_OK || refStatics.value == null) return
            val uriFactory = PointerByReference()
            val hr2 = withHString("Windows.Foundation.Uri") {
                c.RoGetActivationFactory(it, IID_URI_FACTORY, uriFactory)
            } ?: run { releaseCom(refStatics.value); return }
            if (hr2 != S_OK || uriFactory.value == null) { releaseCom(refStatics.value); return }
            var uriObj: Pointer? = null
            try {
                uriObj = withHString(uri) { callOut(uriFactory.value, 6, it) } ?: return
                val streamRef = callOut(refStatics.value, 6, uriObj) ?: return   // CreateFromUri
                callI(u, 11, streamRef)                  // put_Thumbnail
                callI(u, 17)                             // Update
                releaseCom(artwork)
                artwork = streamRef
            } finally {
                releaseCom(uriObj)
                releaseCom(uriFactory.value)
                releaseCom(refStatics.value)
            }
        }.onFailure { Log.w(TAG, "обложка SMTC: ${it.message}") }
    }

    private fun setSleep(on: Boolean) {
        kernel32?.let {
            if (on) it.SetThreadExecutionState(0x80000023.toInt())   // ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_AWAYMODE_REQUIRED
            else it.SetThreadExecutionState(0x80000000.toInt())      // ES_CONTINUOUS
        }
    }

    // --- обработчик кнопок как COM-объект (IInspectable + Invoke) ---
    private fun fnPtr(cb: Callback): Pointer {
        kept += cb
        return CallbackReference.getFunctionPointer(cb)
    }

    private fun makeDelegate(invoke: (Pointer?, Pointer?) -> Int): Pointer {
        val iidUnknown = IID_IUNKNOWN.getByteArray(0, 16)
        val iidHandler = IID_BUTTON_HANDLER.getByteArray(0, 16)
        val qi = fnPtr(object : StdCallLibrary.StdCallCallback {
            @Suppress("unused")
            fun invoke(self: Pointer, riid: Pointer, out: Pointer): Int {
                val iid = runCatching { riid.getByteArray(0, 16) }.getOrNull() ?: return E_NOINTERFACE
                if (iid.contentEquals(iidUnknown) || iid.contentEquals(iidHandler)) { out.setPointer(0, self); return S_OK }
                return E_NOINTERFACE
            }
        })
        val addRef = fnPtr(object : StdCallLibrary.StdCallCallback { @Suppress("unused") fun invoke(self: Pointer): Int = 2 })
        val release = fnPtr(object : StdCallLibrary.StdCallCallback { @Suppress("unused") fun invoke(self: Pointer): Int = 1 })
        val getIids = fnPtr(object : StdCallLibrary.StdCallCallback { @Suppress("unused") fun invoke(self: Pointer, count: Pointer, iids: Pointer): Int { count.setInt(0, 0); iids.setPointer(0, null); return S_OK } })
        val rcName = fnPtr(object : StdCallLibrary.StdCallCallback { @Suppress("unused") fun invoke(self: Pointer, out: Pointer): Int { out.setPointer(0, null); return S_OK } })
        val trust = fnPtr(object : StdCallLibrary.StdCallCallback { @Suppress("unused") fun invoke(self: Pointer, out: Pointer): Int { out.setInt(0, 0); return S_OK } })
        val inv = fnPtr(object : StdCallLibrary.StdCallCallback {
            @Suppress("unused")
            fun invoke(self: Pointer, sender: Pointer?, args: Pointer?): Int = runCatching { invoke(sender, args) }.getOrElse { -1 }
        })
        val pSize = Native.POINTER_SIZE.toLong()
        val vt = Memory(pSize * 7)
        listOf(qi, addRef, release, getIids, rcName, trust, inv).forEachIndexed { i, p -> vt.setPointer(i * pSize, p) }
        val obj = Memory(pSize + 8)
        obj.setPointer(0, vt); obj.setInt(pSize, 1)
        kept += vt; kept += obj
        return obj
    }

    // --- глобальные медиа-клавиши (RegisterHotKey + фоллбэк WH_KEYBOARD_LL, если клавишу занял другой плеер/браузер) ---
    private fun registerMediaKeys() {
        val user = User32.INSTANCE
        val keys = listOf(
            1 to VK_MEDIA_PLAY_PAUSE,
            2 to VK_MEDIA_NEXT_TRACK,
            3 to VK_MEDIA_PREV_TRACK,
            4 to VK_MEDIA_STOP,
        )
        Thread({
            keyThreadId = runCatching { WinKernel32.INSTANCE.GetCurrentThreadId() }.getOrDefault(0)
            val registered = mutableListOf<Int>()
            var hook: WinUser.HHOOK? = null
            try {
                val missing = mutableSetOf<Int>()
                keys.forEach { (id, vk) ->
                    if (user.RegisterHotKey(null, id, MOD_NOREPEAT, vk)) registered += id
                    else missing += vk
                }
                // если часть медиа-клавиш уже занята другим приложением — слушаем их через низкоуровневый хук (без перехвата)
                if (missing.isNotEmpty()) {
                    val proc = WinUser.LowLevelKeyboardProc { nCode, wParam, info ->
                        val msgType = wParam.toInt()
                        if (nCode >= 0 && (msgType == WM_KEYDOWN || msgType == WM_SYSKEYDOWN) && info != null) {
                            val vk = info.vkCode
                            if (vk in missing) dispatchVk(vk)
                        }
                        user.CallNextHookEx(hook, nCode, wParam, WinDef.LPARAM(Pointer.nativeValue(info?.pointer)))
                    }
                    llHookProc = proc
                    val hMod = runCatching { WinKernel32.INSTANCE.GetModuleHandle(null) }.getOrNull()
                    hook = user.SetWindowsHookEx(WinUser.WH_KEYBOARD_LL, proc, hMod, 0)
                }
                Log.i(TAG, "медиа-клавиши Windows готовы (hotkeys=${registered.size}, hook=${hook != null})")
                val msg = WinUser.MSG()
                while (user.GetMessage(msg, null, 0, 0) > 0) {
                    if (msg.message == WM_HOTKEY) {
                        when (msg.wParam.toInt()) {
                            1 -> dispatchVk(VK_MEDIA_PLAY_PAUSE)
                            2 -> dispatchVk(VK_MEDIA_NEXT_TRACK)
                            3 -> dispatchVk(VK_MEDIA_PREV_TRACK)
                            4 -> dispatchVk(VK_MEDIA_STOP)
                        }
                    }
                }
            } catch (t: Throwable) {
                Log.w(TAG, "медиа-клавиши: ${t.message}")
            } finally {
                registered.forEach { runCatching { user.UnregisterHotKey(null, it) } }
                hook?.let { runCatching { user.UnhookWindowsHookEx(it) } }
                llHookProc = null
                keyThreadId = 0
            }
        }, "melos-mediakeys-win").apply { isDaemon = true }.start()
    }

    private fun dispatchVk(vk: Int) {
        val P = melos.player.Player
        when (vk) {
            VK_MEDIA_PLAY_PAUSE -> trigger("play") { P.toggle() }
            VK_MEDIA_NEXT_TRACK -> trigger("next") { P.next() }
            VK_MEDIA_PREV_TRACK -> trigger("prev") { P.prev() }
            VK_MEDIA_STOP -> trigger("stop") { P.stop() }
        }
    }

    // --- GUID ---
    internal fun guidBytes(s: String): ByteArray {
        val p = s.split('-')
        require(p.size == 5) { "invalid GUID: $s" }
        fun be(hex: String) = hex.chunked(2).map { it.toInt(16).toByte() }
        return (be(p[0]).reversed() + be(p[1]).reversed() + be(p[2]).reversed() + be(p[3]) + be(p[4])).toByteArray()
    }

    private fun guid(s: String): Pointer {
        val bytes = guidBytes(s)
        val m = Memory(16)
        m.write(0, bytes, 0, 16)
        return m
    }

    /** GUID параметризованного интерфейса: SHA-1 от ns + сигнатура, версии 5 и вариант IEEE. */
    private fun typedHandlerGuid(senderSig: String, resultSig: String): Pointer {
        val sig = "pinterface({9de1c534-6ae1-11e0-84e1-18a905bcc53f};$senderSig;$resultSig)".toByteArray()
        val ns = byteArrayOf(0x11, 0xf4.toByte(), 0x7a, 0xd5.toByte(), 0x7b, 0x73, 0x42, 0xc0.toByte(), 0xab.toByte(), 0xae.toByte(),
            0x87.toByte(), 0x8b.toByte(), 0x1e, 0x16, 0xad.toByte(), 0xee.toByte())
        val h = MessageDigest.getInstance("SHA-1").digest(ns + sig)
        val m = Memory(16)
        val b = ByteArray(16)
        (0..3).forEach { k -> b[3 - k] = h[k] }             // Data1 little-endian
        b[4] = h[5]; b[5] = h[4]                            // Data2
        val third = ((h[6].toInt() and 0xff) shl 8 or (h[7].toInt() and 0xff)) and 0x0fff or (5 shl 12)
        b[6] = (third and 0xff).toByte(); b[7] = (third shr 8).toByte()
        b[8] = ((h[8].toInt() and 0x3f) or 0x80).toByte()
        (9..15).forEach { k -> b[k] = h[k] }
        m.write(0, b, 0, 16)
        return m
    }
}
