package com.music.bitchord.playback.rust

import android.content.ContentResolver
import android.content.Context
import android.net.Uri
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
open class RustDecoder internal constructor(
    internal val decoder: UniffiRustDecoder?,
) : AutoCloseable {

    /** The track's decoded format (sample rate, channels, bit depth, total frames, duration). */
    open val format: DecodedTrackFormat
        get() = decoder!!.format()

    /** Total decoded frames, if known. Null for streams without a fixed length. */
    open val totalFrames: Long?
        get() = format.totalFrames?.toLong()

    /**
     * Read up to [maxFrames] frames of interleaved f32 PCM.
     * Returns the float list; empty when at EOF.
     *
     * Throws [IllegalArgumentException] if [maxFrames] is negative.
     */
    open fun readF32(maxFrames: Int): List<Float> {
        require(maxFrames >= 0) { "maxFrames must be non-negative, got $maxFrames" }
        if (maxFrames == 0) return emptyList()
        return decoder!!.readF32(maxFrames.toUInt())
    }

    /** Seek to [positionMs]; returns the actual position landed on (ms). */
    open fun seekMs(positionMs: Long): Long {
        require(positionMs >= 0) { "positionMs must be non-negative, got $positionMs" }
        return decoder!!.seekMs(positionMs.toULong()).toLong()
    }

    /** Seek directly to [targetFrame]; returns the actual frame position landed on. */
    open fun seekFrame(targetFrame: Long): Long {
        require(targetFrame >= 0) { "targetFrame must be non-negative, got $targetFrame" }
        return decoder!!.seekFrame(targetFrame.toULong()).toLong()
    }

    /** Current decode position (ms). */
    open val positionMs: Long
        get() = decoder!!.positionMs().toLong()

    /** True when the decoder has consumed the entire stream. */
    open val isEof: Boolean
        get() = decoder!!.isEof()

    override fun close() {
        decoder?.close()
    }

    companion object {
        /**
         * Open a local file by [ParcelFileDescriptor]. Returns null if the file
         * cannot be opened (e.g. unsupported format or bad fd).
         *
         * Ownership of the fd transfers to Rust via [ParcelFileDescriptor.detachFd()].
         *
         * Ownership transfer model:
         * - If `detachFd()` succeeds but `openFd()` subsequently fails (e.g.
         *   unsupported codec), Rust has already assumed ownership of the fd
         *   via `File::from_raw_fd()`. The Rust-side `File` is dropped when
         *   the `DecodeSession` fails to construct, closing the descriptor.
         *   Kotlin must not close the fd after calling this method.
         * - If `detachFd()` itself throws, Kotlin retains ownership.
         */
        fun open(parcelFd: ParcelFileDescriptor, hintExt: String): RustDecoder? {
            return try {
                val fd = parcelFd.detachFd()
                RustDecoder(UniffiRustDecoder.openFd(fd, hintExt))
            } catch (e: Throwable) {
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
            } catch (e: Throwable) {
                null
            }
        }

        /**
         * Resolve an Android `content://` URI to a file path or file descriptor
         * and open it for decoding. Returns null if the URI cannot be resolved
         * or the file cannot be opened.
         *
         * Resolution order:
         * 1. `file://` URIs — Rust opens the path directly via `openPath()`.
         * 2. `content://` URIs — resolved via `ContentResolver.openFileDescriptor()`;
         *    the resulting fd transfers to Rust via `detachFd()`.
         * 3. All other schemes — rejected with null.
         *
         * A `content://` URI may expose a non-null path (e.g. `/document/...`)
         * that is not a filesystem path Rust can open, so the path shortcut is
         * only used for `file://` schemes.
         */
        fun openUri(context: Context, uri: Uri): RustDecoder? {
            return when (uri.scheme) {
                "file" -> uri.path?.let { path -> openPath(path) }
                "content" -> try {
                    context.contentResolver.openFileDescriptor(uri, "r")?.use { pfd ->
                        val hintExt = resolveExtension(context, uri)
                        open(pfd, hintExt)
                    }
                } catch (e: Exception) {
                    null
                }
                else -> null
            }
        }

        /**
         * Resolves a file extension hint for a `content://` URI using the
         * document's display name or MIME type, falling back to "bin".
         */
        private fun resolveExtension(context: Context, uri: Uri): String {
            return uri.lastPathSegment
                ?.takeIf { it.isNotEmpty() && it.contains('.') }
                ?.substringAfterLast('.')
                ?: try {
                    context.contentResolver.getType(uri)
                        ?.takeIf { it.isNotEmpty() }
                        ?.split('/')
                        ?.lastOrNull()
                        ?.takeIf { it.isNotEmpty() }
                        ?: "bin"
                } catch (e: Exception) {
                    "bin"
                }
        }
    }
}
