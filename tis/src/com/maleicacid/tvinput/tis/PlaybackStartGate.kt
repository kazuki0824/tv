package com.maleicacid.tvinput.tis

/** Sessionが開始・切替に使い、同じ試行の結果とともに保持する入力。 */
class PlaybackStartRequest(
    var selection: TunerController.AvStreamSelection,
    val requiresCas: Boolean,
    val casLinkageReady: Boolean,
)

/** LiveSession が一つだけ所有する AV 再生 lifecycle。 */
sealed class PlaybackStartState {
    object Idle : PlaybackStartState()

    data class Starting(
        val request: PlaybackStartRequest,
    ) : PlaybackStartState()

    data class WaitingFirstOutput(
        val request: PlaybackStartRequest,
        val pipelineGeneration: Long,
    ) : PlaybackStartState()

    data class Started(
        val request: PlaybackStartRequest,
        val pipelineGeneration: Long,
    ) : PlaybackStartState()

    data class Failed(
        val request: PlaybackStartRequest,
        val pipelineGeneration: Long?,
    ) : PlaybackStartState()

    object Stopped : PlaybackStartState()
}

/** 同じ入力・CAS条件で開始済みまたは試行済みなら、section更新だけで再試行しない。 */
object PlaybackStartTransitions {
    fun shouldAttempt(
        state: PlaybackStartState,
        selection: TunerController.AvStreamSelection,
        requiresCas: Boolean,
        casLinkageReady: Boolean,
        canKeepAudio: (TunerController.AvStreamSelection, TunerController.AvStreamSelection) -> Boolean =
            { previous, next -> CodecFormatPolicy.sameAudioConfiguration(previous, next) },
    ): Boolean {
        val previous = request(state) ?: return true
        val input = previous.selection
        return previous.requiresCas != requiresCas || previous.casLinkageReady != casLinkageReady ||
            input.serviceKey != selection.serviceKey || input.pcrPid != selection.pcrPid ||
            input.audio?.elementaryPid != selection.audio?.elementaryPid ||
            input.subtitle?.elementaryPid != selection.subtitle?.elementaryPid ||
            input.subtitle?.dataComponentId != selection.subtitle?.dataComponentId ||
            input.superimpose?.elementaryPid != selection.superimpose?.elementaryPid ||
            input.superimpose?.dataComponentId != selection.superimpose?.dataComponentId ||
            !CodecFormatPolicy.sameVideoConfiguration(input.video, selection.video) ||
            (
                state is PlaybackStartState.Failed &&
                    PlaybackPipeline.PcmChannelMaskPolicy.multichannelMask(input.audioChannelConfiguration) !=
                    PlaybackPipeline.PcmChannelMaskPolicy.multichannelMask(selection.audioChannelConfiguration)
            ) ||
            !canKeepAudio(input, selection)
    }

    fun allowRetry(state: PlaybackStartState): PlaybackStartState =
        when (state) {
            PlaybackStartState.Stopped,
            is PlaybackStartState.Failed,
            -> PlaybackStartState.Idle

            else -> state
        }

    fun afterSuccessfulRestart(
        request: PlaybackStartRequest,
        pipelineGeneration: Long,
        firstOutputPending: Boolean,
    ): PlaybackStartState =
        if (firstOutputPending) {
            PlaybackStartState.WaitingFirstOutput(request, pipelineGeneration)
        } else {
            PlaybackStartState.Started(request, pipelineGeneration)
        }

    fun afterRestartResult(
        currentState: PlaybackStartState,
        request: PlaybackStartRequest,
        pipelineGeneration: Long,
        firstOutputPending: Boolean,
        started: Boolean,
    ): PlaybackStartState {
        if (pipelineGeneration < 0L) return currentState
        return if (started) {
            afterSuccessfulRestart(request, pipelineGeneration, firstOutputPending)
        } else {
            PlaybackStartState.Failed(request, pipelineGeneration)
        }
    }

    fun acceptsGeneration(
        state: PlaybackStartState,
        generation: Long,
    ): Boolean = pipelineGeneration(state) == generation

    fun acceptsUnavailable(
        state: PlaybackStartState,
        generation: Long,
    ): Boolean =
        (generation <= 0L || acceptsGeneration(state, generation)) &&
            !(state is PlaybackStartState.Failed && state.pipelineGeneration == generation)

    fun failCurrentGeneration(
        state: PlaybackStartState,
        failedGeneration: Long,
    ): PlaybackStartState {
        val request = request(state) ?: return state
        return if (pipelineGeneration(state) == failedGeneration) {
            PlaybackStartState.Failed(request, failedGeneration)
        } else {
            state
        }
    }

    fun request(state: PlaybackStartState): PlaybackStartRequest? =
        when (state) {
            is PlaybackStartState.Starting -> state.request
            is PlaybackStartState.WaitingFirstOutput -> state.request
            is PlaybackStartState.Started -> state.request
            is PlaybackStartState.Failed -> state.request
            PlaybackStartState.Idle, PlaybackStartState.Stopped -> null
        }

    fun pipelineGeneration(state: PlaybackStartState): Long? =
        when (state) {
            is PlaybackStartState.WaitingFirstOutput -> state.pipelineGeneration
            is PlaybackStartState.Started -> state.pipelineGeneration
            is PlaybackStartState.Failed -> state.pipelineGeneration
            PlaybackStartState.Idle, is PlaybackStartState.Starting, PlaybackStartState.Stopped -> null
        }
}
