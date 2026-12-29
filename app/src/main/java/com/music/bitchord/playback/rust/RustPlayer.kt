package com.music.bitchord.playback.rust

import android.content.Context
import uniffi.dazzit_core.AudioFormat
import uniffi.dazzit_core.LocalCodec
import uniffi.dazzit_core.MixerBehavior
import uniffi.dazzit_core.OutputDeviceType
import uniffi.dazzit_core.OutputFacts
import uniffi.dazzit_core.OutputStatus
import uniffi.dazzit_core.PeqBand
import uniffi.dazzit_core.PeqPreset
import uniffi.dazzit_core.Player
import uniffi.dazzit_core.PlaybackObserver
import uniffi.dazzit_core.PlaybackState
import uniffi.dazzit_core.TrackSource
import uniffi.dazzit_core.VolumeMode
import uniffi.dazzit_core.Verification
import uniffi.dazzit_core.helloFromRust

/**
 * Kotlin-side wrapper around Dazz It's Rust [Player] fidelity engine.
 *
 * The Rust Player does not output audio — it is the sole authority for the
 * [OutputStatus] fidelity label. Kotlin observes Android's output path,
 * converts observations into Rust [OutputFacts], and calls [reportOutputFacts].
 * Rust recomputes the label and pushes changes back via [PlaybackObserver].
 *
 * Construct once per service lifetime (tied to PlaybackService). All methods
 * are thread-safe (the Rust Player is Mutex-guarded) but should be called from
 * the main thread to match observer callbacks.
 */
class RustPlayer(private val context: android.content.Context) : PlaybackObserver {

    private val player = Player()

    /** Last fidelity label computed by Rust; updated via on_output_status_changed. */
    @Volatile
    var currentStatus: OutputStatus = OutputStatus.IDLE
        private set

    /** Called whenever Rust pushes a new [OutputStatus] via on_output_status_changed. */
    var onStatusChanged: ((OutputStatus) -> Unit)? = null

    /** Last playback state pushed from Rust. */
    @Volatile
    var currentPlaybackState: PlaybackState = PlaybackState.Stopped
        private set

    /** Errors reported from Rust. */
    @Volatile
    var lastError: String? = null
        private set

    init {
        player.setObserver(this)
    }

    override fun onStateChanged(state: PlaybackState) {
        currentPlaybackState = state
    }

    override fun onTrackEnded() {
        // No-op: ReChord's session handles track-ended bookkeeping.
    }

    override fun onOutputStatusChanged(status: OutputStatus) {
        currentStatus = status
        onStatusChanged?.invoke(status)
    }

    override fun onStreamStats(bufferMs: UInt, underruns: UInt) {
        // No-op: ReChord's NerdStats handles stream stats.
    }

    override fun onError(message: String) {
        lastError = message
    }

    /**
     * Report what Android actually did with the output path. Rust recomputes
     * the [OutputStatus] label and pushes it via [onOutputStatusChanged].
     *
     * Call this whenever the output device, mixer behavior, format, effects,
     * or volume mode changes.
     */
    fun reportOutputFacts(
        deviceId: Int,
        deviceType: OutputDeviceType,
        mixerBehaviorGranted: MixerBehavior,
        actualFormat: AudioFormat?,
        effectsActive: Boolean,
        volumeMode: VolumeMode,
        verification: Verification,
    ) {
        val facts = OutputFacts(
            deviceId = deviceId,
            deviceType = deviceType,
            mixerBehaviorGranted = mixerBehaviorGranted,
            actualFormat = actualFormat,
            effectsActive = effectsActive,
            volumeMode = volumeMode,
            verification = verification,
        )
        player.reportOutputFacts(facts)
    }

    /**
     * Tell the engine what is about to play. Call before starting a track so
     * Rust can compute the initial fidelity label.
     */
    fun loadSource(
        path: String,
        codec: LocalCodec,
        sampleRate: Int,
        bitDepth: Int,
        channels: Int,
    ) {
        val source = TrackSource.LocalFile(path = path, codec = codec)
        val format = AudioFormat(
            sampleRate = sampleRate.toUInt(),
            bitDepth = bitDepth.toUShort(),
            channels = channels.toUByte(),
        )
        player.loadSource(source = source, format = format)
    }

    fun loadSource(source: TrackSource, format: AudioFormat) {
        player.loadSource(source = source, format = format)
    }

    /** Clear the current source (e.g. on stop / queue end). */
    fun clearSource() {
        player.clearSource()
    }

    /**
     * Enable/disable the parametric EQ preset. While EQ changes audio,
     * the label can never be [OutputStatus.BIT_PERFECT].
     *
     * Pass `null` to disable EQ.
     */
    fun setEq(preset: PeqPreset?) {
        player.setEq(preset = preset)
    }

    /** Mark software TPDF dither active (forces [OutputStatus.Processing]). */
    fun setDitherActive(active: Boolean) {
        player.setDitherActive(active = active)
    }

    /** Mark software DSD-to-PCM decimation active (forces [OutputStatus.Processing]). */
    fun setDsdDecimating(active: Boolean) {
        player.setDsdDecimating(active = active)
    }

    /**
     * Smoke test: proves the Kotlin↔Rust bridge is wired. Returns
     * "Hello from Rust! dazzit-core v0.0.1".
     */
    fun hello(): String {
        return helloFromRust()
    }

    override fun toString(): String = "RustPlayer(status=$currentStatus)"
}
