# PCM Integration Boundary Contract

This document defines the contract between Dazz It's Rust Symphonia decoder
(`rust-core/src/decode.rs`, exposed via UniFFI as `RustDecoder`) and
ReChord's Kotlin playback layer (`app/src/main/java/com/music/bitchord/playback/rust/RustDecoder.kt`).

## Overview

Rust decodes local lossless files (FLAC, WAV, ALAC, PCM) to interleaved `f32`
PCM frames. Kotlin drives the decoder through UniFFI-generated bindings,
requesting frames on demand and delivering them to ReChord's existing output
pipeline. Rust never touches the audio output path — it is strictly a
read-only PCM producer.

## PCM Contract Properties

### Sample Format

| Property | Value |
|----------|-------|
| Representation | Interleaved IEEE-754 32-bit float (`f32`) |
| Range | Normalized `[-1.0, 1.0]` |
| Bit depth (decoded) | Reported via `DecodedTrackFormat.bitDepth` (16/24/32-bit integer PCM) |
| Layout | Interleaved per channel: L0, R0, L1, R1, ... |

The decoder always emits `f32` regardless of the source encoding. Kotlin is
responsible for converting to the output pipeline's expected format (see
`PcmBoundary` and `BitPerfectPcm`).

### Sample Rate

| Property | Value |
|----------|-------|
| Source | Actual decoded sample rate from the file metadata |
| Field | `DecodedTrackFormat.sampleRate` (Hz, `UInt`) |
| Guarantee | Never zero or fabricated; if the file lacks a valid sample rate, `open_fd`/`open_path` returns an error |

### Channels

| Property | Value |
|----------|-------|
| Source | Actual channel count from the file metadata |
| Field | `DecodedTrackFormat.channels` (`UByte`) |
| Layout | Interleaved per channel in file order (L0, R0, L1, R1, ... for stereo).<br>Channel count and interleaving are exposed, but no speaker-mapping metadata is provided. Kotlin must not assume a specific multichannel speaker assignment (front-left, center, LFE, surround, etc.) based solely on channel count. |

### Buffer

| Property | Value |
|----------|-------|
| Unit | Frames (one frame = one sample per channel) |
| Caller-supplied | `maxFrames` — upper bound on frames to return per `readF32` call |
| Returned | `List<Float>` of interleaved samples; size = frames × channels |
| Ownership | Kotlin owns the returned `List<Float>`; Rust retains no reference |
| Zero-copy | `readF32` allocates a new `Vec<f32>` on the Rust side and copies it across the UniFFI boundary. No buffer pooling is provided; Kotlin may pool `AudioBlock` instances downstream via `PcmBoundary`. |

### Timing

| Property | Value |
|----------|-------|
| Position | `positionMs()` — current decode cursor in milliseconds, derived from `position_frames / sample_rate × 1000` |
| Duration | `DecodedTrackFormat.durationMs` (ms, `ULong`; 0 when unknown or unavailable) |
| Total frames | `DecodedFormat.total_frames` (Rust side only; exposed via `totalFrames` on `DecodedTrackFormat`, `null` when unknown) |

### Seeking

| Property | Value |
|----------|-------|
| Method | `seekMs(positionMs)` |
| Input | Target position in milliseconds |
| Output | Actual position landed on (ms) — may differ slightly from target due to packet boundaries |
| Side effects | Clears buffered samples, resets EOF flag, repositions decode cursor |
| Conversion | Position ms → frame position via `position_frames = (ms / 1000) × sample_rate` |

### Backpressure

| Property | Value |
|----------|-------|
| Mechanism | Pull-based: Kotlin calls `readF32(maxFrames)` only when the output pipeline can consume more PCM |
| Rust behavior | Decodes just enough packets to fill the requested frame count; does not read ahead indefinitely |
| Kotlin responsibility | Throttle read calls to match output consumption rate; do not call `readF32` faster than the pipeline drains |
| Blocking | Decoding runs on a Kotlin coroutine dispatcher (not the Android main thread) |

### End of Stream

| Property | Value |
|----------|-------|
| Signal | `readF32` returns an empty `List<Float>` AND `isEof()` returns `true` |
| Distinction | An empty `List` with `isEof() == false` means "more data coming, wait" (should not happen with current implementation — empty only at EOF) |
| After EOF | Further `readF32` calls return empty lists; `seekMs` can reposition to resume |

### Errors

| Property | Value |
|----------|-------|
| Type | `uniffi.dazzit_core.PlayerException` (UniFFI error) |
| Categories | `Decode` (Symphonia decode failures), `Io` (file access failures) |
| Propagation | All `RustDecoder` methods that can fail return `Result` → Kotlin surfaces as `PlayerException` |
| Separation | Decoding errors (`PlayerException`) are distinct from output pipeline errors (handled by `OutputErrorRecoverer` in Kotlin) |

## UniFFI Boundary

### Rust (`rust-core/src/api.rs`)

```rust
#[derive(uniffi::Object)]
pub struct RustDecoder {
    inner: Mutex<crate::decode::DecodeSession>,
}

#[uniffi::export]
impl RustDecoder {
    #[uniffi::constructor]
    pub fn open_fd(input_fd: i32, hint_ext: String) -> Result<Self, PlayerError>;

    pub fn format(&self) -> DecodedTrackFormat;
    pub fn read_f32(&self, max_frames: u32) -> Result<Vec<f32>, PlayerError>;
    pub fn seek_ms(&self, position_ms: u64) -> Result<u64, PlayerError>;
    pub fn position_ms(&self) -> u64;
    pub fn is_eof(&self) -> bool;
}
```

### File descriptor ownership

- `open_fd(input_fd, hint_ext)` takes **ownership** of the file descriptor on Unix/Android via `std::os::unix::io::FromRawFd`.
- Kotlin must call `parcelFd.detachFd()` to transfer ownership to Rust.
- Ownership transfer model:
  - **Before detachment**: If `detachFd()` itself throws, Kotlin retains ownership of the fd.
  - **After detachment**: If `openFd()` subsequently fails (e.g. unsupported codec, invalid format), Rust has already assumed ownership via `File::from_raw_fd()`. The Rust-side `File` is dropped when the `DecodeSession` fails to construct, closing the descriptor. Kotlin must not close the fd after calling `open()`.
- `RustDecoder.close()` / `destroy()` releases the fd and the `DecodeSession`.

### Kotlin (`RustDecoder.kt`)

```kotlin
class RustDecoder private constructor(private val decoder: UniffiRustDecoder) : AutoCloseable {
    val format: DecodedTrackFormat
    fun readF32(maxFrames: Int): List<Float>
    fun seekMs(positionMs: Long): Long
    val positionMs: Long
    val isEof: Boolean
    override fun close()
    companion object {
        fun open(parcelFd: ParcelFileDescriptor, hintExt: String): RustDecoder?
    }
}
```

## Concurrency & Threading

- **Do not call `RustDecoder` methods on the Android main thread.** Decode work can block.
- All `RustDecoder` methods should be called from a single Kotlin coroutine scope/dedicated decoder thread to avoid lock contention on the Rust `Mutex<DecodeSession>`.
- A `DecodeSession` is valid for one track only. Create a new `RustDecoder` per track; call `close()` on track change, stop, or service destruction.
- Old decoder instances must be dropped before creating a new one for the same track, to prevent stale PCM from being mixed into the new track.

## Format vs. Output Format Separation

- **Decoded format** (`DecodedTrackFormat`) describes what the Rust decoder produced from the file.
- **Output format** is what Android's audio sink / USB DAC actually receives.
- These may differ. The decoder does not resample, convert bit depth, or remap channels.
- Kotlin must not report the decoded format to Rust's fidelity engine as `actualFormat` unless the DAC has been independently verified to receive that exact format.

## Safe Lifecycle Operations

| Operation | Requirement |
|-----------|-------------|
| Stop during decoding | Drop the `RustDecoder`; no further `readF32` calls |
| Track change | Close old decoder, create new one; clear any buffered PCM from the old track |
| Release / service destruction | Call `RustDecoder.close()` (and `RustFidelity.unbind()`) |
| Playback replaced | Old decoder's pending PCM must be discarded; never played as part of the new track |
