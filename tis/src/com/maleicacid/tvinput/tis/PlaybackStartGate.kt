package com.maleicacid.tvinput.tis

import com.maleicacid.tvinput.aribsi.NativeAribSiParser
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.common.TsPid

data class DecoderConfigurationIdentity(
    val aacProfile: Int?,
    val avc: com.maleicacid.tvinput.aribsi.AribAvcSignaling?,
    val audioConfigHex: String?,
    val audioConfigHeader: com.maleicacid.tvinput.aribsi.AribAudioConfigHeader?,
    val audioChannelMask: Int?,
    val audioConfigResolved: Boolean? = null,
) {
    @Suppress("ReturnCount")
    internal fun matches(other: DecoderConfigurationIdentity?): Boolean {
        if (this == other) return true
        val first = audioConfigHex ?: return false
        val second = other?.audioConfigHex ?: return false
        return copy(audioConfigHex = second) == other &&
            NativeAribSiParser.sameSignaledAacDecoderConfiguration(first, second)
    }

    companion object {
        // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
        @Suppress("MagicNumber")
        fun from(
            stream: com.maleicacid.tvinput.aribsi.AribElementaryStream,
            audioChannelConfiguration: String? = null,
        ): DecoderConfigurationIdentity {
            val audio = TunerSelectionPolicy.isSupportedAudioStreamType(stream.streamType)
            val aac = stream.streamType == 0x0f
            val channelMask = PlaybackPipeline.PcmChannelMaskPolicy.multichannelMask(audioChannelConfiguration)
            return DecoderConfigurationIdentity(
                aacProfile =
                    if (aac) {
                        CodecFormatPolicy.aacProfile(
                            stream.codecFacts.audioConfigHeader?.audioObjectType,
                            stream.codec,
                        )
                    } else {
                        null
                    },
                avc = stream.codecFacts.avc.takeIf { stream.streamType == 0x1b },
                audioConfigHex =
                    stream.codecFacts.audioConfigHex
                        ?.lowercase()
                        .takeIf { aac },
                audioConfigHeader = stream.codecFacts.audioConfigHeader.takeIf { aac },
                audioChannelMask = channelMask.takeIf { audio },
                audioConfigResolved = stream.codecFacts.resolved.takeIf { aac },
            )
        }
    }
}

data class AvPlaybackSignature(
    val serviceKey: ServiceKey,
    val pcrPid: TsPid?,
    val videoPid: TsPid?,
    val videoStreamType: Int?,
    val audioPid: TsPid?,
    val audioStreamType: Int?,
    val clear: Boolean,
    val keyTokenAvailable: Boolean,
    val subtitlePid: TsPid? = null,
    val subtitleDataComponentId: Int? = null,
    val superimposePid: TsPid? = null,
    val superimposeDataComponentId: Int? = null,
    val videoConfiguration: DecoderConfigurationIdentity? = null,
    val audioConfiguration: DecoderConfigurationIdentity? = null,
) {
    internal fun matches(other: AvPlaybackSignature): Boolean =
        this == other ||
            (
                copy(audioConfiguration = other.audioConfiguration) == other &&
                    audioConfiguration?.matches(other.audioConfiguration) == true
            )
}

/** LiveSession が一つだけ所有する AV 再生 lifecycle。 */
sealed class PlaybackStartState {
    object Idle : PlaybackStartState()

    data class Starting(
        val signature: AvPlaybackSignature,
    ) : PlaybackStartState()

    data class WaitingFirstOutput(
        val signature: AvPlaybackSignature,
        val pipelineGeneration: Long,
    ) : PlaybackStartState()

    data class Started(
        val signature: AvPlaybackSignature,
        val pipelineGeneration: Long,
    ) : PlaybackStartState()

    data class Failed(
        val signature: AvPlaybackSignature,
        val pipelineGeneration: Long?,
    ) : PlaybackStartState()

    object Stopped : PlaybackStartState()
}

/**
 * [PlaybackStartState] を保持しない純粋な遷移判定。
 *
 * section 更新は頻繁に発生するため、同じ AV 署名の開始済み・開始中・失敗済み状態では
 * 再試行しない。Surface 再接続など外部条件が変化した場合だけ [allowRetry] で Idle へ戻す。
 */
object PlaybackStartTransitions {
    fun shouldAttempt(
        state: PlaybackStartState,
        signature: AvPlaybackSignature,
    ): Boolean = this.signature(state)?.matches(signature) != true

    /** 同値確認済みの署名だけを取り込み、比較のための再解析を繰り返さない。 */
    internal fun withEquivalentSignature(
        state: PlaybackStartState,
        signature: AvPlaybackSignature,
    ): PlaybackStartState {
        if (this.signature(state) == signature) return state
        return when (state) {
            is PlaybackStartState.Starting -> state.copy(signature = signature)
            is PlaybackStartState.WaitingFirstOutput -> state.copy(signature = signature)
            is PlaybackStartState.Started -> state.copy(signature = signature)
            is PlaybackStartState.Failed -> state.copy(signature = signature)
            PlaybackStartState.Idle, PlaybackStartState.Stopped -> state
        }
    }

    fun allowRetry(state: PlaybackStartState): PlaybackStartState =
        when (state) {
            PlaybackStartState.Stopped,
            is PlaybackStartState.Failed,
            -> PlaybackStartState.Idle

            else -> state
        }

    fun afterSuccessfulRestart(
        signature: AvPlaybackSignature,
        pipelineGeneration: Long,
        firstOutputPending: Boolean,
    ): PlaybackStartState =
        if (firstOutputPending) {
            PlaybackStartState.WaitingFirstOutput(signature, pipelineGeneration)
        } else {
            PlaybackStartState.Started(signature, pipelineGeneration)
        }

    fun afterRestartResult(
        currentState: PlaybackStartState,
        signature: AvPlaybackSignature,
        pipelineGeneration: Long,
        firstOutputPending: Boolean,
        started: Boolean,
    ): PlaybackStartState {
        if (pipelineGeneration < 0L) return currentState
        return if (started) {
            afterSuccessfulRestart(signature, pipelineGeneration, firstOutputPending)
        } else {
            PlaybackStartState.Failed(signature, pipelineGeneration)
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
        val signature = signature(state) ?: return state
        return if (pipelineGeneration(state) == failedGeneration) {
            PlaybackStartState.Failed(signature, failedGeneration)
        } else {
            state
        }
    }

    fun signature(state: PlaybackStartState): AvPlaybackSignature? =
        when (state) {
            is PlaybackStartState.Starting -> state.signature

            is PlaybackStartState.WaitingFirstOutput -> state.signature

            is PlaybackStartState.Started -> state.signature

            is PlaybackStartState.Failed -> state.signature

            PlaybackStartState.Idle,
            PlaybackStartState.Stopped,
            -> null
        }

    fun pipelineGeneration(state: PlaybackStartState): Long? =
        when (state) {
            is PlaybackStartState.WaitingFirstOutput -> state.pipelineGeneration

            is PlaybackStartState.Started -> state.pipelineGeneration

            is PlaybackStartState.Failed -> state.pipelineGeneration

            PlaybackStartState.Idle,
            is PlaybackStartState.Starting,
            PlaybackStartState.Stopped,
            -> null
        }
}
