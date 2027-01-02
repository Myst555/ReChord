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
open class RustPcmDataSource(
    private val context: Context?,
    private val uri: Uri,
    private val rustDecoderFactory: (Context?, Uri) -> RustDecoder? = { c, u -> RustDecoder.openUri(c!!, u) },
) : BaseDataSource(/* isNetwork = */ false) {

    private var decoder: RustDecoder? = null
    private var opened = false
    private var transferStarted = false
    private var positionBytes = 0L
    private var contentLength = -1L
    private var remainingBytes = -1L
    /** Pending PCM bytes decoded from Rust but not yet delivered to the caller.
     *  Handles partial frames and non-frame-aligned ranges. */
    private var pendingBytes: ByteBuffer = ByteBuffer.allocate(0)
    /** Bytes to skip from the first decoded frame after a non-frame-aligned seek. */
    private var intraFrameOffset: Int? = null

    /** The track's decoded format, available after [open]. */
    val decodedFormat: uniffi.dazzit_core.DecodedTrackFormat
        get() {
            check(decoder != null) { "RustPcmDataSource not opened" }
            return decoder!!.format
        }

    open override fun open(dataSpec: DataSpec): Long {
        closeDecoder()

        // Reset state for a fresh open attempt; a failed reopening must not
        // leave stale open state from a previous session.
        opened = false
        transferStarted = false
        intraFrameOffset = null
        pendingBytes = ByteBuffer.allocate(0)

        // Normalize all decoder initialization failures into IOException so the
        // routing layer can consistently catch them for fallback.
        val dec = try {
            rustDecoderFactory(context, dataSpec.uri)
                ?: throw java.io.IOException("Rust decoder cannot open ${dataSpec.uri}")
        } catch (e: IOException) {
            throw e
        } catch (e: Exception) {
            throw java.io.IOException("Rust decoder cannot open ${dataSpec.uri}", e)
        }
        decoder = dec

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

        // Seek to the requested byte position if non-zero. Use frame-based seek
        // for frame-accurate positioning, then record any intra-frame byte
        // offset so the leading bytes are discarded on the first read.
        if (positionBytes > 0 && fmt.sampleRate.toLong() > 0 && fmt.channels.toInt() > 0) {
            val bytesPerFrame = fmt.channels.toLong() * 4L
            val targetFrame = positionBytes / bytesPerFrame
            decoder!!.seekFrame(targetFrame)
            val offsetInFrame = (positionBytes % bytesPerFrame).toInt()
            if (offsetInFrame > 0) intraFrameOffset = offsetInFrame
        }

        opened = true
        transferStarted = true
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

        // We can only read whole frames from Rust (each frame = channels * 4 bytes for f32).
        val bytesPerFrame = channelCount * 4

        // Enforce the requested length limit from DataSpec.length.
        val limitBytes = if (remainingBytes >= 0L) {
            minOf(readLength.toLong(), remainingBytes).toInt()
        } else {
            readLength
        }

        // If the range is exhausted, signal EOF.
        if (limitBytes <= 0) {
            return -1
        }

        var totalDelivered = 0

        // 1. Drain any pending bytes from a previous partial-frame decode.
        if (pendingBytes.hasRemaining()) {
            val toDeliver = minOf(limitBytes, pendingBytes.remaining())
            pendingBytes.get(buffer, offset, toDeliver)
            totalDelivered += toDeliver
            positionBytes += toDeliver
            remainingBytes = when {
                remainingBytes >= 0L -> remainingBytes - toDeliver
                else -> -1L
            }
        }

        var remainingRequest = limitBytes - totalDelivered

        // 2. If more bytes are needed, decode complete frames from Rust.
        if (remainingRequest > 0) {
            // Decode at least one frame even when the caller's buffer cannot
            // hold a full frame; excess bytes are preserved in pendingBytes
            // for subsequent reads.
            val maxFrames = maxOf(1, remainingRequest / bytesPerFrame)
            val floats = dec.readF32(maxFrames)
            val frameCount = floats.size / channelCount
            if (frameCount == 0) {
                // EOF from Rust.
                return if (totalDelivered > 0) totalDelivered else -1
            }

            val bytesToWrite = frameCount * bytesPerFrame
            val byteBuffer = ByteBuffer.allocate(bytesToWrite).order(ByteOrder.LITTLE_ENDIAN)
            for (i in 0 until frameCount) {
                for (c in 0 until channelCount) {
                    byteBuffer.putFloat(floats[i * channelCount + c])
                }
            }
            byteBuffer.flip()

            // Discard intra-frame offset bytes if this is the first read after
            // a non-frame-aligned seek.
            var sourceOffset = 0
            val skipOffset = intraFrameOffset
            if (skipOffset != null && skipOffset > 0 && totalDelivered == 0) {
                val skip = minOf(skipOffset, bytesToWrite)
                sourceOffset += skip
                intraFrameOffset = null
            }

            // Copy as many bytes as the caller requested.
            val toCopy = minOf(bytesToWrite - sourceOffset, remainingRequest)
            byteBuffer.position(sourceOffset)
            byteBuffer.get(buffer, offset + totalDelivered, toCopy)

            // Preserve any remaining decoded bytes for subsequent reads. Account
            // for sourceOffset bytes that were skipped (intra-frame offset).
            val unconsumed = bytesToWrite - sourceOffset - toCopy
            if (unconsumed > 0) {
                val leftover = ByteArray(unconsumed)
                byteBuffer.get(leftover)
                pendingBytes = ByteBuffer.wrap(leftover)
            } else {
                pendingBytes = ByteBuffer.allocate(0)
            }

            totalDelivered += toCopy
            positionBytes += toCopy
            remainingBytes = when {
                remainingBytes >= 0L -> remainingBytes - toCopy
                else -> -1L
            }
        }

        // 3. Report total bytes delivered, including pending-byte drains.
        bytesTransferred(totalDelivered)
        return if (totalDelivered > 0) totalDelivered else -1
    }

    override fun close() {
        closeDecoder()
        opened = false
        remainingBytes = -1L
        pendingBytes = ByteBuffer.allocate(0)
        intraFrameOffset = null
        // Only report transfer end if a transfer was actually started; a failed
        // open() never calls transferStarted().
        if (transferStarted) {
            transferEnded()
        }
        transferStarted = false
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

        internal class RoutingDataSource(
            private val context: Context?,
            private val inner: DataSource,
            private val rustSourceFactory: (Context?, Uri) -> RustPcmDataSource = { context, uri -> RustPcmDataSource(context!!, uri) },
        ) : DataSource {
            private var active: DataSource = inner
            private var transferListener: TransferListener? = null

            override fun addTransferListener(transferListener: TransferListener) {
                this.transferListener = transferListener
                inner.addTransferListener(transferListener)
            }

            override fun open(dataSpec: DataSpec): Long {
                val uri = dataSpec.uri
                val path = uri.path
                val lower = path?.lowercase() ?: ""
                // Only route formats the Rust decoder actually supports:
                // FLAC, WAV, and ALAC. DSF/DFF (DSD) belong to Phase 4 and
                // stay on the existing Media3 path. M4A can contain AAC as
                // well as ALAC, so it is not routed here without codec
                // confirmation.
                val isRustDecodable = lower.endsWith(".flac") || lower.endsWith(".wav") ||
                    lower.endsWith(".alac")

                if (isRustDecodable && uri.scheme == "file") {
                    var rustSource: RustPcmDataSource? = null
                    return try {
                        // Create the Rust source and register its transfer
                        // listener inside the try block so factory initialization
                        // failures (e.g. non-IOException from UniFFI) also
                        // trigger fallback.
                        rustSource = rustSourceFactory(context, uri)
                        val src = rustSource
                        transferListener?.let { src.addTransferListener(it) }
                        active = src
                        src.open(dataSpec)
                    } catch (e: IOException) {
                        // Rust cannot decode this file (e.g. unsupported codec
                        // despite matching extension). Close the partially
                        // initialized source and fall back to the downstream
                        // DataSource instead of failing playback. The transfer
                        // listener is already registered with `inner` via
                        // addTransferListener(), so avoid re-registering it.
                        rustSource?.close()
                        active = inner
                        inner.open(dataSpec)
                    } catch (e: Exception) {
                        // Non-IOException failures (e.g. UniFFI errors during
                        // factory initialization or decoder construction) are
                        // treated the same way: fall back to the downstream
                        // DataSource instead of failing playback.
                        rustSource?.close()
                        active = inner
                        inner.open(dataSpec)
                    }
                }

                active = inner
                return inner.open(dataSpec)
            }

            override fun read(buffer: ByteArray, offset: Int, length: Int): Int =
                active.read(buffer, offset, length)

            override fun getUri(): Uri? = active.getUri()

            override fun close() = active.close()
        }
    }
}
