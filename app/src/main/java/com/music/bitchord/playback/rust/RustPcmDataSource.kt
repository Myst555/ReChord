package com.music.bitchord.playback.rust

import android.content.Context
import android.net.Uri
import androidx.media3.datasource.BaseDataSource
import androidx.media3.datasource.DataSource
import androidx.media3.datasource.DataSpec
import androidx.media3.datasource.TransferListener
import com.music.bitchord.data.NerdStats
import java.io.IOException
import java.nio.ByteBuffer
import java.nio.ByteOrder

/**
 * Media3 [DataSource] wrapping Dazz It's Rust [RustDecoder].
 *
 * Feeds already-decoded interleaved f32 PCM from Rust's Symphonia decoder into
 * Media3's playback pipeline as raw `audio/raw` (LPCM) bytes. Rust owns the
 * [DecodeSession]; Kotlin pulls frames on demand and copies them into the
 * caller's byte buffer.
 *
 * Data format: interleaved IEEE-754 32-bit float PCM, little-endian,
 * normalized to [-1.0, 1.0], one sample per channel per frame:
 *   L0, R0, L1, R1, ... (for stereo)
 *
 * Threading: all calls arrive on Media3's loader thread. The Rust [DecodeSession]
 * is Mutex-guarded internally, but all RustDecoder calls should happen from a
 * single logical sequence to avoid lock contention.
 */
class RustPcmDataSource(
    private val context: Context,
    private val uri: Uri,
) : BaseDataSource(/* isNetwork = */ false) {

    private var decoder: RustDecoder? = null
    private var opened = false
    private var positionBytes = 0L
    private var contentLength = -1L
    private var remainingBytes = -1L

    /** The track's decoded format, available after [open]. */
    val decodedFormat: uniffi.dazzit_core.DecodedTrackFormat
        get() {
            check(decoder != null) { "RustPcmDataSource not opened" }
            return decoder!!.format
        }

    override fun open(dataSpec: DataSpec): Long {
        closeDecoder()

        // Resolve content:// URIs and open via Rust.
        decoder = RustDecoder.openUri(context, dataSpec.uri)
            ?: throw java.io.IOException("Rust decoder cannot open ${dataSpec.uri}")

        val fmt = decoder!!.format
        contentLength = when {
            decoder!!.totalFrames != null && fmt.sampleRate.toLong() > 0 && fmt.channels.toInt() > 0 ->
                // Each frame = channels * 4 bytes (f32).
                decoder!!.totalFrames!! * fmt.channels.toLong() * 4L
            else -> -1L
        }

        positionBytes = dataSpec.position.coerceAtLeast(0)
        remainingBytes = when {
            dataSpec.length != -1L && dataSpec.length >= 0 -> dataSpec.length
            else -> contentLength
        }

        // Seek to the requested byte position if non-zero. Seek at frame
        // granularity to avoid truncating through an intermediate millisecond
        // conversion. positionBytes is frame-aligned because DataSource callers
        // request byte ranges aligned to frame boundaries in practice.
        if (positionBytes > 0 && fmt.sampleRate.toLong() > 0 && fmt.channels.toInt() > 0) {
            val bytesPerFrame = fmt.channels.toLong() * 4L
            val targetFrame = positionBytes / bytesPerFrame
            // Convert frame position to milliseconds, rounding to avoid
            // truncation bias toward earlier positions.
            val targetMs = ((targetFrame * 1000L + fmt.sampleRate.toLong() / 2) /
                fmt.sampleRate.toLong()).coerceAtLeast(0)
            decoder!!.seekMs(targetMs)
        }

        opened = true
        transferStarted(dataSpec)
        NerdStats.recordSource(dataSpec.key, "RustPcm")
        return contentLength
    }

    override fun read(buffer: ByteArray, offset: Int, readLength: Int): Int {
        check(opened) { "RustPcmDataSource not opened" }
        if (readLength == 0) return 0

        val dec = decoder ?: return -1
        val channelCount = dec.format.channels.toInt()
        if (channelCount <= 0) return -1

        // We can only read whole frames (each frame = channels * 4 bytes for f32).
        val bytesPerFrame = channelCount * 4
        val maxFrames = readLength / bytesPerFrame

        // Enforce the requested length limit from DataSpec.length.
        val limitBytes = when {
            remainingBytes != -1L -> readLength.coerceAtMost(remainingBytes.toInt())
            else -> readLength
        }
        val limitedMaxFrames = limitBytes / bytesPerFrame
        val effectiveMaxFrames = minOf(maxFrames, limitedMaxFrames)

        if (effectiveMaxFrames == 0) {
            // Not enough room for even one frame.
            if (limitBytes <= 0) {
                // Range fully consumed.
                return -1
            }
            // Buffer too small for one frame; return 0 to signal "try again
            // with a larger buffer" rather than EOF. Callers should use
            // buffers of at least one frame.
            return 0
        }

        val floats = dec.readF32(effectiveMaxFrames)
        val frameCount = floats.size / channelCount
        if (frameCount == 0) {
            // EOF.
            return -1
        }

        val bytesToWrite = frameCount * bytesPerFrame
        val byteBuffer = ByteBuffer.allocate(bytesToWrite).order(ByteOrder.LITTLE_ENDIAN)
        for (i in 0 until frameCount) {
            for (c in 0 until channelCount) {
                byteBuffer.putFloat(floats[i * channelCount + c])
            }
        }
        byteBuffer.flip()
        byteBuffer.get(buffer, offset, bytesToWrite)

        positionBytes += bytesToWrite
        remainingBytes = when {
            remainingBytes != -1L -> remainingBytes - bytesToWrite
            else -> -1L
        }
        bytesTransferred(bytesToWrite)
        return bytesToWrite
    }

    override fun close() {
        closeDecoder()
        opened = false
        remainingBytes = -1L
        transferEnded()
    }

    override fun getUri(): Uri = uri

    private fun closeDecoder() {
        decoder?.close()
        decoder = null
    }

    /** Routes local lossless files (FLAC/WAV/ALAC) to [RustPcmDataSource] and everything else to [downstream]. */
    class RoutingFactory(
        private val context: Context,
        private val downstream: DataSource.Factory,
    ) : DataSource.Factory {
        override fun createDataSource(): DataSource = RoutingDataSource(context, downstream.createDataSource())

        private class RoutingDataSource(
            private val context: Context,
            private val inner: DataSource,
        ) : DataSource {
            private var active: DataSource = inner
            private var transferListener: TransferListener? = null

            override fun addTransferListener(transferListener: TransferListener) {
                this.transferListener = transferListener
                inner.addTransferListener(transferListener)
            }

            override fun open(dataSpec: DataSpec): Long {
                val uri = dataSpec.uri
                val path = uri.path ?: return inner.open(dataSpec)
                val lower = path.lowercase()
                // Only route formats the Rust decoder actually supports:
                // FLAC, WAV, and ALAC. DSF/DFF (DSD) belong to Phase 4 and
                // stay on the existing Media3 path. M4A can contain AAC as
                // well as ALAC, so it is not routed here without codec
                // confirmation.
                val isRustDecodable = lower.endsWith(".flac") || lower.endsWith(".wav") ||
                    lower.endsWith(".alac")
                val candidate = if (isRustDecodable && uri.scheme == "file") {
                    RustPcmDataSource(context, uri).apply {
                        transferListener?.let { addTransferListener(it) }
                    }
                } else {
                    inner
                }
                active = candidate
                return active.open(dataSpec)
            }

            override fun read(buffer: ByteArray, offset: Int, length: Int): Int =
                active.read(buffer, offset, length)

            override fun getUri(): Uri? = active.getUri()

            override fun close() = active.close()
        }
    }
}
