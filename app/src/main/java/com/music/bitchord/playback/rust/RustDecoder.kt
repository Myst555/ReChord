package com.music.bitchord.playback.rust

import android.os.ParcelFileDescriptor
import uniffi.dazzit_core.DecodedTrackFormat
import uniffi.dazzit_core.PlayerException
import uniffi.dazzit_core.RustDecoder as UniffiRustDecoder

/**
 * Kotlin-side wrapper around Dazz It's Rust [RustDecoder] UniFFI Object.
 *
 * Rust [RustDecoder] decodes local lossless files (FLAC/WAV/ALAC/DSF/DFF) to
 * interleaved f32 PCM on demand, for Tier C (managed mixer) local playback.
 * Android passes the file fd via [ParcelFileDescriptor.detachFd()].
 *
 * All methods forward directly to the UniFFI-generated bindings; errors are
 * surfaced as [PlayerException].
 *
 * Construct per track; call [close] when done to release the Rust-side
 * [crate::decode::DecodeSession].
 */
class RustDecoder private constructor(
    private val decoder: UniffiRustDecoder,
) : AutoCloseable {

    /** The track's decoded format (sample rate, channels, bit depth, duration). */
    val format: DecodedTrackFormat
        get() = decoder.format()

    /**
     * Read up to [maxFrames] frames of interleaved f32 PCM.
     * Returns the float list; empty when at EOF.
     */
    fun readF32(maxFrames: Int): List<Float> {
        return decoder.readF32(maxFrames.toUInt())
    }

    /** Seek to [positionMs]; returns the actual position landed on (ms). */
    fun seekMs(positionMs: Long): Long {
        return decoder.seekMs(positionMs.toULong()).toLong()
    }

    /** Current decode position (ms). */
    val positionMs: Long
        get() = decoder.positionMs().toLong()

    /** True when the decoder has consumed the entire stream. */
    val isEof: Boolean
        get() = decoder.isEof()

    override fun close() {
        decoder.close()
    }

    companion object {
        /**
         * Open a local file by [ParcelFileDescriptor]. Returns null if the file
         * cannot be opened (e.g. unsupported format or bad fd).
         */
        fun open(parcelFd: ParcelFileDescriptor, hintExt: String): RustDecoder? {
            return try {
                val fd = parcelFd.detachFd()
                RustDecoder(UniffiRustDecoder.openFd(fd, hintExt))
            } catch (e: PlayerException) {
                null
            }
        }
    }
}
