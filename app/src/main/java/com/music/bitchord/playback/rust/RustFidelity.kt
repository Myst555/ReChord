package com.music.bitchord.playback.rust

import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import uniffi.dazzit_core.OutputStatus

/**
 * Static holder exposing Dazz It's Rust [OutputStatus] to UI composables.
 *
 * [PlaybackService] publishes its [RustFidelityBridge] here so that
 * [AudioPipelineDialog] and [SettingsAudioSections] can read the fidelity
 * label directly from Rust instead of from Kotlin's own AudioFidelity estimate.
 *
 * [outputStatus] is [OutputStatus.IDLE] until PlaybackService initializes
 * the bridge and Rust pushes its first label via [RustFidelityBridge.outputStatus].
 */
internal object RustFidelity {

    private var _outputStatus: StateFlow<OutputStatus> =
        MutableStateFlow(OutputStatus.IDLE).asStateFlow()
    val outputStatus: StateFlow<OutputStatus> get() = _outputStatus

    /**
     * Call once from PlaybackService.onCreate to bind this holder to the
     * service's RustFidelityBridge. After this, [outputStatus] emits the
     * bridge's labels (which come straight from Rust).
     */
    fun bind(bridge: RustFidelityBridge) {
        _outputStatus = bridge.outputStatus
    }
}
