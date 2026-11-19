package melos.host

import com.sun.jna.Callback
import com.sun.jna.Function
import com.sun.jna.Library
import com.sun.jna.Memory
import com.sun.jna.Native
import com.sun.jna.Pointer
import com.sun.jna.Structure
import com.sun.jna.ptr.PointerByReference
import kotlinx.coroutines.launch
import java.security.MessageDigest
import java.util.concurrent.LinkedBlockingQueue

// Windows: Melos для системы — медиаплеер через SystemMediaTransportControls (WinRT поверх JNA):
// название/исполнитель/альбом/обложка, статус воспроизведения, кнопки системной панели.
// Медиа-клавиши — RegisterHotKey: работают и когда окно не в фокусе, и в наушниках.
// Пока играет — системе нельзя засыпать (SetThreadExecutionState), на паузе отпускаем.
object WinMediaHub {
    private const val TAG = "Smtc"
    private const val S_OK = 0
    private val E_NOINTERFACE = 0x80004002.toInt()

    // IID интерфейсов — из метаданных Windows SDK (windows-rs .rdl)
    private val IID_IUNKNOWN = guid("00000000-0000-0000-c000-000000000046")
    private val IID_SMTC = guid("99fa3ff4-1742-42a6-902e-087d41f965ec")
    private val IID_SMTC_INTEROP = guid("ddb0472d-c911-4a1f-86d9-dc3d71a95f5a")
    private val IID_STREAM_REF_STATICS = guid("857309dc-3fbf-4e7d-986f-ef3b1a07a964")
    private val IID_URI_FACTORY = guid("44a9796f-723e-4fdf-a218-033e75b0c084")

    // GUID параметризованного TypedEventHandler<SMTC, SMTCButtonPressedEventArgs> — считаем по правилу pinterface
    private val IID_BUTTON_HANDLER = typedHandlerGuid(
        "rc(Windows.Media.SystemMediaTransportControls;{99fa3ff4-1742-42a6-902e-087d41f965ec})",
        "rc(Windows.Media.SystemMediaTransportControlsButtonPressedEventArgs;{b7f47116-a56f-4dc8-9e11-92031f4a87c2})")

    private interface Combase : Library {
        fun WindowsCreateString(src: String, len: Int, out: PointerByReference): Int
        fun WindowsDeleteString(h: Pointer): Int
        fun RoGetActivationFactory(classId: Pointer, iid: Pointer, factory: PointerByReference): Int
    }
    private interface Kernel32 : Library {
        fun SetThreadExecutionState(flags: Int): Int
    }

    private var combase: Combase? = null
    private var kernel32: Kernel32? = null
    private var smtc: Pointer? = null
    private var updater: Pointer? = null
    private val hub = LinkedBlockingQueue<Runnable>()
    private val kept = mutableListOf<Any>()
    private var artwork: Pointer? = null
    private var coverFetchedFor: String? = null
    @Volatile private var playing = false
    @Volatile private var running = false

    fun init(hwndGetter: () -> Long) {
        if (!melos.core.Paths.isWindows || System.getenv("MELOS_SMTC") == "0") return
        runCatching {
            combase = Native.load("combase", Combase::class.java)
            kernel32 = Native.load("kernel32", Kernel32::class.java)
            Thread {
                runCatching {
                    combase!!.let { c ->
                        // RoGetActivationFactory требует MTA
                        val ole = Native.load("ole32", Ole32Lite::class.java)
                        ole.CoInitializeEx(null, 0)                       // COINIT_MULTITHREADED
                        val factory = PointerByReference()
                        val clsId = hstring("Windows.Media.SystemMediaTransportControls") ?: return@Thread
                        if (c.RoGetActivationFactory(clsId, IID_SMTC_INTEROP, factory) != S_OK) {
                            Log.w(TAG, "RoGetActivationFactory не дал interop"); return@Thread
                        }
                        val hwnd = hwndGetter()
                        if (hwnd == 0L) { Log.w(TAG, "окно не найдено — SMTC выключен"); return@Thread }
                        val smtcRef = PointerByReference()
                        val interop = factory.value
                        val vfn = interop.getPointer(0).getPointer((6 * Native.POINTER_SIZE).toLong())
                        val hr = Function.getFunction(vfn, Function.C_CONVENTION)
                            .invoke(Int::class.java, arrayOf(interop, hwnd, IID_SMTC, smtcRef)) as Int
                        if (hr != S_OK || smtcRef.value == null) { Log.w(TAG, "GetForWindow: hr=0x%08x".format(hr)); return@Thread }
                        smtc = smtcRef.value
                        setup()
                    }
                }.onFailure { Log.w(TAG, "не поднялся: ${it.message}") }
            }.apply { name = "melos-smtc"; isDaemon = true }.start()
            // медиа-клавиши — глобальные хоткеи (работают при неактивном окне)
            registerMediaKeys()
            watchPlayer()
        }.onFailure { Log.w(TAG, "недоступен: ${it.message}") }
    }

    private interface Ole32Lite : Library { fun CoInitializeEx(reserved: Pointer?, mode: Int): Int }

    private fun hstring(s: String): Pointer? {
        val out = PointerByReference()
        return if (combase!!.WindowsCreateString(s, s.length, out) == S_OK) out.value else null
    }

    // --- vtable-вызовы WinRT ---
    private fun callI(o: Pointer, idx: Int, vararg args: Any?): Int {
        val fn = o.getPointer(0).getPointer(idx.toLong() * Native.POINTER_SIZE)
        return Function.getFunction(fn, Function.C_CONVENTION).invoke(Int::class.java, arrayOf(o, *args)) as Int
    }
    private fun callOut(o: Pointer, idx: Int, vararg args: Any?): Pointer? {
        val out = PointerByReference()
        if (callI(o, idx, *args, out) != S_OK) return null
        return out.value
    }
    private fun callV(o: Pointer, idx: Int, vararg args: Any?) {
        val fn = o.getPointer(0).getPointer(idx.toLong() * Native.POINTER_SIZE)
        Function.getFunction(fn, Function.C_CONVENTION).invoke(null, arrayOf(o, *args))
    }

    private fun setup() {
        val s = smtc ?: return
        callV(s, 13, 1.toByte())        // SetIsPlayEnabled
        callV(s, 17, 1.toByte())        // SetIsPauseEnabled
        callV(s, 25, 1.toByte())        // SetIsPreviousEnabled
        callV(s, 27, 1.toByte())        // SetIsNextEnabled
        updater = callOut(s, 8)         // DisplayUpdater
        // обработчик кнопок системной панели
        val delegate = makeDelegate { _, args -> onButton(args); S_OK }
        val token = Memory(8)
        callI(s, 32, delegate, token)   // add_ButtonPressed
        running = true
        Log.i(TAG, "SMTC готов")
    }

    private fun onButton(args: Pointer?) {
        if (args == null) return
        val out = Memory(4)
        if (callI(args, 6, out) != S_OK) return         // args.Button
        val P = melos.player.Player
        when (out.getInt(0)) {
            0 -> if (P.status.value != melos.player.Status.PLAYING) P.toggle()
            1 -> if (P.status.value == melos.player.Status.PLAYING) P.toggle()
            2 -> P.stop()
            6 -> P.next()
            7 -> P.prev()
        }
    }

    // --- данные трека и статус ---
    private fun watchPlayer() {
        val P = melos.player.Player
        val scope = kotlinx.coroutines.CoroutineScope(kotlinx.coroutines.SupervisorJob() + kotlinx.coroutines.Dispatchers.IO)
        scope.launch {
            kotlinx.coroutines.flow.combine(P.current, P.status) { t, s -> t to s }
                .collect { (t, s) ->
                    hub.put {
                        val nowPlaying = s == melos.player.Status.PLAYING
                        playing = nowPlaying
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
        smtc?.let { callV(it, 7, v) }                    // SetPlaybackStatus
    }

    private fun setTrack(t: com.badmanners.murglar.lib.core.model.track.BaseTrack) {
        val u = updater ?: return
        runCatching {
            callV(u, 7, 1)                               // SetType(Music)
            val music = callOut(u, 12) ?: return        // MusicProperties
            music?.let { m ->
                callV(m, 7, hstring(t.fullTitle))       // SetTitle
                callV(m, 11, hstring(t.artists))        // SetArtist
                t.albumName?.let { callV(m, 9, hstring(it)) }   // SetAlbumArtist
            }
            fetchArtwork(t, u)
            callV(u, 17)                                 // Update
        }.onFailure { Log.w(TAG, "трек: ${it.message}") }
    }

    private fun fetchArtwork(t: com.badmanners.murglar.lib.core.model.track.BaseTrack, u: Pointer) {
        if (coverFetchedFor == t.mediaId) return
        coverFetchedFor = t.mediaId
        val url = t.bigCoverUrl ?: t.smallCoverUrl ?: return
        val scope = kotlinx.coroutines.CoroutineScope(kotlinx.coroutines.SupervisorJob() + kotlinx.coroutines.Dispatchers.IO)
        scope.launch {
            runCatching {
                val bytes = java.net.http.HttpClient.newHttpClient().send(
                    java.net.http.HttpRequest.newBuilder(java.net.URI(url)).header("User-Agent", "Mozilla/5.0 Melos").build(),
                    java.net.http.HttpResponse.BodyHandlers.ofByteArray()).body()
                val tmp = java.io.File(melos.core.Paths.cache, "smtc-cover").apply { mkdirs() }
                    .resolve("cover.jpg").apply { writeBytes(bytes) }
                hub.put { setThumbnail(u, tmp.toPath().toUri().toString()) }
            }.onFailure { Log.w(TAG, "обложка: ${it.message}") }
        }
    }

    /** Обложка: Uri → RandomAccessStreamReference → SetThumbnail → Update. */
    private fun setThumbnail(u: Pointer, uri: String) {
        if (!running) return
        runCatching {
            val c = combase ?: return
            val refStatics = PointerByReference()
            val cls = hstring("Windows.Storage.Streams.RandomAccessStreamReference") ?: return
            if (c.RoGetActivationFactory(cls, IID_STREAM_REF_STATICS, refStatics) != S_OK) return
            val uriFactory = PointerByReference()
            if (c.RoGetActivationFactory(hstring("Windows.Foundation.Uri") ?: return, IID_URI_FACTORY, uriFactory) != S_OK) return
            val uriObj = callOut(uriFactory.value!!, 6, hstring(uri)) ?: return
            val streamRef = callOut(refStatics.value!!, 6, uriObj) ?: return   // CreateFromUri
            callV(u, 11, streamRef)                      // SetThumbnail
            callV(u, 17)                                 // Update
            artwork = streamRef
            Log.i(TAG, "обложка в панели")
        }.onFailure { Log.w(TAG, "обложка SMTC: ${it.message}") }
    }

    private fun setSleep(on: Boolean) {
        kernel32?.let {
            if (on) it.SetThreadExecutionState(0x80000023.toInt())   // ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_AWAYMODE_REQUIRED
            else it.SetThreadExecutionState(0x80000000.toInt())      // ES_CONTINUOUS
        }
    }

    // --- обработчик кнопок как COM-объект (IInspectable + Invoke) ---
    private class FnHolder : Structure() {
        @JvmField var cb: Callback? = null
        override fun getFieldOrder() = listOf("cb")
    }

    private fun fnPtr(cb: Callback): Pointer {
        val h = FnHolder(); h.cb = cb; h.write()
        kept += h; kept += cb
        return h.pointer
    }

    private fun makeDelegate(invoke: (Pointer?, Pointer?) -> Int): Pointer {
        val iidUnknown = IID_IUNKNOWN.getByteArray(0, 16)
        val iidHandler = IID_BUTTON_HANDLER.getByteArray(0, 16)
        val qi = fnPtr(object : Callback {
            fun invoke(self: Pointer, riid: Pointer, out: Pointer): Int {
                val iid = runCatching { riid.getByteArray(0, 16) }.getOrNull() ?: return E_NOINTERFACE
                if (iid.contentEquals(iidUnknown) || iid.contentEquals(iidHandler)) { out.setPointer(0, self); return S_OK }
                return E_NOINTERFACE
            }
        })
        val addRef = fnPtr(object : Callback { fun invoke(self: Pointer): Int = 2 })
        val release = fnPtr(object : Callback { fun invoke(self: Pointer): Int = 1 })
        val getIids = fnPtr(object : Callback { fun invoke(self: Pointer, count: Pointer, iids: Pointer): Int { count.setInt(0, 0); iids.setPointer(0, null); return S_OK } })
        val rcName = fnPtr(object : Callback { fun invoke(self: Pointer, out: Pointer): Int { out.setPointer(0, null); return S_OK } })
        val trust = fnPtr(object : Callback { fun invoke(self: Pointer, out: Pointer): Int { out.setInt(0, 0); return S_OK } })
        val inv = fnPtr(object : Callback {
            fun invoke(self: Pointer, sender: Pointer?, args: Pointer?): Int = runCatching { invoke(sender, args) }.getOrElse { -1 }
        })
        val vt = Memory(8 * 7)
        listOf(qi, addRef, release, getIids, rcName, trust, inv).forEachIndexed { i, p -> vt.setPointer((i * 8).toLong(), p) }
        val obj = Memory(16)
        obj.setPointer(0, vt); obj.setInt(8, 1)
        kept += vt; kept += obj
        return obj
    }

    // --- медиа-клавиши (RegisterHotKey) ---
    private fun registerMediaKeys() {
        val user = com.sun.jna.platform.win32.User32.INSTANCE
        val keys = listOf(1 to 0xB0, 2 to 0xB1, 3 to 0xB2)     // play/pause, next, prev
        Thread {
            runCatching {
                keys.forEach { (id, vk) -> user.RegisterHotKey(null, id, 0, vk) }
                val msg = com.sun.jna.platform.win32.WinUser.MSG()
                while (user.GetMessage(msg, null, 0, 0) > 0) {
                    if (msg.message == 0x0312) {                // WM_HOTKEY
                        val P = melos.player.Player
                        when (msg.wParam.toInt()) {
                            1 -> P.toggle()
                            2 -> P.next()
                            3 -> P.prev()
                        }
                    }
                }
            }.onFailure { Log.w(TAG, "медиа-клавиши: ${it.message}") }
        }.apply { name = "melos-mediakeys-win"; isDaemon = true }.start()
    }

    // --- GUID ---
    private fun guid(s: String): Pointer {
        val p = s.split('-')
        fun be(hex: String) = hex.chunked(2).map { it.toInt(16).toByte() }
        val m = Memory(16)
        val bytes = be(p[0]).reversed() + be(p[1]).reversed() + be(p[2]).reversed() + be(p[3])
        m.write(0, bytes.toByteArray(), 0, 16)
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
        var third = ((h[6].toInt() and 0xff) shl 8 or (h[7].toInt() and 0xff)) and 0x0fff or (5 shl 12)
        b[6] = (third and 0xff).toByte(); b[7] = (third shr 8).toByte()
        b[8] = ((h[8].toInt() and 0x3f) or 0x80).toByte()
        (9..15).forEach { k -> b[k] = h[k] }
        m.write(0, b, 0, 16)
        return m
    }
}
