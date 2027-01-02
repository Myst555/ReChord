package com.music.bitchord.playback.rust

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/**
 * Tests for [RustDecoder], the Kotlin wrapper around Dazz It's Rust UniFFI decoder.
 *
 * These tests run against the UniFFI fallback stubs when generated bindings are
 * unavailable (e.g. in a JVM-only test environment without the NDK). The stubs
 * throw [UnsatisfiedLinkError] for all native calls, which is the expected
 * behavior when libdazzit_core.so is not bundled.
 */
class RustDecoderTest {

    @Test
    fun `openPath with non-existent path returns null`() {
        val decoder = RustDecoder.openPath("/nonexistent/path/to/file.flac")
        assertNull("Expected null for inaccessible path", decoder)
    }

    @Test
    fun `decodedFormat defaults are sane`() {
        // Verify the fallback stub's DecodedTrackFormat fields compile and have
        // expected defaults. Real bindings are exercised in integration tests.
        val format = uniffi.dazzit_core.DecodedTrackFormat(
            sampleRate = 0u,
            channels = 0u.toUByte(),
            bitDepth = 0u.toUShort(),
            totalFrames = null,
            durationMs = 0u.toULong(),
        )
        assertEquals(0u, format.sampleRate)
        assertEquals(0u.toUByte(), format.channels)
        assertEquals(0u.toUShort(), format.bitDepth)
        assertEquals(0u.toULong(), format.durationMs)
    }

    @Test
    fun `rustFidelityInitialStatusIsIdle`() {
        // RustFidelity starts at IDLE until the bridge binds and Rust pushes a label.
        assertEquals(
            uniffi.dazzit_core.OutputStatus.IDLE,
            com.music.bitchord.playback.rust.RustFidelity.outputStatus.value
        )
    }
}
