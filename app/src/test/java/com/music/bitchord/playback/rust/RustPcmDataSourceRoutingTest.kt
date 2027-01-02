package com.music.bitchord.playback.rust

import android.net.StubUri
import android.net.Uri
import androidx.media3.datasource.DataSource
import androidx.media3.datasource.DataSpec
import androidx.media3.datasource.TransferListener
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.IOException

/**
 * Tests for [RustPcmDataSource.RoutingDataSource] fallback behavior.
 *
 * Verifies that when the Rust decoder fails to open a file (e.g. unsupported
 * codec despite matching extension), the routing source falls back to the
 * downstream DataSource instead of propagating the failure.
 */
private const val FLAC_PATH = "/music/track.flac"
private const val MP3_PATH = "/music/track.mp3"
private const val M4A_PATH = "/music/track.m4a"

class RustPcmDataSourceRoutingTest {

    private fun fileUri(path: String): StubUri = StubUri(lastSegment = path, scheme = "file", path = path)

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
        context: android.content.Context?,
        uri: Uri?,
        private val shouldFailOpen: Boolean = false,
        private val openResult: Long = 1024L,
    ) : RustPcmDataSource(context, uri!!) {
        override fun open(dataSpec: DataSpec): Long {
            if (shouldFailOpen) throw IOException("Rust decoder cannot open")
            return openResult
        }

        override fun read(buffer: ByteArray, offset: Int, length: Int): Int = 0

        override fun close() {}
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
}
