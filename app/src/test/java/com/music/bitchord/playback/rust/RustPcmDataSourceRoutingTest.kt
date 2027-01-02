package com.music.bitchord.playback.rust

import android.content.Context
import android.net.StubUri
import android.net.Uri
import androidx.media3.datasource.DataSource
import androidx.media3.datasource.DataSpec
import androidx.media3.datasource.TransferListener
import uniffi.dazzit_core.DecodedTrackFormat
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.IOException

private const val FLAC_PATH = "/music/track.flac"
private const val MP3_PATH = "/music/track.mp3"
private const val M4A_PATH = "/music/track.m4a"

/**
 * Tests for [RustPcmDataSource.RoutingDataSource] fallback behavior and
 * pending-byte read behavior.
 */
class RustPcmDataSourceRoutingTest {

    private fun fileUri(path: String): StubUri = StubUri(lastSegment = path, scheme = "file", path = path)

    /* ==================== Fallback tests ==================== */

    /** A fake [DataSource] whose open/read results are controlled by the test. */
    private class FakeDataSource(
        private val openResult: Long = -1L,
        private val readResult: Int = -1,
        private val shouldFailOpen: Boolean = false,
    ) : DataSource {
        var wasOpened = false

        override fun addTransferListener(listener: TransferListener) {
            // No-op
        }

        override fun open(dataSpec: DataSpec): Long {
            wasOpened = true
            if (shouldFailOpen) throw IOException("open failed")
            return openResult
        }

        override fun read(buffer: ByteArray, offset: Int, length: Int): Int = readResult

        override fun getUri(): Uri? = null

        override fun close() {}
    }

    /** A fake [RustPcmDataSource] that can be made to fail on open. */
    private class FakeRustPcmDataSource(
        context: Context?,
        uri: Uri?,
        private val shouldFailOpen: Boolean = false,
        private val openResult: Long = 1024L,
    ) : RustPcmDataSource(context, uri!!) {
        var wasClosed = false

        override fun open(dataSpec: DataSpec): Long {
            if (shouldFailOpen) throw IOException("Rust decoder cannot open")
            return openResult
        }

        override fun read(buffer: ByteArray, offset: Int, length: Int): Int = 0

        override fun close() {
            wasClosed = true
        }
    }

    @Test
    fun `successful Rust path delegates open to Rust source`() {
        val inner = FakeDataSource(openResult = 42L)
        val rustSource = FakeRustPcmDataSource(null, fileUri(FLAC_PATH))
        val routing = RustPcmDataSource.RoutingFactory.RoutingDataSource(
            null,
            inner,
            { _, _ -> rustSource },
        )

        val result = routing.open(DataSpec(fileUri(FLAC_PATH)))

        assertEquals("Rust source open result should be returned", 1024L, result)
        assertFalse("inner should not be opened", inner.wasOpened)
    }

    @Test
    fun `Rust open failure falls back to inner DataSource`() {
        val inner = FakeDataSource(openResult = 42L)
        val failingRust = FakeRustPcmDataSource(
            null,
            fileUri(FLAC_PATH),
            shouldFailOpen = true,
        )
        val routing = RustPcmDataSource.RoutingFactory.RoutingDataSource(
            null,
            inner,
            { _, _ -> failingRust },
        )

        val result = routing.open(DataSpec(fileUri(FLAC_PATH)))

        assertEquals("Should fall back to inner open result", 42L, result)
        assertTrue("Inner should be opened after Rust failure", inner.wasOpened)
        assertTrue("Failed Rust source should be closed", failingRust.wasClosed)
    }

    @Test
    fun `Rust open failure with non-IOException falls back to inner DataSource`() {
        val inner = FakeDataSource(openResult = 7L)
        val failingRust = FakeRustPcmDataSource(
            null,
            fileUri(FLAC_PATH),
            shouldFailOpen = true,
            openResult = 99L,
        )
        // Use a factory that throws a non-IOException (e.g. IllegalArgumentException)
        // to verify normalization in open().
        val routing = RustPcmDataSource.RoutingFactory.RoutingDataSource(
            null,
            inner,
            { _, _ ->
                throw IllegalArgumentException("UniFFI error")
            },
        )

        val result = routing.open(DataSpec(fileUri(FLAC_PATH)))

        assertEquals("Should fall back to inner open result", 7L, result)
        assertTrue("Inner should be opened after Rust failure", inner.wasOpened)
    }

    @Test
    fun `non-Rust-decodable extension goes directly to inner`() {
        val inner = FakeDataSource(openResult = 7L)
        val routing = RustPcmDataSource.RoutingFactory.RoutingDataSource(
            null,
            inner,
            { _, _ -> error("Rust source factory should not be called") },
        )

        val result = routing.open(DataSpec(fileUri(MP3_PATH)))

        assertEquals(7L, result)
        assertTrue("Inner should be opened", inner.wasOpened)
    }

    @Test
    fun `M4A extension goes directly to inner (not routed to Rust)`() {
        val inner = FakeDataSource(openResult = 7L)
        val routing = RustPcmDataSource.RoutingFactory.RoutingDataSource(
            null,
            inner,
            { _, _ -> error("Rust source factory should not be called for M4A") },
        )

        val result = routing.open(DataSpec(fileUri(M4A_PATH)))

        assertEquals(7L, result)
        assertTrue("Inner should be opened", inner.wasOpened)
    }

    /* ==================== Pending-byte read tests ==================== */

    /** A fake [RustDecoder] that yields a fixed set of float samples, then EOF. */
    private class FakeRustDecoder(
        private val samples: List<Float>,
    ) : RustDecoder(null) {
        private var consumed = 0

        override val format: DecodedTrackFormat
            get() = DecodedTrackFormat(
                sampleRate = 44100u,
                channels = 2u,
                bitDepth = 16u,
                totalFrames = 10uL,
                durationMs = 0uL,
            )

        override fun readF32(maxFrames: Int): List<Float> {
            val remaining = samples.size - consumed
            val frames = maxFrames.coerceAtMost(remaining / 2)
            val chunk = samples.subList(consumed, consumed + frames * 2)
            consumed += frames * 2
            return chunk
        }

        override fun seekFrame(targetFrame: Long): Long {
            // Seek to the requested frame; clamp to available sample frames.
            val maxFrames = (samples.size / 2).coerceAtLeast(0)
            val landed = targetFrame.coerceAtMost(maxFrames.toLong().coerceAtLeast(0))
            consumed = (landed * 2).toInt().coerceAtLeast(0)
            return landed
        }

        override fun close() {}
    }

    /** A real [RustPcmDataSource] backed by a fake [RustDecoder]. */
    private class TestRustPcmDataSource(
        context: Context?,
        uri: Uri,
        decoder: FakeRustDecoder,
    ) : RustPcmDataSource(context, uri, { _, _ -> decoder }) {
    }

    /** Captures bytesTransferred calls. */
    private class CapturingTransferListener : TransferListener {
        var totalBytesTransferred = 0L
        override fun onTransferInitializing(source: DataSource, dataSpec: DataSpec, isNetwork: Boolean) {}
        override fun onTransferStart(source: DataSource, dataSpec: DataSpec, isNetwork: Boolean) {}
        override fun onBytesTransferred(source: DataSource, dataSpec: DataSpec, isNetwork: Boolean, bytesTransferred: Int) {
            totalBytesTransferred += bytesTransferred
        }
        override fun onTransferEnd(source: DataSource, dataSpec: DataSpec, isNetwork: Boolean) {}
    }

    @Test
    fun `pending bytes small buffer delivers partial frame across reads`() {
        // Stereo f32: one frame = 8 bytes. Buffer holds 4 bytes (half a frame).
        val decoder = FakeRustDecoder(listOf(0.1f, 0.2f))
        val source = TestRustPcmDataSource(null, fileUri(FLAC_PATH), decoder)
        source.open(DataSpec(fileUri(FLAC_PATH)))

        val buf = ByteArray(4)
        val first = source.read(buf, 0, 4)
        assertEquals("First read delivers 4 bytes", 4, first)
        val second = source.read(buf, 0, 4)
        assertEquals("Second read delivers remaining 4 bytes", 4, second)
        val third = source.read(buf, 0, 4)
        assertEquals("Subsequent read returns EOF", -1, third)
        source.close()
    }

    @Test
    fun `pending bytes 1-byte buffer delivers entire frame across reads`() {
        // Stereo f32: one frame = 8 bytes. Buffer holds 1 byte.
        val decoder = FakeRustDecoder(listOf(0.1f, 0.2f))
        val source = TestRustPcmDataSource(null, fileUri(FLAC_PATH), decoder)
        source.open(DataSpec(fileUri(FLAC_PATH)))

        val buf = ByteArray(1)
        val reads = mutableListOf<Int>()
        var read = source.read(buf, 0, 1)
        while (read > 0) {
            reads.add(read)
            read = source.read(buf, 0, 1)
        }
        reads.add(read)

        assertEquals(
            "Should deliver 8 bytes then EOF",
            listOf(1, 1, 1, 1, 1, 1, 1, 1, -1),
            reads,
        )
        source.close()
    }

    @Test
    fun `pending bytes DataSpec length of 17 bytes delivers exactly 17 then EOF`() {
        // 3 frames = 24 bytes of sample data, enough to fill a 17-byte range.
        val decoder = FakeRustDecoder(listOf(0.1f, 0.2f, 0.3f, 0.4f, 0.5f, 0.6f))
        val source = TestRustPcmDataSource(null, fileUri(FLAC_PATH), decoder)
        source.open(DataSpec(fileUri(FLAC_PATH), 0, 17))

        val buf = ByteArray(16)
        val first = source.read(buf, 0, 16)
        assertEquals("First read delivers 16 bytes", 16, first)
        val second = source.read(buf, 0, 16)
        assertEquals("Second read delivers 1 byte", 1, second)
        val third = source.read(buf, 0, 16)
        assertEquals("Third read returns EOF", -1, third)
        source.close()
    }

    @Test
    fun `pending bytes exhausted range returns -1 even with no pending bytes`() {
        val decoder = FakeRustDecoder(emptyList())
        val source = TestRustPcmDataSource(null, fileUri(FLAC_PATH), decoder)
        source.open(DataSpec(fileUri(FLAC_PATH)))

        val buf = ByteArray(16)
        assertEquals("Exhausted range returns EOF", -1, source.read(buf, 0, 16))
        source.close()
    }

    @Test
    fun `transfer listener reports bytes delivered including pending drains`() {
        val listener = CapturingTransferListener()
        val decoder = FakeRustDecoder(listOf(0.1f, 0.2f)) // 8 bytes
        val source = TestRustPcmDataSource(null, fileUri(FLAC_PATH), decoder)
        source.addTransferListener(listener)
        source.open(DataSpec(fileUri(FLAC_PATH)))

        val buf = ByteArray(8)
        var totalRead = 0
        var read = source.read(buf, 0, 8)
        while (read > 0) {
            totalRead += read
            read = source.read(buf, 0, 8)
        }

        assertEquals("Read 8 bytes total", 8, totalRead)
        assertEquals("Transfer listener should report 8 bytes", 8L, listener.totalBytesTransferred)
        source.close()
    }
}
