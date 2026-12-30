package com.music.bitchord.playback.rust

import android.net.Uri
import android.os.ParcelFileDescriptor
import android.content.ContentResolver
import android.content.Context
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

    /** The track's decoded format (sample rate, channels, bit depth, total frames, duration). */
    val format: DecodedTrackFormat
        get() = decoder.format()

    /** Total decoded frames, if known. Null for streams without a fixed length. */
    val totalFrames: Long?
        get() = format.totalFrames?.toLong()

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
         *
         * Ownership of the fd transfers to Rust via [ParcelFileDescriptor.detachFd()].
         * On failure the fd is not transferred and Kotlin retains ownership.
         */
        fun open(parcelFd: ParcelFileDescriptor, hintExt: String): RustDecoder? {
            return try {
                val fd = parcelFd.detachFd()
                RustDecoder(UniffiRustDecoder.openFd(fd, hintExt))
            } catch (e: PlayerException) {
                null
            }
        }

        /**
         * Open a local file by filesystem [path]. Returns null if the file
         * cannot be opened (e.g. unsupported format or inaccessible path).
         *
         * Rust takes ownership of opening and reading the file directly.
         */
        fun openPath(path: String): RustDecoder? {
            return try {
                RustDecoder(UniffiRustDecoder.openPath(path))
            } catch (e: PlayerException) {
                null
            }
        }

        /**
         * Resolve an Android `content://` URI to a file path or file descriptor
         * and open it for decoding. Returns null if the URI cannot be resolved
         * or the file cannot be opened.
         *
         * Preference order:
         * 1. Direct file path (from `uri.path`) — Rust opens it directly.
         * 2. File descriptor via `ContentResolver.openFileDescriptor` — fd
         *    transfers to Rust via `detachFd()`.
         */
        fun openUri(context: Context, uri: Uri): RustDecoder? {
            // Try direct path first (e.g. file:// URIs or legacy file paths).
            uri.path?.let { path ->
                return openPath(path)
            }

            // Fall back to ContentResolver for content:// URIs.
            return try {
                context.contentResolver.openFileDescriptor(uri, "r")?.use { pfd ->
                    val hintExt = uri.lastPathSegment?.takeIf { it.isNotEmpty() } ?: "bin"
                    open(pfd, hintExt)
                }
            } catch (e: Exception) {
                null
            }
        }
    }
}
