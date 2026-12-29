package com.music.bitchord.playback.rust

import android.content.Context
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import uniffi.dazzit_core.AudioFormat
import uniffi.dazzit_core.LocalCodec
import uniffi.dazzit_core.MixerBehavior
import uniffi.dazzit_core.OutputDeviceType
import uniffi.dazzit_core.OutputStatus
import uniffi.dazzit_core.VolumeMode
import uniffi.dazzit_core.Verification

/**
 * Kotlin-side bridge that owns the connection between ReChord's Android output
 * path and Dazz It's Rust fidelity engine.
 *
 * Rust is the sole authority for [OutputStatus]. Kotlin observes what Android
 * actually did with the output path (device, mixer behavior, format, effects,
 * volume mode), reports those facts via [reportOutputFacts], and Rust pushes
 * the recomputed label back through [RustPlayer.currentStatus].
 *
 * [outputStatus] is a [StateFlow] of the last label Rust computed. UI and
 * diagnostics read from this flow rather than from Kotlin's own AudioFidelity
 * estimate.
 *
 * Construct once per service lifetime (tied to PlaybackService).
 */
class RustFidelityBridge(private val rustPlayer: RustPlayer, private val context: Context) {

    /** Last fidelity label computed by Rust. */
    private val _outputStatus = MutableStateFlow(rustPlayer.currentStatus)
    val outputStatus: StateFlow<OutputStatus> = _outputStatus.asStateFlow()

    init {
        rustPlayer.onStatusChanged = { status ->
            _outputStatus.value = status
        }
    }

    /**
     * Tell Rust what Android actually did with the output path. Rust recomputes
     * the [OutputStatus] label and pushes it through [outputStatus].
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
        rustPlayer.reportOutputFacts(
            deviceId = deviceId,
            deviceType = deviceType,
            mixerBehaviorGranted = mixerBehaviorGranted,
            actualFormat = actualFormat,
            effectsActive = effectsActive,
            volumeMode = volumeMode,
            verification = verification,
        )
        // Rust pushes the new label through the observer; reflect it here too
        // so reads of [outputStatus] are current even before the callback fires.
        _outputStatus.value = rustPlayer.currentStatus
    }

    /**
     * Tell Rust what source is about to play. Call before starting a track so
     * Rust can compute the initial fidelity label.
     */
    fun loadSource(
        path: String,
        codec: LocalCodec,
        sampleRate: Int,
        bitDepth: Int,
        channels: Int,
    ) {
        rustPlayer.loadSource(
            path = path,
            codec = codec,
            sampleRate = sampleRate,
            bitDepth = bitDepth,
            channels = channels,
        )
    }

    /** Clear the current source (e.g. on stop / queue end). */
    fun clearSource() {
        rustPlayer.clearSource()
    }

    /**
     * Enable/disable the parametric EQ preset. While EQ changes audio, the
     * label can never be [OutputStatus.BIT_PERFECT].
     */
    fun setEq(preset: uniffi.dazzit_core.PeqPreset?) {
        rustPlayer.setEq(preset = preset)
    }

    /** Mark software TPDF dither active (forces [OutputStatus.PROCESSING]). */
    fun setDitherActive(active: Boolean) {
        rustPlayer.setDitherActive(active = active)
    }

    /** Mark software DSD-to-PCM decimation active (forces [OutputStatus.PROCESSING]). */
    fun setDsdDecimating(active: Boolean) {
        rustPlayer.setDsdDecimating(active = active)
    }

    /** Returns "Hello from Rust! dazzit-core v..." — proves the bridge is wired. */
    fun hello(): String = rustPlayer.hello()
}
