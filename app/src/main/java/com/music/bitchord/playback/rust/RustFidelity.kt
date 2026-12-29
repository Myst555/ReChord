package com.music.bitchord.playback.rust

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.collect
import kotlinx.coroutines.launch
import kotlinx.coroutines.SupervisorJob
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
 *
 * A single stable [MutableStateFlow] backs [outputStatus], so existing
 * collectors keep receiving updates after [bind] is called.
 */
internal object RustFidelity {

    private val scope = CoroutineScope(Dispatchers.Main + SupervisorJob())

    private var collectionJob: Job? = null

    private val _outputStatus = MutableStateFlow(OutputStatus.IDLE)
    val outputStatus: StateFlow<OutputStatus> = _outputStatus.asStateFlow()

    /**
     * Call once from PlaybackService.onCreate to bind this holder to the
     * service's RustFidelityBridge. The bridge's outputStatus flow is
     * collected into this holder's stable StateFlow, so any existing
     * collector continues receiving updates.
     *
     * Call [unbind] when the service is destroyed to stop the collection
     * job and reset the status to IDLE.
     */
    fun bind(bridge: RustFidelityBridge) {
        unbind()
        collectionJob = scope.launch {
            bridge.outputStatus.collect { _outputStatus.value = it }
        }
    }

    /** Stop collecting from the bridge and reset status to IDLE. */
    fun unbind() {
        collectionJob?.cancel()
        collectionJob = null
        _outputStatus.value = OutputStatus.IDLE
    }
}
