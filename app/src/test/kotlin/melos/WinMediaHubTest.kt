package melos

import melos.host.WinMediaHub
import kotlin.test.Test
import kotlin.test.assertContentEquals
import kotlin.test.assertEquals

class WinMediaHubTest {
    @Test fun guidBytesMatchesWindowsBinaryLayout() {
        val bytes = WinMediaHub.guidBytes("99fa3ff4-1742-42a6-902e-087d41f965ec")
        assertEquals(16, bytes.size)
        val expected = byteArrayOf(
            0xf4.toByte(), 0x3f, 0xfa.toByte(), 0x99.toByte(),   // Data1 LE
            0x42, 0x17,                                           // Data2 LE
            0xa6.toByte(), 0x42,                                  // Data3 LE
            0x90.toByte(), 0x2e,                                  // Data4[0..1] BE
            0x08, 0x7d, 0x41, 0xf9.toByte(), 0x65, 0xec.toByte(), // Data4[2..7] BE
        )
        assertContentEquals(expected, bytes)
    }
}
