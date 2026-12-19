package com.maleicacid.tvinput.tis

import android.app.AlarmManager
import android.content.Context
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioTrack
import android.media.MediaCodec
import android.media.MediaCodecList
import android.media.MediaFormat
import android.media.MediaSync
import android.media.MediaTimestamp
import android.media.PlaybackParams
import android.media.tv.tuner.Tuner
import android.media.tv.tuner.filter.AvSettings
import android.media.tv.tuner.filter.Filter
import android.media.tv.tuner.filter.FilterCallback
import android.media.tv.tuner.filter.FilterEvent
import android.media.tv.tuner.filter.MediaEvent
import android.media.tv.tuner.filter.PesEvent
import android.media.tv.tuner.filter.PesSettings
import android.media.tv.tuner.filter.RestartEvent
import android.media.tv.tuner.filter.TsFilterConfiguration
import android.os.Handler
import android.os.HandlerThread
import android.os.Looper
import android.os.SystemClock
import android.util.Log
import android.view.Surface
import com.maleicacid.tvinput.aribsi.AacConfigurationProbeException
import com.maleicacid.tvinput.aribsi.AribAacConfiguration
import com.maleicacid.tvinput.aribsi.AribAvcSignaling
import com.maleicacid.tvinput.aribsi.AribCodecFacts
import com.maleicacid.tvinput.aribsi.AribComponentEntry
import com.maleicacid.tvinput.aribsi.AribElementaryStream
import com.maleicacid.tvinput.aribsi.NativeAribCaptionFactParser
import com.maleicacid.tvinput.aribsi.NativeAribSiParser
import com.maleicacid.tvinput.aribsi.NativeSiException
import com.maleicacid.tvinput.aribsi.generated.AacConfigurationMatchDto
import com.maleicacid.tvinput.aribsi.generated.AacFramePresentationDto
import com.maleicacid.tvinput.aribsi.generated.AacFrontPairDto
import com.maleicacid.tvinput.aribsi.generated.AacProbeStatusDto
import com.maleicacid.tvinput.aribsi.generated.AdtsConfigurationDto
import com.maleicacid.tvinput.aribsi.matches
import com.maleicacid.tvinput.common.CaptionTimestamp
import com.maleicacid.tvinput.common.LogTags
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.common.TsPid
import java.nio.ByteBuffer
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong
import java.util.concurrent.atomic.AtomicReference

// 同じ所有者の状態と解放順を維持し、行数だけを理由に責務を分割しない。
// 同じ状態・境界を扱う操作群を一つの所有者に保つ。
@Suppress("LargeClass", "TooManyFunctions")
class PlaybackPipeline(
    private val inputId: String,
    private val sessionId: String?,
    private val sessionContext: Context? = null,
    private val openCaptionInput: (AribElementaryStream) -> CaptionInput = { CaptionInput(it) },
    private val captionInputAllowed: (AribElementaryStream) -> Boolean = { true },
) : AutoCloseable {
    class CaptionInput internal constructor(
        val stream: AribElementaryStream,
        private val admitted: (CaptionInput) -> Boolean = { true },
    ) {
        val isCurrent: Boolean get() = admitted(this)

        internal val sourceId: String =
            if (TunerSelectionPolicy.isSuperimposeStream(stream)) {
                TunerSelectionPolicy.trackIdForSuperimpose(stream)
            } else {
                TunerSelectionPolicy.subtitleSourceId(stream)
            }

        @Volatile internal var parser: NativeAribCaptionFactParser? = null
            private set

        @Volatile internal var languages = emptyList<NativeAribCaptionFactParser.Language>()

        @Synchronized
        internal fun parserForPes(): NativeAribCaptionFactParser? {
            if (!isCurrent) return null
            return parser
                ?: NativeAribCaptionFactParser(TunerSelectionPolicy.isSuperimposeStream(stream)).also { parser = it }
        }

        @Synchronized
        internal fun closeParser() {
            parser?.close()
            parser = null
        }
    }

    private class CaptionFilter(
        val filter: Filter,
        val input: CaptionInput,
    )

    private val executor =
        LifecycleSerialExecutor(
            "maleicacid-playback-$inputId",
            maxPendingDataTasks = (AV_FILTER_BUFFER_BYTES / KIB).toInt(),
        )
    private val mainHandler = Handler(Looper.getMainLooper())
    private val codecCallbackThread = HandlerThread("maleicacid-codec-$inputId").apply { start() }
    private val codecCallbackHandler = Handler(codecCallbackThread.looper)

    // 映像のnative入力・出力待機をplayback ownerとCodec callback配送の双方から切り離す。
    private val videoRenderThread = HandlerThread("maleicacid-video-render-$inputId").apply { start() }
    private val videoRenderHandler = Handler(videoRenderThread.looper)

    private data class CaptionRefresh(
        val generation: Long,
        val subtitle: AribElementaryStream?,
        val superimpose: AribElementaryStream?,
    )

    private val captionRefreshLock = Any()
    private var pendingCaptionRefresh: CaptionRefresh? = null
    private var captionRefreshReservation: Any? = null
    private var applyingCaptionRefresh = false

    // render出力待機中だけ、停止要求から起床対象のMediaSyncを参照する。
    private val blockedVideoOutputSync = AtomicReference<MediaSync?>(null)
    private var surface: Surface? = null
    private var streamVolume: Float = 1.0f

    @Volatile var playbackGeneration: Long = 0L
        private set
    private var onVideoAvailable: (Long) -> Unit = {}
    private var onVideoUnavailable: (PlaybackUnavailable) -> Unit = {}
    private var onAudioPresentationChanged: (Long) -> Unit = {}
    private var onVideoFormatDiscovered: (Long, VideoFormatInfo) -> Unit = { _, _ -> }
    private var onSubtitlePes: (Long, String, CaptionInput, ByteArray, CaptionTimestamp) -> Unit = { _, _, _, _, _ -> }
    private var onSubtitleContinuityLost: (Long, String, CaptionInput) -> Unit = { _, _, _ -> }
    private val captionManagementExpiryTasks = mutableMapOf<CaptionInput, AlarmManager.OnAlarmListener>()
    private var onPlaybackGenerationRestarted: (PlaybackGenerationRestart) -> Unit = {}

    @Volatile private var videoFilter: Filter? = null

    @Volatile private var audioFilter: Filter? = null

    @Volatile private var subtitleFilter: CaptionFilter? = null

    @Volatile private var superimposeFilter: CaptionFilter? = null
    private var videoDecoder: VideoDecoderPipeline? = null
    private var audioDecoder: AudioDecoderPipeline? = null
    private var mediaSync: MediaSync? = null
    private var mediaSyncReleasePending = false
    private var mediaSyncInputSurface: Surface? = null
    private var audioTrack: AudioTrack? = null
    private var audioRoutingListener: android.media.AudioRouting.OnRoutingChangedListener? = null
    private var mediaSyncStarted = false
    private var mediaSyncSurfaceFailed = false
    private var videoInputQueued = false
    private var audioInputQueued = false
    private var videoPathExpected = false
    private var audioPathExpected = false
    private var activeChannel: TunerController.ResolvedChannel? = null
    private var activeTuner: Tuner? = null
    private var activeSelection: TunerController.AvStreamSelection? = null
    private var waitingAvailabilityArm: AvailabilityArm? = null
    private var nextAvailabilityArmSequence: Long = 1L
    private var videoAvailabilityMode: VideoAvailabilityMode? = null
    private val ptsEpochCoordinator = PtsEpochCoordinator()
    private val outstandingAudioOutputs = linkedMapOf<Int, AudioOutput>()
    private var nextAudioBufferId = 0
    private var audioOutputBackpressureStartedAtMs: Long? = null
    private var pcmOutputBudgetRejections = 0L
    private val videoAvailableNotified = AtomicBoolean(false)
    private var videoOutputStallTask: Runnable? = null
    private var oversizedSamplesDropped: Int = 0
    private var malformedSamplesDropped: Int = 0
    private var decoderBackpressureDrops: Int = 0
    private var subtitleMissingPtsSamples: Int = 0
    private val released = AtomicBoolean(false)
    private val resourceCleanup = ResourceCleanup()
    private val captionCloseRetryQueued = AtomicBoolean(false)
    private val dataPathProgress = PlaybackDataPathProgress()
    // DEBUG診断専用。再生制御・資源会計には使用しない。

    private val audioFilterCallbackSequence = AtomicLong(0L)
    private val lastAudioFilterCallbackNs = AtomicLong(0L)
    private var resourceActivityReported = false

    private data class RenderSubmission(
        val codec: MediaCodec,
        val index: Int,
        val completed: java.util.concurrent.CompletableFuture<RuntimeException?>,
        var deferredFatal: MediaCodec.CodecException? = null,
    )

    private data class InputSubmission(
        val codec: MediaCodec,
        val index: Int,
        val sample: MediaSample,
        val completed: java.util.concurrent.CompletableFuture<RuntimeException?> =
            java.util.concurrent.CompletableFuture(),
        // workerが完了通知前に設定し、ownerはFuture完了後にだけ読む。
        var queued: Boolean = false,
        var queueDurationNs: Long = 0L,
    )

    private enum class VideoAvailabilityMode {
        MEDIA_SYNC_FINAL_OUTPUT_EXACT,
        MEDIA_CODEC_TO_MEDIASYNC_INPUT_COMPAT,
    }

    enum class PlaybackUnavailableReason {
        SURFACE_DETACHED,
        SURFACE_NOT_SET,
        VIDEO_FILTER_NOT_STARTED,
        AUDIO_FILTER_NOT_STARTED,
        VIDEO_OUTPUT_RENDER_FAILED,
        VIDEO_CODEC_ERROR,
        RECOVERABLE_CODEC_ERROR,
        CODEC_RESOURCES_RECLAIMED,
        COMPRESSED_INPUT_LOSS,
        AUDIO_FALLBACK_REQUIRED,
        PLAYBACK_RECOVERY_FAILED,
        CODEC_CONFIG_TIMEOUT,
        FIRST_FRAME_TIMEOUT,
        UNSUPPORTED_VIDEO_STREAM,
        UNSUPPORTED_AUDIO_STREAM,
        AUDIO_UNAVAILABLE,
        INVALID_MEDIA_TIMESTAMP,
        CAS_NO_KEY,
        UNKNOWN,
    }

    data class PlaybackUnavailable(
        val reason: PlaybackUnavailableReason,
        val detail: String = "",
        val generation: Long = 0L,
    )

    data class StartResult(
        val startedVideo: Boolean,
        val startedAudio: Boolean,
        val diagnostics: List<String> = emptyList(),
        val firstFramePending: Boolean = false,
        val generation: Long = -1L,
    ) {
        companion object {
            internal fun failedAfterRestart(
                generation: Long,
                diagnostics: List<String>,
            ) = StartResult(
                startedVideo = false,
                startedAudio = false,
                diagnostics = diagnostics,
                generation = generation,
            )
        }
    }

    data class AudioSwitchResult(
        val switchedAudio: Boolean,
        val diagnostics: List<String> = emptyList(),
        val firstFramePending: Boolean = false,
        val generation: Long = -1L,
        val previousInputClosed: Boolean = false,
    )

    data class PlaybackGenerationRestart(
        val originGeneration: Long,
        val result: StartResult,
    )

    enum class DualMonoPresentation { MAIN, SUB, MAIN_SUB }

    data class VideoFormatInfo(
        val streamType: Int,
        val mime: String,
        val width: Int,
        val height: Int,
        val displayAspectRatio: Double? = null,
    )

    // MPEG-TSのstream_typeとAndroid MIMEの対応表を直接照合する。
    @Suppress("MagicNumber")
    internal enum class VideoCodecKind(
        val streamType: Int,
        val mime: String,
    ) {
        MPEG2(0x02, MediaFormat.MIMETYPE_VIDEO_MPEG2),
        AVC(0x1b, MediaFormat.MIMETYPE_VIDEO_AVC),
        HEVC(0x24, MediaFormat.MIMETYPE_VIDEO_HEVC),
        ;

        companion object {
            fun fromStreamType(streamType: Int): VideoCodecKind? = entries.firstOrNull { it.streamType == streamType }
        }
    }

    // MPEG-TSのstream_typeとAndroid MIMEの対応表を直接照合する。
    @Suppress("MagicNumber")
    private enum class AudioCodecKind(
        val streamType: Int,
        val mime: String,
    ) {
        MPEG1(0x03, MediaFormat.MIMETYPE_AUDIO_MPEG),
        MPEG2(0x04, MediaFormat.MIMETYPE_AUDIO_MPEG),
        AAC_ADTS(0x0f, MediaFormat.MIMETYPE_AUDIO_AAC),
        ;

        companion object {
            fun fromStreamType(streamType: Int): AudioCodecKind? = entries.firstOrNull { it.streamType == streamType }
        }
    }

    private data class MediaSample(
        val event: MediaEvent,
        val block: MediaCodec.LinearBlock,
        val offset: Int,
        val size: Int,
        val presentationTimeUs: Long,
        val isAudio: Boolean,
    ) {
        var startupAacLayout: AacFramePresentationDto? = null
        var verifiedAacConfiguration: AribAacConfiguration? = null
        var verifiedAacInputCurrent: (() -> Boolean)? = null
        var aacConfigurationError: IllegalArgumentException? = null
    }

    private data class AvailabilityArm(
        val generation: Long,
        val armSequence: Long,
        val armedAtNanoTime: Long,
    )

    private data class PendingVideoOutput(
        val index: Int,
        val presentationTimeUs: Long,
    )

    private data class AudioOutput(
        val codec: MediaCodec,
        val codecReclaimed: AtomicReference<MediaCodec.CodecException?>,
        val index: Int,
        val frame: MediaCodec.OutputFrame,
        val block: MediaCodec.LinearBlock,
        val bytes: ByteBuffer,
        val size: Int,
        val presentationTimeUs: Long,
    ) {
        var releaseAttempted = false
    }

    private data class OutputPcmFormat(
        val sampleRate: Int,
        val channelCount: Int,
        val channelMask: Int,
    )

    data class MediaClockSnapshot(
        val mediaTimeUs: Long,
        val nanoTime: Long,
        val clockRate: Float,
    )

    @Suppress("MaxLineLength")
    private fun <T> runOnPlaybackExecutorBlocking(
        cleanup: Boolean = false,
        action: () -> T,
    ): T =
        try {
            executor.callControl(PLAYBACK_CONTROL_WAIT_MS, cleanup = cleanup) {
                check(cleanup || !released.get()) { "解放中のownerへ通常controlを実行できません" }
                action()
            }
        } catch (error: ControlResultUnknownException) {
            released.set(true)
            executor.executeCleanupControl {
                runCatching { release() }.onFailure {
                    Log.w(LogTags.TIS, "結果未確定controlの後片付けを再試行まで保持します", it)
                }
            }
            throw error
        }

    // Frameworkのcallback lock内では配送だけを行い、ownerやpermitを待たない。
    private val filterCallbackExecutor = java.util.concurrent.Executor { task -> task.run() }

    // Filter容量会計とcallback所有権を一つの受付境界に保つ。
    @Suppress("MagicNumber", "MaxLineLength", "LongMethod", "CyclomaticComplexMethod")
    private fun enqueuePlaybackFilterEvents(
        events: Array<FilterEvent>,
        onCapacity: () -> Unit,
        isAudio: Boolean = false,
        action: () -> Unit,
    ) {
        // payloadとeventごとの保守的な1KiB帳簿予約を同じ既存permitへ課金する。件数64では判定しない。
        val payloadBytes =
            events.fold(0L) { total, event ->
                val length =
                    when (event) {
                        is MediaEvent -> event.dataLength.coerceAtLeast(0L)
                        is PesEvent -> event.dataLength.toLong().coerceIn(0L, SUBTITLE_FILTER_BUFFER_BYTES)
                        else -> 0L
                    }
                // Longに収まらない合計も、既存の容量拒否へ渡す。
                total + length.coerceAtMost(Long.MAX_VALUE - total)
            }
        val payloadSlots = payloadBytes / KIB + if (payloadBytes % KIB == 0L) 0L else 1L
        val requestedSlots = 1L + events.size + payloadSlots
        // 合法な単一eventの予約は最大payload枠を上限にする。境界付近だけが拒否される逆転を防ぐ。
        // 上限を超える単一eventと複数eventの超過分は丸めずに拒否する。
        val slots =
            if (events.size == 1 && payloadBytes <= AV_FILTER_BUFFER_BYTES) {
                requestedSlots.coerceAtMost(AV_FILTER_BUFFER_BYTES / KIB).toInt()
            } else {
                requestedSlots.coerceAtMost(Int.MAX_VALUE.toLong()).toInt()
            }
        // 入口ではcallback/ownerを待たず、DEBUG採取時だけ実際のowner待ち時間を測る。
        val submittedAtNs = if (Log.isLoggable(LogTags.TIS, Log.DEBUG)) System.nanoTime() else 0L
        val audioCallbackSequence = if (isAudio && submittedAtNs != 0L) audioFilterCallbackSequence.incrementAndGet() else 0L
        val previousAudioCallbackNs =
            if (audioCallbackSequence != 0L) lastAudioFilterCallbackNs.getAndSet(submittedAtNs) else 0L
        executor.executeCallback(
            isReleased = released::get,
            onFailure = ::handleSubmissionFailure,
            dataSlots = slots,
            onCapacity = {
                Log.w(
                    LogTags.TIS,
                    "PLAYBACK_CALLBACK_BUDGET_REJECT sessionId=$sessionId generation=$playbackGeneration " +
                        "events=${events.size} payloadBytes=$payloadBytes reservedKiB=$slots",
                )
                onCapacity()
            },
            onDiscard = { events.filterIsInstance<MediaEvent>().forEach(::releaseMediaEvent) },
            action = {
                if (submittedAtNs != 0L) {
                    val ownerWaitUs = (System.nanoTime() - submittedAtNs) / 1_000L
                    if (audioCallbackSequence != 0L) {
                        logAudioFilterTiming(
                            audioCallbackSequence,
                            submittedAtNs,
                            previousAudioCallbackNs,
                            ownerWaitUs,
                            payloadBytes,
                        )
                    }
                    val recorded =
                        dataPathProgress.count(PlaybackDataPathProgress.Stage.MEDIA_EVENT, true) +
                            dataPathProgress.count(PlaybackDataPathProgress.Stage.MEDIA_EVENT, false)
                    if (recorded % 64L == 0L) {
                        Log.d(
                            LogTags.TIS,
                            "PLAYBACK_CALLBACK_OWNER_LATENCY sessionId=$sessionId generation=$playbackGeneration " +
                                "events=${events.size} payloadBytes=$payloadBytes reservedKiB=$slots " +
                                "ownerWaitUs=$ownerWaitUs",
                        )
                    }
                }
                action()
            },
        )
    }

    // 実測時刻だけを記録し、音声の受付順・再生制御には干渉しない。
    @Suppress("MaxLineLength")
    private fun logAudioFilterTiming(
        sequence: Long,
        submittedAtNs: Long,
        previousSubmittedAtNs: Long,
        ownerWaitUs: Long,
        payloadBytes: Long,
    ) {
        val callbackGapUs =
            if (previousSubmittedAtNs in 1L..submittedAtNs) {
                (submittedAtNs - previousSubmittedAtNs) / NANOS_PER_MICROSECOND
            } else {
                -1L
            }
        val sampled = sequence == 1L || sequence % AUDIO_DIAGNOSTIC_SAMPLE_INTERVAL == 0L
        val slow = callbackGapUs >= AUDIO_DIAGNOSTIC_SLOW_US || ownerWaitUs >= AUDIO_DIAGNOSTIC_SLOW_US
        if (!sampled && !slow) return
        Log.d(
            LogTags.TIS,
            "PLAYBACK_AUDIO_FILTER_TIMING sessionId=$sessionId generation=$playbackGeneration " +
                "sequence=$sequence callbackGapUs=$callbackGapUs ownerWaitUs=$ownerWaitUs " +
                "payloadBytes=$payloadBytes",
        )
    }

    private fun enqueuePlaybackAction(action: () -> Unit) {
        executor.executeOrderedCallback(
            isReleased = released::get,
            onFailure = ::handleSubmissionFailure,
            action = action,
        )
    }

    private fun enqueuePlaybackControl(action: () -> Unit) {
        executor.executeCallback(
            control = true,
            isReleased = released::get,
            onFailure = ::handleSubmissionFailure,
            action = action,
        )
    }

    private fun handleSubmissionFailure(error: RuntimeException) {
        if (!released.compareAndSet(false, true)) return
        Log.w(LogTags.TIS, "playback owner投入失敗: 同じownerで解放します", error)
        executor.executeTerminalCleanup {
            val generation = playbackGeneration
            completePlaybackFailureAction(generation, onVideoUnavailable) {
                try {
                    onVideoUnavailable(
                        PlaybackUnavailable(
                            PlaybackUnavailableReason.PLAYBACK_RECOVERY_FAILED,
                            error.message.orEmpty(),
                            generation,
                        ),
                    )
                } finally {
                    release()
                }
            }
        }
    }

    fun setCallbacks(
        onAvailable: (Long) -> Unit,
        onUnavailable: (PlaybackUnavailable) -> Unit,
    ) {
        runOnPlaybackExecutorBlocking {
            onVideoAvailable = onAvailable
            onVideoUnavailable = onUnavailable
        }
    }

    fun setOnAudioPresentationChanged(callback: (Long) -> Unit) {
        runOnPlaybackExecutorBlocking { onAudioPresentationChanged = callback }
    }

    data class AudioPresentationOutput(
        val pid: TsPid,
        val selectable: Boolean,
        val applied: DualMonoPresentation?,
    )

    private data class AacInputPresentation(
        val configuration: AdtsConfigurationDto?,
        val elementOrder: Int?,
        val dualMono: Boolean?,
        val frontPair: AacFrontPairDto?,
        val fixedAdtsConfiguration: Boolean,
    )

    fun updateAudioPresentation(
        service: ServiceKey,
        streams: List<AribElementaryStream>,
        componentFor: (Int?) -> AribComponentEntry?,
    ): AudioPresentationOutput? =
        runOnPlaybackExecutorBlocking {
            val selection = activeSelection?.takeIf { it.serviceKey == service }
            val audio = selection?.audio
            if (audio == null || audioFilter == null) return@runOnPlaybackExecutorBlocking null
            val stream =
                matchingAudioStream(selection, audio, streams, componentFor)
                    ?: return@runOnPlaybackExecutorBlocking null
            val component = componentFor(stream.componentTag)
            val eit = component?.dualMono
            val signalingChanged = audio.codecFacts.audioConfigHex != stream.codecFacts.audioConfigHex
            if (signalingChanged) audioDecoder?.updateAacSignaling(stream, sameInput = true)
            activeSelection = selection.copy(audio = stream, audioDualMono = eit)
            if (signalingChanged) {
                audioDecoder?.publishRefreshedAudioPresentation(eit, true)
            } else {
                audioDecoder?.updateEitPresentation(eit)
            }
            audioDecoder?.presentationOutput(audio.elementaryPid)
        }

    fun audioPresentationOutput(
        service: ServiceKey,
        streams: List<AribElementaryStream>,
        componentFor: (Int?) -> AribComponentEntry? = { null },
    ): AudioPresentationOutput? =
        runOnPlaybackExecutorBlocking {
            val selection = activeSelection?.takeIf { it.serviceKey == service }
            val audio = selection?.audio
            if (audio == null || audioFilter == null) return@runOnPlaybackExecutorBlocking null
            matchingAudioStream(selection, audio, streams, componentFor) ?: return@runOnPlaybackExecutorBlocking null
            audioDecoder?.presentationOutput(audio.elementaryPid)
        }

    private fun matchingAudioStream(
        selection: TunerController.AvStreamSelection,
        audio: AribElementaryStream,
        streams: List<AribElementaryStream>,
        componentFor: (Int?) -> AribComponentEntry?,
    ): AribElementaryStream? {
        val stream =
            streams.firstOrNull {
                it.elementaryPid == audio.elementaryPid && it.streamType == audio.streamType &&
                    TunerSelectionPolicy.isSupportedAudioStream(it)
            } ?: return null
        val decoder = audioDecoder
        val sameConfiguration =
            CodecFormatPolicy.sameAudioConfiguration(selection, selection.copy(audio = stream)) { asc ->
                decoder?.matchesConfiguredAac(asc) == true
            }
        val configuration = componentFor(stream.componentTag)?.channelConfiguration
        return stream.takeIf { sameConfiguration && decoder?.canKeepChannelConfiguration(configuration) != false }
    }

    fun setOnVideoFormatDiscoveredCallback(callback: (Long, VideoFormatInfo) -> Unit) {
        runOnPlaybackExecutorBlocking { onVideoFormatDiscovered = callback }
    }

    fun setOnSubtitlePesCallback(callback: (Long, String, CaptionInput, ByteArray, CaptionTimestamp) -> Unit) {
        runOnPlaybackExecutorBlocking { onSubtitlePes = callback }
    }

    fun setOnSubtitleContinuityLostCallback(callback: (Long, String, CaptionInput) -> Unit) {
        runOnPlaybackExecutorBlocking { onSubtitleContinuityLost = callback }
    }

    // PES解析と同じownerで再受信・入力断・期限到来を直列化する。
    internal fun scheduleCaptionManagementExpiry(
        input: CaptionInput,
        expiryAtMillis: Long,
        onExpired: (Long) -> Unit,
    ) {
        val alarms = sessionContext?.getSystemService(AlarmManager::class.java) ?: return
        cancelCaptionManagementExpiry(input)
        val task =
            object : AlarmManager.OnAlarmListener {
                override fun onAlarm() {
                    enqueuePlaybackControl {
                        // AV停止でも同じ字幕入力の管理は残る。停止時のdata破棄に期限通知を含めない。
                        if (captionManagementExpiryTasks.remove(input, this) && input.isCurrent) {
                            onExpired(playbackGeneration)
                        }
                    }
                }
            }
        captionManagementExpiryTasks[input] = task
        // 管理の時計はスリープを含む。期限のためだけに端末を起こさない。
        alarms.setExact(
            AlarmManager.ELAPSED_REALTIME,
            expiryAtMillis,
            "字幕管理",
            task,
            mainHandler,
        )
    }

    internal fun cancelCaptionManagementExpiry(input: CaptionInput) {
        val task = captionManagementExpiryTasks.remove(input) ?: return
        sessionContext?.getSystemService(AlarmManager::class.java)?.cancel(task)
    }

    fun setOnPlaybackGenerationRestartedCallback(callback: (PlaybackGenerationRestart) -> Unit) {
        runOnPlaybackExecutorBlocking { onPlaybackGenerationRestarted = callback }
    }

    fun setVolume(volume: Float) {
        enqueuePlaybackControl { setVolumeOnPlaybackExecutor(volume) }
    }

    // null: 対象の稼働音声経路なし。false: 経路は存在するがmode変更を拒否。
    fun setDualMonoPresentation(
        presentation: DualMonoPresentation,
        expectedAudioTrackId: String? = null,
    ): Boolean? =
        runOnPlaybackExecutorBlocking {
            if (audioFilter == null) return@runOnPlaybackExecutorBlocking null
            val decoder = audioDecoder ?: return@runOnPlaybackExecutorBlocking null
            if (expectedAudioTrackId != null &&
                activeSelection?.audio?.let(TunerSelectionPolicy::trackIdForAudio) != expectedAudioTrackId
            ) {
                return@runOnPlaybackExecutorBlocking null
            }
            val applied = decoder.selectPresentation(presentation)
            if (applied) activeSelection = activeSelection?.copy(dualMonoPresentation = presentation)
            applied
        }

    private fun setVolumeOnPlaybackExecutor(volume: Float) {
        streamVolume = volume.coerceIn(0.0f, 1.0f)
        audioDecoder?.setVolume(streamVolume)
    }

    fun setSurface(newSurface: Surface?) {
        enqueuePlaybackControl { setSurfaceOnPlaybackExecutor(newSurface) }
    }

    private fun setSurfaceOnPlaybackExecutor(newSurface: Surface?) {
        val videoActive = activeSelection?.video != null
        if (videoActive && surface !== newSurface && mediaSync != null) stopOnPlaybackExecutor()
        surface = newSurface
        if (videoActive && newSurface == null) emitUnavailable(PlaybackUnavailableReason.SURFACE_DETACHED)
    }

    fun start(
        tuner: Tuner,
        channel: TunerController.ResolvedChannel,
        selection: TunerController.AvStreamSelection,
    ): StartResult =
        runOnPlaybackExecutorBlocking {
            startRequestedPlayback(tuner, channel, selection)
        }

    // 境界呼出しの失敗を漏らさず扱い、既存の診断・解放・失敗伝播へ渡す。
    @Suppress("TooGenericExceptionCaught")
    private fun startRequestedPlayback(
        tuner: Tuner,
        channel: TunerController.ResolvedChannel,
        selection: TunerController.AvStreamSelection,
        restartAacConfiguration: AribAacConfiguration? = null,
    ): StartResult =
        try {
            startOnPlaybackExecutor(tuner, channel, selection, restartAacConfiguration)
        } catch (error: RuntimeException) {
            // 部分生成した資源も既存の停止処理で回収し、未完義務はResourceCleanupに残す。
            val cleanupFailure = runCatching { stopOnPlaybackExecutor() }.exceptionOrNull()
            if (cleanupFailure != null && cleanupFailure !== error) error.addSuppressed(cleanupFailure)
            // 同期要求では呼出元Sessionが失敗結果を確定して通知する。
            Log.w(LogTags.TIS, "playback start failed inputId=$inputId generation=$playbackGeneration", error)
            StartResult.failedAfterRestart(
                playbackGeneration,
                listOfNotNull(error.message.orEmpty(), cleanupFailure?.message),
            )
        }

    // 同一選局でPMT指定を外すときは、確認済みPCEを新Filterで再照合する候補にできる。
    @Suppress("ReturnCount")
    private fun aacConfigurationForPmtWithdrawal(selection: TunerController.AvStreamSelection): AribAacConfiguration? {
        val oldAudio = activeSelection?.audio ?: return null
        val nextAudio = selection.audio ?: return null
        val sameAudio = oldAudio.elementaryPid == nextAudio.elementaryPid && oldAudio.streamType == nextAudio.streamType
        val ascWithdrawn = oldAudio.codecFacts.audioConfigHex != null && nextAudio.codecFacts.audioConfigHex == null
        if (!sameAudio || !ascWithdrawn) return null
        return audioDecoder?.aacProgramConfigurationForRestart()
    }

    // 既存owner上の資源状態だけを読む。native問い合わせや別workerの完了待ちは行わない。
    private fun decoderFlowSummary(): String =
        "mediaSyncStarted=$mediaSyncStarted video={${videoDecoder?.flowSummary()}} " +
            "audio={${audioDecoder?.flowSummary()}} outstandingAudioOutputs=${outstandingAudioOutputs.size}"

    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("ReturnCount")
    private fun handleCodecError(
        error: MediaCodec.CodecException,
        generation: Long,
        isAudio: Boolean,
    ) {
        if (generation != playbackGeneration) return
        Log.w(
            LogTags.TIS,
            "PLAYBACK_CODEC_ERROR sessionId=$sessionId generation=$generation isAudio=$isAudio " +
                "code=${error.errorCode} diagnostic=${error.diagnosticInfo} recoverable=${error.isRecoverable} " +
                "transient=${error.isTransient} " +
                "progress=${dataPathProgress.summary()}",
        )
        val reason =
            when {
                error.errorCode == MediaCodec.CodecException.ERROR_RECLAIMED -> {
                    PlaybackUnavailableReason.CODEC_RESOURCES_RECLAIMED
                }

                error.isRecoverable || error.isTransient -> {
                    PlaybackUnavailableReason.RECOVERABLE_CODEC_ERROR
                }

                isAudio -> {
                    handleAudioFailure(
                        PlaybackUnavailableReason.AUDIO_UNAVAILABLE,
                        error.diagnosticInfo,
                        activeChannel?.serviceType == SERVICE_TYPE_DIGITAL_AUDIO,
                    )
                    return
                }

                else -> {
                    PlaybackUnavailableReason.VIDEO_CODEC_ERROR
                }
            }
        failPlayback(generation, reason, error.diagnosticInfo)
    }

    // 圧縮入力欠落後は旧Codecの参照pictureやMediaSyncの時刻状態を継続しない。
    // 停止完了だけを元世代へ通知し、再開判断と予約はSessionに委ねる。
    private fun stopAfterCompressedInputLoss(
        generation: Long,
        detail: String,
    ) {
        if (generation != playbackGeneration || released.get()) return
        Log.w(
            LogTags.TIS,
            "PLAYBACK_INPUT_LOSS inputId=$inputId sessionId=$sessionId generation=$generation " +
                "detail=$detail progress=${dataPathProgress.summary()} ${decoderFlowSummary()}",
        )
        failPlayback(generation, PlaybackUnavailableReason.COMPRESSED_INPUT_LOSS, detail)
    }

    // 解放が完了しない限り再開可能な通知を出さない。通知には停止前の世代を保持する。
    private fun failPlayback(
        generation: Long,
        reason: PlaybackUnavailableReason,
        detail: String,
    ) {
        if (generation != playbackGeneration) return
        // 資源解放前の累計と所有状態を残す。採取完了を待たず既存の停止へ進む。
        Log.w(
            LogTags.TIS,
            "PLAYBACK_PRE_STOP sessionId=$sessionId generation=$generation reason=$reason " +
                "detail=$detail progress=${dataPathProgress.summary()} ${decoderFlowSummary()}",
        )
        completePlaybackFailureAction(generation, onVideoUnavailable) {
            val video = videoDecoder
            val audio = audioDecoder
            stopOnPlaybackExecutor()
            // Workerの完了や停止中に判明した回収を、元の再生世代へ通知する。
            val reclaimed = video?.reclaimedCodecError(generation) ?: audio?.reclaimedCodecError(generation)
            val failure =
                if (reclaimed != null) {
                    PlaybackUnavailable(
                        PlaybackUnavailableReason.CODEC_RESOURCES_RECLAIMED,
                        reclaimed.diagnosticInfo,
                        generation,
                    )
                } else {
                    PlaybackUnavailable(reason, detail, generation)
                }
            onVideoUnavailable(failure)
        }
    }

    // 同じ入力に対する分岐・項目写像を保持し、処理分割による状態の受け渡しを増やさない。
    // 同じ入力と資源寿命を扱う手順を一続きに確認できる形に保つ。
    // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("CyclomaticComplexMethod", "LongMethod", "MagicNumber", "MaxLineLength", "ReturnCount")
    private fun startOnPlaybackExecutor(
        tuner: Tuner,
        channel: TunerController.ResolvedChannel,
        selection: TunerController.AvStreamSelection,
        restartAacConfiguration: AribAacConfiguration?,
        submittedAacAsc: ByteArray? = null,
    ): StartResult {
        val restartingSameTune =
            activeTuner === tuner && activeChannel == channel && activeSelection?.serviceKey == selection.serviceKey
        val restartingAudioPath = restartingSameTune && audioFilter != null
        val startupAac = restartAacConfiguration ?: if (restartingSameTune) aacConfigurationForPmtWithdrawal(selection) else null
        // 障害後の停止完了通知から来た通常startでは、旧世代を二重に停止しない。
        if (hasActivePlaybackResources()) stopOnPlaybackExecutor()
        val startGeneration = nextPlaybackGenerationOrFence()
        playbackGeneration = startGeneration
        dataPathProgress.reset()
        audioFilterCallbackSequence.set(0L)
        lastAudioFilterCallbackNs.set(0L)
        val currentSurface = surface
        val audioOnly = channel.serviceType == SERVICE_TYPE_DIGITAL_AUDIO
        activeChannel = channel
        activeTuner = tuner
        activeSelection = selection
        val video = selection.video
        val videoKind = video?.let { VideoCodecKind.fromStreamType(it.streamType) }
        val audio = selection.audio
        val audioKind =
            audio
                ?.takeIf(TunerSelectionPolicy::isSupportedAudioStream)
                ?.let { stream -> AudioCodecKind.fromStreamType(stream.streamType) }
        if (!audioOnly && (video == null || videoKind == null)) {
            emitUnavailable(
                PlaybackUnavailableReason.UNSUPPORTED_VIDEO_STREAM,
                "audio-video service の対応video PIDがありません service=${selection.serviceKey}",
            )
            return StartResult.failedAfterRestart(startGeneration, listOf("SERVICE_TYPE_PMT_MISMATCH"))
        }
        if (audioOnly && (audio == null || audioKind == null)) {
            emitUnavailable(
                PlaybackUnavailableReason.UNSUPPORTED_AUDIO_STREAM,
                "audio-only service の対応audio PIDがありません service=${selection.serviceKey}",
            )
            return StartResult.failedAfterRestart(startGeneration, listOf("SERVICE_TYPE_PMT_MISMATCH"))
        }
        if (video != null && (currentSurface == null || !currentSurface.isValid)) {
            emitUnavailable(PlaybackUnavailableReason.SURFACE_NOT_SET, "有効な Surface がありません")
            return StartResult.failedAfterRestart(startGeneration, listOf("surface未設定"))
        }
        if (audio != null && audioKind == null) {
            Log.w(LogTags.TIS, "未対応 audio stream_type=0x${audio.streamType.toString(16)} のため video-only として開始します")
        }

        val diagnostics = mutableListOf<String>()
        val audioExpected = audio != null && audioKind != null
        videoPathExpected = video != null && videoKind != null
        audioPathExpected = audioExpected
        ptsEpochCoordinator.reset()
        if (!resourceActivityReported) {
            ChannelScanManager.registerPlaybackPipeline()
            resourceActivityReported = true
        }
        val sync =
            createMediaSync(currentSurface?.takeIf { videoPathExpected }, startGeneration)
                ?: return StartResult.failedAfterRestart(startGeneration, listOf("MediaSync初期化失敗"))
        val videoDecoderLocal =
            if (video != null && videoKind != null) {
                VideoDecoderPipeline(
                    videoKind,
                    video.codecFacts,
                    requireNotNull(mediaSyncInputSurface),
                    startGeneration,
                ) { reason, detail ->
                    failPlayback(startGeneration, reason, detail)
                }.also { videoDecoder = it }
            } else {
                null
            }
        if (audioExpected) {
            audioDecoder =
                AudioDecoderPipeline(
                    audioKind!!,
                    audio,
                    selection.audioChannelConfiguration,
                    selection.audioDualMono,
                    selection.dualMonoPresentation,
                    streamVolume,
                    startGeneration,
                ) { reason, detail ->
                    if (startGeneration == playbackGeneration) handleAudioFailure(reason, detail, audioOnly)
                }.apply {
                    retainUndeterminedStartupAac = restartingAudioPath
                    setStartupAac(startupAac, submittedAacAsc)
                }
        }

        if (video != null && videoDecoderLocal != null) {
            val openedVideo =
                createAndStartAvFilter(tuner, video, isAudio = false).getOrElse { error ->
                    emitUnavailable(PlaybackUnavailableReason.VIDEO_FILTER_NOT_STARTED, error.message.orEmpty())
                    diagnostics += "映像filterの開始に失敗しました: ${error.message}"
                    stopOnPlaybackExecutor()
                    return StartResult.failedAfterRestart(startGeneration, diagnostics)
                }
            videoFilter = openedVideo
            videoDecoderLocal.armStartupDeadline()
            diagnostics += "videoPid=${video.elementaryPid}"
            diagnostics += "videoCodec=$videoKind"
        }

        var audioStarted = false
        if (audio != null && audioKind != null) {
            val openedAudio =
                createAndStartAvFilter(tuner, audio, isAudio = true)
                    .onFailure { error ->
                        logAudioUnavailable(PlaybackUnavailableReason.AUDIO_FILTER_NOT_STARTED, error.message.orEmpty())
                        diagnostics += "音声filterの開始に失敗したため映像のみで継続します: ${error.message}"
                    }.getOrNull()
            if (openedAudio != null) {
                audioFilter = openedAudio
                audioDecoder?.armStartupDeadline()
                audioStarted = true
                diagnostics += "audioPid=${audio.elementaryPid}"
                diagnostics += "audioCodec=$audioKind"
            } else {
                audioDecoder?.close()
                audioDecoder = null
                audioPathExpected = false
                audioInputQueued = false
                if (audioOnly) {
                    emitUnavailable(PlaybackUnavailableReason.AUDIO_FILTER_NOT_STARTED, "audio-only serviceのaudio filterを開始できません")
                    stopOnPlaybackExecutor()
                    return StartResult.failedAfterRestart(startGeneration, diagnostics)
                }
            }
        } else {
            diagnostics += "audio=absent-or-unsupported-video-only"
        }
        val subtitle = selection.subtitle
        if (subtitle != null) {
            val openedSubtitle =
                createAndStartCaptionPesFilter(tuner, subtitle, superimpose = false)
                    .onFailure { error -> diagnostics += "字幕PES filterの開始に失敗しました: ${error.message}" }
                    .getOrNull()
            if (openedSubtitle != null) {
                diagnostics += "subtitlePid=${subtitle.elementaryPid}"
            }
        }
        selection.superimpose?.let { superimpose ->
            val openedSuperimpose =
                createAndStartCaptionPesFilter(tuner, superimpose, superimpose = true)
                    .onFailure { error -> diagnostics += "文字スーパーPES filterの開始に失敗しました: ${error.message}" }
                    .getOrNull()
            if (openedSuperimpose != null) {
                diagnostics += "superimposePid=${superimpose.elementaryPid}"
            }
        }
        diagnostics += "service=${selection.serviceKey}"
        diagnostics += "channel=${channel.displayNumber}"
        diagnostics += "volume=$streamVolume"
        diagnostics += "surfaceAttached=${currentSurface?.isValid == true}"
        if (videoPathExpected) scheduleFirstFrameTimeout(startGeneration)
        Log.i(
            LogTags.TIS,
            "AV filter とblock model decoderを開始しました inputId=$inputId sessionId=$sessionId " +
                "mediaSync=${sync.hashCode()} ${diagnostics.joinToString(
                    " ",
                )}",
        )
        return StartResult(
            startedVideo = false,
            startedAudio = audioStarted,
            diagnostics = diagnostics,
            firstFramePending = videoPathExpected,
            generation = startGeneration,
        )
    }

    fun switchAudio(
        tuner: Tuner,
        selection: TunerController.AvStreamSelection,
        requirePresentation: Boolean = false,
    ): AudioSwitchResult =
        runOnPlaybackExecutorBlocking {
            switchAudioOnPlaybackExecutor(tuner, selection, requirePresentation)
        }

    // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("MagicNumber", "MaxLineLength", "ReturnCount", "CyclomaticComplexMethod", "LongMethod")
    private fun switchAudioOnPlaybackExecutor(
        tuner: Tuner,
        selection: TunerController.AvStreamSelection,
        requirePresentation: Boolean,
    ): AudioSwitchResult {
        val channel = activeChannel ?: return AudioSwitchResult(false, listOf("current channel 未確定"))
        val audio = selection.audio ?: return AudioSwitchResult(false, listOf("audio PID 未検出"))
        AudioCodecKind.fromStreamType(audio.streamType) ?: run {
            emitUnavailable(PlaybackUnavailableReason.UNSUPPORTED_AUDIO_STREAM, "未対応 audio stream_type=0x${audio.streamType.toString(16)}")
            return AudioSwitchResult(false, listOf("audio stream_type 未対応"))
        }
        val previous = activeSelection
        val previousAudio = previous?.audio
        val sameVideoClock =
            previous != null && previous.serviceKey == selection.serviceKey &&
                previous.pcrPid == selection.pcrPid && CodecFormatPolicy.sameVideoConfiguration(previous.video, selection.video)
        val samePid = previousAudio?.elementaryPid == audio.elementaryPid
        var withdrawalPending = false
        val sameAudioFormat =
            previous != null &&
                CodecFormatPolicy.sameAudioConfiguration(previous, selection) { asc ->
                    sameVideoClock && audioDecoder?.let { decoder ->
                        val matches = decoder.matchesConfiguredAac(asc, sameInput = samePid)
                        withdrawalPending = matches == null
                        matches != false
                    } == true
                }
        val sameAudioGraph =
            sameVideoClock && sameAudioFormat &&
                audioDecoder?.canKeepChannelConfiguration(selection.audioChannelConfiguration) == true &&
                (samePid || audioDecoder?.canReuseAacOnNewInput() == true)
        if (sameAudioGraph && samePid && audioFilter != null) {
            val switchGeneration = playbackGeneration
            val applied =
                audioDecoder?.changePresentationInput(
                    selection.audioDualMono,
                    selection.dualMonoPresentation,
                    requirePresentation,
                )
            if (applied != true || switchGeneration != playbackGeneration) {
                return AudioSwitchResult(false, listOf("AUDIO_PID_MODE_FAILED"))
            }
            audioDecoder?.updateAacSignaling(audio, sameInput = true, withdrawalPending = withdrawalPending)
            audioDecoder?.channelConfiguration = selection.audioChannelConfiguration
            activeSelection = selection.copy(subtitle = previous?.subtitle, superimpose = previous?.superimpose)
            onAudioPresentationChanged(playbackGeneration)
            return AudioSwitchResult(true, listOf("AUDIO_PID_UNCHANGED"))
        }
        // Codec、MediaSync、AudioTrackに残り得る旧音声へ新PIDのモードを適用しない。
        val oldAudioMayRemain = audioInputQueued || outstandingAudioOutputs.isNotEmpty()
        val isolateOldAudio =
            sameAudioGraph && !samePid && oldAudioMayRemain &&
                audioDecoder?.mayChangePresentationOnPidSwitch() == true
        if (sameAudioGraph && !isolateOldAudio) {
            val oldFilter = audioFilter
            val switchGeneration = playbackGeneration
            audioFilter = null
            return runCatching {
                audioDecoder?.discardPendingInput()
                resourceCleanup.retry()
                closeFilter(oldFilter)
                resourceCleanup.requireComplete()
                createAndStartAvFilter(tuner, audio, isAudio = true).getOrThrow()
                audioDecoder?.invalidateAudioInput()
                // 開始成功した実入力と同時に選択を確定する。失敗時は同じ選択から再取得できる。
                val applied =
                    audioDecoder?.changePresentationInput(
                        selection.audioDualMono,
                        selection.dualMonoPresentation,
                        requirePresentation,
                    )
                if (applied != true) {
                    if (switchGeneration == playbackGeneration) {
                        handleAudioFailure(PlaybackUnavailableReason.AUDIO_UNAVAILABLE, "切替先の主副モードを適用できません", selection.video == null)
                    }
                    return AudioSwitchResult(false, listOf("AUDIO_PID_MODE_FAILED"), previousInputClosed = true)
                }
                audioDecoder?.updateAacSignaling(audio, sameInput = false)
                audioDecoder?.channelConfiguration = selection.audioChannelConfiguration
                activeSelection = selection.copy(subtitle = previous?.subtitle, superimpose = previous?.superimpose)
                onAudioPresentationChanged(playbackGeneration)
                AudioSwitchResult(true, listOf("AUDIO_PID_SWITCHED_VIDEO_PRESERVED"))
            }.getOrElse { error ->
                val detail = "音声PID切替失敗: ${error.message}"
                if (oldAudioMayRemain && audioDecoder?.hasAppliedPresentation() == true) {
                    handleAudioFailure(PlaybackUnavailableReason.AUDIO_UNAVAILABLE, detail, selection.video == null)
                } else {
                    audioDecoder?.clearAppliedPresentation()
                }
                logAudioUnavailable(PlaybackUnavailableReason.AUDIO_UNAVAILABLE, detail)
                AudioSwitchResult(
                    false,
                    listOf("AUDIO_PID_SWITCH_FAILED: ${error.message}"),
                    previousInputClosed = true,
                )
            }
        }
        // 全再生成の経路だけSurfaceを要求する。
        if (selection.video != null && surface?.isValid != true) {
            return AudioSwitchResult(false, listOf("有効な映像Surfaceを待機しています"))
        }
        val restartAacConfiguration = if (isolateOldAudio) audioDecoder?.aacConfigurationForRestart(sameInput = false) else null
        val restarted = startRequestedPlayback(tuner, channel, selection, restartAacConfiguration)
        return AudioSwitchResult(
            switchedAudio = restarted.startedAudio,
            diagnostics = restarted.diagnostics + "MEDIASYNC_GENERATION_RECREATED_FOR_AUDIO_SWITCH",
            firstFramePending = restarted.firstFramePending,
            generation = restarted.generation,
            previousInputClosed = true,
        )
    }

    // Filter固有のcallback・世代・decoder・解放寿命を同じ生成境界に保ち、別owner/状態保持型を作らない。
    @Suppress("CyclomaticComplexMethod")
    private fun createAndStartAvFilter(
        tuner: Tuner,
        stream: AribElementaryStream,
        isAudio: Boolean,
    ): Result<Filter> =
        runCatching {
            val pid = stream.elementaryPid
            val pidValue = pid.value
            val subtype = if (isAudio) Filter.SUBTYPE_AUDIO else Filter.SUBTYPE_VIDEO
            val filterGeneration = playbackGeneration
            val targetAudioDecoder = audioDecoder
            val targetVideoDecoder = videoDecoder
            val pendingCapacityLoss = AtomicLong(-1L)
            val isHevcVideo = !isAudio && stream.streamType == VideoCodecKind.HEVC.streamType
            // MediaEventは個別に解放できる。flush実行中は閉じ、成功後だけ次の受付へ進む。
            val inputIdentity = AtomicReference(Any())
            // 同じ入力世代で重複するOVERFLOW通知は、次の有効sampleまで一度のflushへ集約する。
            val overflowRecoveryActive = AtomicBoolean(false)
            (if (isAudio) targetAudioDecoder else targetVideoDecoder)?.onInputAccepted = {
                overflowRecoveryActive.set(false)
            }

            fun reportCapacityLoss(source: Filter) {
                val rejectedAt = SystemClock.elapsedRealtime()
                // HEVCの構成収集は連続した入力を前提とする。欠落後のcallbackを旧受付へ入れない。
                if (isHevcVideo) inputIdentity.set(null)
                if (!pendingCapacityLoss.compareAndSet(-1L, rejectedAt)) return
                enqueuePlaybackControl {
                    if (isHevcVideo) inputIdentity.set(null)
                    val firstRejectedAt = pendingCapacityLoss.getAndSet(-1L)
                    val current =
                        filterGeneration == playbackGeneration && !released.get() &&
                            (if (isAudio) audioFilter else videoFilter) === source
                    if (current) {
                        (if (isAudio) targetAudioDecoder else targetVideoDecoder)
                            ?.inputAdmissionRejected(firstRejectedAt)
                    }
                }
            }

            fun sourceIsCurrent(filter: Filter): Boolean =
                !released.get() && filterGeneration == playbackGeneration &&
                    (if (isAudio) audioFilter else videoFilter) === filter
            val filter =
                tuner.openFilter(
                    Filter.TYPE_TS,
                    subtype,
                    AV_FILTER_BUFFER_BYTES,
                    filterCallbackExecutor,
                    object : FilterCallback {
                        // 対象外入力の継続と処理終了を各発生点で明示し、追加の終了状態を持たない。
                        // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
                        @Suppress("LoopWithTooManyJumpStatements", "MaxLineLength", "LongMethod")
                        override fun onFilterEvent(
                            filter: Filter,
                            events: Array<FilterEvent>,
                        ) {
                            val acceptedIdentity = inputIdentity.get()

                            fun inputIsCurrent(): Boolean =
                                acceptedIdentity != null && inputIdentity.get() === acceptedIdentity && sourceIsCurrent(filter) &&
                                    (!isHevcVideo || pendingCapacityLoss.get() < 0L)
                            if (!inputIsCurrent()) {
                                events.filterIsInstance<MediaEvent>().forEach(::releaseMediaEvent)
                                return
                            }
                            enqueuePlaybackFilterEvents(events, { reportCapacityLoss(filter) }, isAudio = isAudio) {
                                var nextEvent = 0
                                runCatching {
                                    try {
                                        while (nextEvent < events.size) {
                                            val event = events[nextEvent++]
                                            if (event is RestartEvent) {
                                                if (inputIsCurrent()) {
                                                    if (isAudio) targetAudioDecoder?.invalidateAudioInput()
                                                    val target = if (isAudio) targetAudioDecoder else targetVideoDecoder
                                                    if (target?.hasConfiguredCodec() == true) {
                                                        stopAfterCompressedInputLoss(
                                                            filterGeneration,
                                                            "RESTART_EVENT isAudio=$isAudio pid=$pidValue",
                                                        )
                                                    } else {
                                                        target?.discardPendingInput()
                                                    }
                                                }
                                                continue
                                            }
                                            if (event !is MediaEvent) continue
                                            var decoderOwnsEvent = false
                                            var materializedSample: MediaSample? = null
                                            try {
                                                if (!inputIsCurrent()) continue
                                                dataPathProgress.record(PlaybackDataPathProgress.Stage.MEDIA_EVENT, isAudio)
                                                val sample =
                                                    runCatching { sampleFromEvent(event, isAudio) }
                                                        .getOrElse { error ->
                                                            if (error !is RuntimeException ||
                                                                !isHevcVideo ||
                                                                event.dataLength <= 0L
                                                            ) {
                                                                throw error
                                                            }
                                                            Log.w(LogTags.TIS, "HEVC MediaEvent materialize に失敗しました", error)
                                                            null
                                                        }
                                                if (sample == null) {
                                                    if (isHevcVideo && event.dataLength > 0L && inputIsCurrent()) {
                                                        inputIdentity.set(null)
                                                        targetVideoDecoder?.failHevcInputLoss("MEDIA_EVENT_MATERIALIZATION_FAILED")
                                                    }
                                                    continue
                                                }
                                                materializedSample = sample
                                                if (!inputIsCurrent()) continue
                                                dataPathProgress.record(PlaybackDataPathProgress.Stage.VALID_SAMPLE, isAudio)
                                                val target = (if (isAudio) targetAudioDecoder else targetVideoDecoder) ?: continue
                                                // queueは受理・拒否とも入力を所有し、自身の失敗時にも解放を保持する。
                                                var startupAacBytes: ByteArray? = null
                                                val audio = target as? AudioDecoderPipeline
                                                val accepted =
                                                    audio?.allowsInput(sample, ::inputIsCurrent) {
                                                        startupAacBytes = it
                                                    } ?: true
                                                if (!accepted || !inputIsCurrent()) continue
                                                decoderOwnsEvent = true
                                                target.queue(sample, startupAacBytes)
                                            } finally {
                                                if (!decoderOwnsEvent) {
                                                    val pending = materializedSample
                                                    if (pending != null) releaseMediaSample(pending) else releaseMediaEvent(event)
                                                }
                                            }
                                        }
                                    } finally {
                                        // 途中失敗でも未処理分を回収する。処理済み・decoder所有分には触れない。
                                        while (nextEvent < events.size) {
                                            val event = events[nextEvent++]
                                            if (event is MediaEvent) releaseMediaEvent(event)
                                        }
                                    }
                                }.onFailure { error ->
                                    if (isAudio) {
                                        logAudioUnavailable(PlaybackUnavailableReason.AUDIO_UNAVAILABLE, error.message.orEmpty())
                                    } else {
                                        emitUnavailableForGeneration(
                                            filterGeneration,
                                            PlaybackUnavailableReason.VIDEO_CODEC_ERROR,
                                            error.message.orEmpty(),
                                        )
                                    }
                                }
                            }
                        }

                        override fun onFilterStatusChanged(
                            filter: Filter,
                            status: Int,
                        ) {
                            if (!sourceIsCurrent(filter) || status and Filter.STATUS_OVERFLOW == 0) return
                            if (!overflowRecoveryActive.compareAndSet(false, true)) return
                            enqueuePlaybackControl {
                                if (!sourceIsCurrent(filter)) {
                                    overflowRecoveryActive.set(false)
                                    return@enqueuePlaybackControl
                                }
                                Log.d(
                                    LogTags.TIS,
                                    "AV filter 状態 inputId=$inputId pid=$pid isAudio=$isAudio status=$status",
                                )
                                dataPathProgress.record(PlaybackDataPathProgress.Stage.OVERFLOW, isAudio)
                                inputIdentity.set(null)
                                if (isAudio) targetAudioDecoder?.invalidateAudioInput()
                                if (!sourceIsCurrent(filter)) return@enqueuePlaybackControl
                                val target = if (isAudio) targetAudioDecoder else targetVideoDecoder
                                if (target?.hasConfiguredCodec() == true) {
                                    stopAfterCompressedInputLoss(
                                        filterGeneration,
                                        "FILTER_OVERFLOW isAudio=$isAudio pid=$pidValue status=$status",
                                    )
                                    return@enqueuePlaybackControl
                                }
                                target?.discardPendingInput()
                                val result = filter.flush()
                                if (result == Tuner.RESULT_SUCCESS) {
                                    dataPathProgress.record(PlaybackDataPathProgress.Stage.FLUSH_SUCCEEDED, isAudio)
                                    inputIdentity.set(Any())
                                } else {
                                    // 失敗後は受付を閉じたままにする。次のOVERFLOWでだけ再試行可能にする。
                                    overflowRecoveryActive.set(false)
                                    dataPathProgress.record(PlaybackDataPathProgress.Stage.FLUSH_FAILED, isAudio)
                                    emitUnavailableForGeneration(
                                        filterGeneration,
                                        PlaybackUnavailableReason.UNKNOWN,
                                        "AV filterのflushに失敗しました result=$result " +
                                            "progress=${dataPathProgress.summary()}",
                                    )
                                }
                            }
                        }
                    },
                ) ?: error("openFilter が null を返しました pid=$pid isAudio=$isAudio")
            preparePlaybackResource(
                prepare = {
                    val settingsBuilder = AvSettings.builder(Filter.TYPE_TS, isAudio).setPassthrough(false)
                    if (isAudio) {
                        settingsBuilder.setAudioStreamType(audioFilterStreamType(stream.streamType))
                    } else {
                        settingsBuilder.setVideoStreamType(mapVideoStreamType(stream.streamType))
                    }
                    val config =
                        TsFilterConfiguration
                            .builder()
                            .setTpid(pidValue)
                            .setSettings(settingsBuilder.build())
                            .build()
                    val configureResult = filter.configure(config)
                    check(configureResult == Tuner.RESULT_SUCCESS) {
                        "AV filterの設定に失敗しました result=$configureResult pid=$pid isAudio=$isAudio"
                    }
                },
                commit = {
                    if (isAudio) audioFilter = filter else videoFilter = filter
                    val startResult = filter.start()
                    check(startResult == Tuner.RESULT_SUCCESS) {
                        "AV filterの開始に失敗しました result=$startResult pid=$pid isAudio=$isAudio"
                    }
                },
                rollback = {
                    if (isAudio && audioFilter === filter) audioFilter = null
                    if (!isAudio && videoFilter === filter) videoFilter = null
                    closeFilter(filter)
                },
            )
            filter
        }

    fun retireCaptionInputs(removed: List<CaptionInput>) {
        retryPendingCaptionClose()
        if (removed.isEmpty()) return
        executor.executeCallback(
            control = true,
            isReleased = released::get,
            onFailure = ::handleSubmissionFailure,
            onDiscard = { removed.forEach(CaptionInput::closeParser) },
        ) {
            for (input in removed) {
                cancelCaptionManagementExpiry(input)
                input.closeParser()
                if (subtitleFilter?.input === input) {
                    val filter = subtitleFilter?.filter
                    subtitleFilter = null
                    activeSelection = activeSelection?.copy(subtitle = null)
                    closeFilter(filter, input)
                }
                if (superimposeFilter?.input === input) {
                    val filter = superimposeFilter?.filter
                    superimposeFilter = null
                    activeSelection = activeSelection?.copy(superimpose = null)
                    closeFilter(filter, input)
                }
            }
        }
    }

    fun hasPendingCaptionClose(): Boolean = resourceCleanup.hasPendingOwnedBy { it is CaptionInput }

    fun retryPendingCaptionClose() {
        if (!hasPendingCaptionClose() || !captionCloseRetryQueued.compareAndSet(false, true)) return
        executor.executeCallback(
            control = true,
            isReleased = released::get,
            onFailure = { Log.w(LogTags.TIS, "字幕Filterの解放再試行を投入できません", it) },
            onDiscard = { captionCloseRetryQueued.set(false) },
        ) {
            try {
                resourceCleanup.retryOwnedBy { it is CaptionInput }
            } finally {
                captionCloseRetryQueued.set(false)
            }
        }
    }

    fun refreshCaptionInputs(
        generation: Long,
        subtitle: AribElementaryStream?,
        superimpose: AribElementaryStream?,
    ) {
        fun needsReplacement(
            stream: AribElementaryStream?,
            filter: CaptionFilter?,
        ): Boolean = stream != null && captionInputAllowed(stream) && !filter?.input.isCurrentSource(stream)
        val reservation =
            synchronized(captionRefreshLock) {
                if (generation != playbackGeneration || released.get()) return
                val needed =
                    applyingCaptionRefresh ||
                        needsReplacement(subtitle, subtitleFilter) || needsReplacement(superimpose, superimposeFilter)
                pendingCaptionRefresh = if (needed) CaptionRefresh(generation, subtitle, superimpose) else null
                if (!needed || captionRefreshReservation != null) return
                Any().also { captionRefreshReservation = it }
            }
        executor.executeCallback(
            control = true,
            isReleased = released::get,
            onFailure = { Log.w(LogTags.TIS, "字幕Filterの更新に失敗しました", it) },
            onDiscard = { takeCaptionRefresh(reservation, applying = false) },
        ) {
            val request = takeCaptionRefresh(reservation, applying = true)
            if (request != null) {
                try {
                    applyCaptionRefresh(request)
                } finally {
                    synchronized(captionRefreshLock) { applyingCaptionRefresh = false }
                }
            }
        }
    }

    private fun takeCaptionRefresh(
        reservation: Any,
        applying: Boolean,
    ): CaptionRefresh? =
        synchronized(captionRefreshLock) {
            if (reservation !== captionRefreshReservation) return null
            captionRefreshReservation = null
            val request = pendingCaptionRefresh
            pendingCaptionRefresh = null
            if (applying && request != null) applyingCaptionRefresh = true
            request
        }

    private fun applyCaptionRefresh(request: CaptionRefresh) {
        if (request.generation != playbackGeneration || released.get()) return
        val tuner = activeTuner ?: return
        request.subtitle
            ?.takeIf(captionInputAllowed)
            ?.takeUnless { subtitleFilter?.input.isCurrentSource(it) }
            ?.let { replaceCaptionInput(tuner, it, superimpose = false) }
        request.superimpose
            ?.takeIf(captionInputAllowed)
            ?.takeUnless { superimposeFilter?.input.isCurrentSource(it) }
            ?.let { replaceCaptionInput(tuner, it, superimpose = true) }
    }

    private fun CaptionInput?.isCurrentSource(stream: AribElementaryStream): Boolean =
        this != null && isCurrent && stream.sameCaptionSource(this.stream)

    internal fun refreshAudioConfig(selection: TunerController.AvStreamSelection): Boolean =
        runOnPlaybackExecutorBlocking {
            if (released.get()) return@runOnPlaybackExecutorBlocking false
            val current = activeSelection ?: return@runOnPlaybackExecutorBlocking false
            // PMT/EITは出力世代ではなくサービスとESに属する。経路再生成後も同じ選択の現ownerと照合する。
            if (current.serviceKey != selection.serviceKey ||
                current.audio?.elementaryPid != selection.audio?.elementaryPid
            ) {
                return@runOnPlaybackExecutorBlocking false
            }
            val configuration = selection.audioChannelConfiguration
            val decoder = audioDecoder
            var withdrawalPending = false
            val sameConfiguration =
                CodecFormatPolicy.sameAudioConfiguration(current, selection) { asc ->
                    decoder?.let {
                        val matches = it.matchesConfiguredAac(asc)
                        withdrawalPending = matches == null
                        matches != false
                    } == true
                }
            if (!sameConfiguration || decoder?.canKeepChannelConfiguration(configuration) == false) {
                return@runOnPlaybackExecutorBlocking false
            }
            val updatedAudio =
                selection.audio?.takeIf {
                    current.audio?.codecFacts?.audioConfigHex != it.codecFacts.audioConfigHex
                }
            if (updatedAudio != null) {
                decoder?.updateAacSignaling(updatedAudio, sameInput = true, withdrawalPending = withdrawalPending)
            }
            decoder?.channelConfiguration = configuration
            activeSelection =
                current.copy(
                    audio = updatedAudio ?: current.audio,
                    audioDualMono = selection.audioDualMono,
                    audioChannelConfiguration = configuration,
                )
            decoder?.publishRefreshedAudioPresentation(selection.audioDualMono, updatedAudio != null)
            true
        }

    private fun replaceCaptionInput(
        tuner: Tuner,
        stream: AribElementaryStream,
        superimpose: Boolean,
    ) {
        // bytesと通知を同じFilter寿命で退役させ、旧FMQを新通知で読まない。
        val source = if (superimpose) superimposeFilter else subtitleFilter
        if (superimpose) superimposeFilter = null else subtitleFilter = null
        runCatching {
            resourceCleanup.retry()
            closeFilter(source?.filter, source?.input)
            val input = openCaptionInput(stream)
            cancelCaptionManagementExpiry(input)
            onSubtitleContinuityLost(playbackGeneration, input.sourceId, input)
            resourceCleanup.requireComplete()
            openCaptionPesFilter(tuner, input, superimpose)
            // 後続の再生世代も、開始に成功した字幕入力から再開する。
            activeSelection =
                activeSelection?.let {
                    if (superimpose) it.copy(superimpose = stream) else it.copy(subtitle = stream)
                }
        }.onFailure { Log.w(LogTags.TIS, "字幕Filterの入力再開に失敗しました", it) }
    }

    private fun createAndStartCaptionPesFilter(
        tuner: Tuner,
        stream: AribElementaryStream,
        superimpose: Boolean,
    ): Result<Filter> = runCatching { openCaptionPesFilter(tuner, openCaptionInput(stream), superimpose) }

    // Filter固有のcallback・世代・字幕回収・解放寿命を同じ生成境界で確定する。
    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("CyclomaticComplexMethod", "MaxLineLength")
    private fun openCaptionPesFilter(
        tuner: Tuner,
        input: CaptionInput,
        superimpose: Boolean,
    ): Filter =
        run {
            val trackId = input.sourceId
            val stream = input.stream
            val pid = stream.elementaryPid
            val pidValue = pid.value
            check(input.isCurrent) { "確定PMTにない字幕入力です pid=$pid" }
            require(if (superimpose) TunerSelectionPolicy.isSuperimposeStream(stream) else TunerSelectionPolicy.isCaptionStream(stream)) {
                "caption kindとstreamが一致しません pid=$pid superimpose=$superimpose"
            }
            val filterGeneration = playbackGeneration
            val pendingCapacityLoss = AtomicBoolean(false)

            fun sourceIsCurrent(filter: Filter): Boolean =
                filterGeneration == playbackGeneration &&
                    input.isCurrent &&
                    (if (superimpose) superimposeFilter else subtitleFilter)?.filter === filter

            fun reportCapacityLoss(source: Filter) {
                if (!pendingCapacityLoss.compareAndSet(false, true)) return
                enqueuePlaybackControl {
                    pendingCapacityLoss.set(false)
                    if (sourceIsCurrent(source) && !released.get()) {
                        replaceCaptionInput(tuner, stream, superimpose)
                    }
                }
            }

            val filter =
                tuner.openFilter(
                    Filter.TYPE_TS,
                    Filter.SUBTYPE_PES,
                    SUBTITLE_FILTER_BUFFER_BYTES,
                    filterCallbackExecutor,
                    object : FilterCallback {
                        // 対象外入力の継続と処理終了を各発生点で明示し、追加の終了状態を持たない。
                        // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
                        @Suppress("LoopWithTooManyJumpStatements", "MaxLineLength", "LongMethod")
                        override fun onFilterEvent(
                            filter: Filter,
                            events: Array<FilterEvent>,
                        ) {
                            if (!sourceIsCurrent(filter)) return
                            enqueuePlaybackFilterEvents(events, { reportCapacityLoss(filter) }) {
                                runCatching {
                                    if (!sourceIsCurrent(filter)) return@enqueuePlaybackFilterEvents
                                    for (event in events) {
                                        if (!sourceIsCurrent(filter)) continue
                                        if (event is RestartEvent) {
                                            cancelCaptionManagementExpiry(input)
                                            onSubtitleContinuityLost(filterGeneration, trackId, input)
                                            continue
                                        }
                                        if (event !is PesEvent) continue
                                        val dataLength = event.dataLength
                                        require(dataLength in 1..MAX_SUBTITLE_PES_BYTES) { "字幕PES長が不正です length=$dataLength" }
                                        val buffer = ByteArray(dataLength)
                                        val read = filter.read(buffer, 0, dataLength.toLong())
                                        check(read == buffer.size) { "字幕PESの読取りが不足しています expected=${buffer.size} actual=$read" }
                                        val captionSample = captionSampleFromPes(buffer, superimpose) ?: continue
                                        if (!sourceIsCurrent(filter)) continue
                                        onSubtitlePes(
                                            filterGeneration,
                                            trackId,
                                            input,
                                            captionSample.payload,
                                            captionTimestampFrom(captionSample.pts90k, superimpose),
                                        )
                                    }
                                }.onFailure { error ->
                                    Log.w(
                                        LogTags.TIS,
                                        "caption PES filter callback に失敗しました inputId=$inputId pid=$pid superimpose=$superimpose",
                                        error,
                                    )
                                    if (sourceIsCurrent(filter)) {
                                        replaceCaptionInput(tuner, stream, superimpose)
                                    }
                                }
                            }
                        }

                        // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
                        @Suppress("MaxLineLength")
                        override fun onFilterStatusChanged(
                            filter: Filter,
                            status: Int,
                        ) {
                            if (!sourceIsCurrent(filter) || status and Filter.STATUS_OVERFLOW == 0) return
                            enqueuePlaybackControl {
                                Log.d(
                                    LogTags.TIS,
                                    "caption PES filter 状態 inputId=$inputId pid=$pid superimpose=$superimpose status=$status",
                                )
                                if (sourceIsCurrent(filter) && status and Filter.STATUS_OVERFLOW != 0) {
                                    replaceCaptionInput(tuner, stream, superimpose)
                                }
                            }
                        }
                    },
                ) ?: error("openFilter が null を返しました caption pid=$pid")
            preparePlaybackResource(
                prepare = {
                    val settings =
                        PesSettings
                            .builder(Filter.TYPE_TS)
                            .setStreamId(if (superimpose) PES_STREAM_ID_PRIVATE_STREAM_2 else PES_STREAM_ID_PRIVATE_STREAM_1)
                            .build()
                    val config =
                        TsFilterConfiguration
                            .builder()
                            .setTpid(pidValue)
                            .setSettings(settings)
                            .build()
                    val configureResult = filter.configure(config)
                    check(configureResult == Tuner.RESULT_SUCCESS) {
                        "字幕PES filterの設定に失敗しました result=$configureResult pid=$pid"
                    }
                },
                commit = {
                    val source = CaptionFilter(filter, input)
                    if (superimpose) superimposeFilter = source else subtitleFilter = source
                    val startResult = filter.start()
                    check(startResult == Tuner.RESULT_SUCCESS) {
                        "字幕PES filterの開始に失敗しました result=$startResult pid=$pid"
                    }
                    // Eventは再生ownerへ配送されるため、先に現在の入力構成を確定できる。
                    check(input.isCurrent) { "開設中に字幕PES入力が失効しました pid=$pid" }
                },
                rollback = {
                    if (superimpose && superimposeFilter?.filter === filter) superimposeFilter = null
                    if (!superimpose && subtitleFilter?.filter === filter) subtitleFilter = null
                    closeFilter(filter, input)
                },
            )
            filter
        }

    @Suppress("MagicNumber", "MaxLineLength")
    private fun createMediaSync(
        outputSurface: Surface?,
        generation: Long,
    ): MediaSync? =
        runCatching {
            if (Log.isLoggable(LogTags.TIS, Log.DEBUG)) {
                Log.d(LogTags.TIS, "PLAYBACK_SYNC_CREATE_BEGIN sessionId=$sessionId generation=$generation")
            }
            val sync = MediaSync()
            if (Log.isLoggable(LogTags.TIS, Log.DEBUG)) {
                Log.d(
                    LogTags.TIS,
                    "PLAYBACK_SYNC_CREATE_END sessionId=$sessionId generation=$generation " +
                        "sync=${System.identityHashCode(sync)}",
                )
            }
            mediaSync = sync
            nextAudioBufferId = 0
            nextAvailabilityArmSequence = 1L
            sync.setCallback(
                object : MediaSync.Callback() {
                    override fun onAudioBufferConsumed(
                        sync: MediaSync,
                        audioBuffer: ByteBuffer,
                        bufferId: Int,
                    ) {
                        val callbackAtNs = if (Log.isLoggable(LogTags.TIS, Log.DEBUG)) System.nanoTime() else 0L
                        enqueuePlaybackAction {
                            onAudioBufferConsumedOnPlaybackExecutor(sync, generation, bufferId)
                            val completed = dataPathProgress.count(PlaybackDataPathProgress.Stage.MEDIASYNC_AUDIO_CONSUMED, true)
                            if (callbackAtNs != 0L && completed > 0L && completed % 32L == 0L) {
                                Log.d(
                                    LogTags.TIS,
                                    "PLAYBACK_MEDIASYNC_AUDIO_CONSUMED sessionId=$sessionId generation=$generation " +
                                        "bufferId=$bufferId ownerWaitUs=${(System.nanoTime() - callbackAtNs) / 1_000L} " +
                                        "outstanding=${outstandingAudioOutputs.size}",
                                )
                            }
                        }
                    }
                },
                codecCallbackHandler,
            )
            sync.setOnErrorListener(
                { callbackSync, what, extra ->
                    enqueuePlaybackControl { handleMediaSyncError(callbackSync, generation, what, extra) }
                },
                codecCallbackHandler,
            )
            if (outputSurface != null) {
                sync.setSurface(outputSurface)
                mediaSyncInputSurface = sync.createInputSurface()
            }
            mediaSync = sync
            mediaSyncSurfaceFailed = false
            if (outputSurface != null) armVideoAvailability(sync, generation)
            sync
        }.onFailure { error ->
            Log.w(LogTags.TIS, "MediaSync 初期化に失敗しました inputId=$inputId generation=$generation", error)
            stopOnPlaybackExecutor()
            emitUnavailable(PlaybackUnavailableReason.VIDEO_CODEC_ERROR, error.message.orEmpty())
        }.getOrNull()

    private fun allocateAvailabilityArmSequence(): Long {
        val armSequence = nextAvailabilityArmSequence
        check(armSequence > 0L && armSequence < Long.MAX_VALUE) { "MediaSync再生可能通知の予約sequenceが枯渇しました" }
        nextAvailabilityArmSequence = armSequence + 1L
        return armSequence
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    private fun armVideoAvailability(
        sync: MediaSync,
        generation: Long,
        resetAvailability: Boolean = true,
    ) {
        if (sync !== mediaSync || generation != playbackGeneration) return
        val arm =
            AvailabilityArm(
                generation = generation,
                armSequence = allocateAvailabilityArmSequence(),
                armedAtNanoTime = System.nanoTime(),
            )
        waitingAvailabilityArm = arm
        if (resetAvailability) videoAvailableNotified.set(false)
        val exactArmed =
            MediaSyncFirstOutputBridge.isAvailable() &&
                MediaSyncFirstOutputBridge.arm(
                    sync = sync,
                    armSequence = arm.armSequence,
                    handler = codecCallbackHandler,
                ) { callbackSync, armSequence ->
                    enqueuePlaybackAction { commitVideoAvailability(callbackSync, generation, armSequence) }
                }
        videoAvailabilityMode =
            if (exactArmed) {
                VideoAvailabilityMode.MEDIA_SYNC_FINAL_OUTPUT_EXACT
            } else {
                VideoAvailabilityMode.MEDIA_CODEC_TO_MEDIASYNC_INPUT_COMPAT
            }
        if (!exactArmed) {
            videoOutputStallTask?.let(mainHandler::removeCallbacks)
            videoOutputStallTask = null
            Log.w(LogTags.TIS, "MEDIASYNC_COMPAT_APPROXIMATE inputId=$inputId generation=$generation")
        }
        Log.i(
            LogTags.TIS,
            "video availability mode=$videoAvailabilityMode inputId=$inputId generation=$generation armSequence=${arm.armSequence}",
        )
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("MaxLineLength", "ReturnCount")
    private fun commitVideoAvailability(
        sync: MediaSync,
        generation: Long,
        armSequence: Long,
    ) {
        if (videoAvailabilityMode != VideoAvailabilityMode.MEDIA_SYNC_FINAL_OUTPUT_EXACT) return
        val arm = waitingAvailabilityArm ?: return
        val invalidFinalOutputEvent =
            sync !== mediaSync || generation != playbackGeneration || arm.generation != generation || arm.armSequence != armSequence ||
                mediaSyncSurfaceFailed ||
                surface?.isValid != true
        if (invalidFinalOutputEvent) {
            return
        }
        waitingAvailabilityArm = null
        notifyVideoAvailable(generation)
        armVideoOutputStallWatchdog(generation)
        // one-shot callbackを同じowner/世代で再armし、次の最終queue成功を観測する。
        armVideoAvailability(sync, generation, resetAvailability = false)
    }

    // CodecからMediaSync入力への進捗だけを示す近似互換経路。最終出力watchdogは開始しない。
    @Suppress("ComplexCondition", "ReturnCount")
    private fun commitCompatibilityVideoAvailability(
        generation: Long,
        callbackReceivedNanoTime: Long,
    ) {
        if (videoAvailabilityMode != VideoAvailabilityMode.MEDIA_CODEC_TO_MEDIASYNC_INPUT_COMPAT) return
        val arm = waitingAvailabilityArm ?: return
        if (generation != playbackGeneration || arm.generation != generation ||
            callbackReceivedNanoTime < arm.armedAtNanoTime || mediaSyncSurfaceFailed || surface?.isValid != true
        ) {
            return
        }
        waitingAvailabilityArm = null
        notifyVideoAvailable(generation)
    }

    // modeごとの根拠を診断し、同じavailability ownerから一度だけ通知する。
    private fun notifyVideoAvailable(generation: Long) {
        if (!videoAvailableNotified.compareAndSet(false, true)) return
        Log.i(
            LogTags.TIS,
            "VIDEO_AVAILABILITY_COMMITTED inputId=$inputId sessionId=$sessionId " +
                "generation=$generation mode=$videoAvailabilityMode progress=${dataPathProgress.summary()}",
        )
        onVideoAvailable(generation)
    }

    private fun onAudioBufferConsumedOnPlaybackExecutor(
        sync: MediaSync,
        generation: Long,
        bufferId: Int,
    ) {
        if (sync !== mediaSync || generation != playbackGeneration) return
        val wasOutstanding = outstandingAudioOutputs.containsKey(bufferId)
        val error = releaseAudioOutput(bufferId)
        if (error != null) {
            handleCodecError(error, generation, isAudio = true)
            return
        }
        if (wasOutstanding && !outstandingAudioOutputs.containsKey(bufferId)) {
            dataPathProgress.record(PlaybackDataPathProgress.Stage.MEDIASYNC_AUDIO_CONSUMED, true)
        }
        clearAudioBackpressureIfDrained()
    }

    private fun clearAudioBackpressureIfDrained() {
        if (outstandingAudioOutputs.isEmpty()) {
            audioOutputBackpressureStartedAtMs = null
        }
    }

    private fun releaseAudioOutput(bufferId: Int): MediaCodec.CodecException? {
        val output = outstandingAudioOutputs[bufferId]
        if (output == null || output.codecReclaimed.get() != null || output.releaseAttempted) {
            return null
        }
        output.releaseAttempted = true
        val result =
            releaseDecoderOutput(
                isReclaimed = { output.codecReclaimed.get() != null },
                onReclaimed = { output.codecReclaimed.compareAndSet(null, it) },
            ) {
                output.codec.releaseOutputBuffer(output.index, false)
                if (outstandingAudioOutputs[bufferId] === output) {
                    outstandingAudioOutputs.remove(bufferId)
                }
            }
        return result.exceptionOrNull() as? MediaCodec.CodecException
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("MaxLineLength", "ReturnCount")
    private fun handleMediaSyncError(
        sync: MediaSync,
        generation: Long,
        what: Int,
        extra: Int,
    ) {
        if (sync !== mediaSync || generation != playbackGeneration) return
        when (what) {
            MediaSync.MEDIASYNC_ERROR_SURFACE_FAIL -> {
                if (!videoPathExpected) return
                mediaSyncSurfaceFailed = true
                waitingAvailabilityArm = null
                failPlayback(generation, PlaybackUnavailableReason.VIDEO_OUTPUT_RENDER_FAILED, "MEDIASYNC_ERROR_SURFACE_FAIL extra=$extra")
            }

            MediaSync.MEDIASYNC_ERROR_AUDIOTRACK_FAIL -> {
                if (!audioPathExpected) return
                handleAudioFailure(
                    PlaybackUnavailableReason.AUDIO_UNAVAILABLE,
                    "MEDIASYNC_ERROR_AUDIOTRACK_FAIL extra=$extra",
                    activeChannel?.serviceType == SERVICE_TYPE_DIGITAL_AUDIO,
                )
            }

            else -> {
                emitUnavailable(PlaybackUnavailableReason.UNKNOWN, "MediaSyncでエラーが発生しました what=$what extra=$extra")
            }
        }
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    private fun releaseAudioTrack() {
        val track = audioTrack
        val listener = audioRoutingListener
        audioTrack = null
        audioRoutingListener = null
        if (track != null) {
            if (listener != null) resourceCleanup.release("AudioTrack経路変更listener") { track.removeOnRoutingChangedListener(listener) }
            resourceCleanup.release("AudioTrack") { track.release() }
        }
    }

    private fun observeAudioRouting(
        track: AudioTrack,
        generation: Long,
    ) {
        val gate = AudioRouteChangeGate(generation, track, track.routedDevice?.id)
        val listener =
            android.media.AudioRouting.OnRoutingChangedListener { source ->
                enqueuePlaybackControl {
                    if (source !== track || !gate.accepts(playbackGeneration, audioTrack)) return@enqueuePlaybackControl
                    gate.onRouteChanged(playbackGeneration, audioTrack, track.routedDevice?.id) {
                        restartCurrentPlaybackGeneration(generation)
                    }
                }
            }
        audioRoutingListener = listener
        track.addOnRoutingChangedListener(listener, codecCallbackHandler)
    }

    private fun restartCurrentPlaybackGeneration(originGeneration: Long) {
        val decoder = audioDecoder
        val startup = decoder?.aacConfigurationForRestart()
        restartPlaybackWithAacConfiguration(originGeneration, startup, decoder?.submittedAscForRestart(startup))
    }

    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("ReturnCount")
    private fun restartPlaybackWithAacConfiguration(
        originGeneration: Long,
        startupAac: AribAacConfiguration?,
        submittedAacAsc: ByteArray? = null,
    ): Boolean {
        if (originGeneration != playbackGeneration) return false
        val tuner = activeTuner ?: return false
        val channel = activeChannel ?: return false
        val selection = activeSelection ?: return false
        completePlaybackFailureAction(originGeneration, onVideoUnavailable) {
            val restarted = startOnPlaybackExecutor(tuner, channel, selection, startupAac, submittedAacAsc)
            onPlaybackGenerationRestarted(PlaybackGenerationRestart(originGeneration, restarted))
        }
        return true
    }

    private fun handleAudioFailure(
        reason: PlaybackUnavailableReason,
        detail: String,
        audioOnly: Boolean,
    ) {
        val failure =
            if (!audioOnly && activeSelection?.video != null) {
                PlaybackUnavailableReason.AUDIO_FALLBACK_REQUIRED
            } else if (audioOnly) {
                reason
            } else {
                PlaybackUnavailableReason.PLAYBACK_RECOVERY_FAILED
            }
        failPlayback(playbackGeneration, failure, detail)
    }

    private fun onCompressedInputQueued(
        sample: MediaSample,
        verifiedAacConfiguration: AribAacConfiguration?,
    ) {
        if (sample.isAudio) {
            audioInputQueued = true
            audioDecoder?.onAacInputQueued(verifiedAacConfiguration)
        } else {
            videoInputQueued = true
        }
        maybeStartMediaSync()
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    // Kotlin 1.9のAndroid 15入力ではMediaSyncのsetter-only APIをプロパティとして解決できない。
    @Suppress("MaxLineLength", "ReturnCount", "UsePropertyAccessSyntax")
    private fun maybeStartMediaSync() {
        val sync = mediaSync ?: return
        if (mediaSyncStarted) return
        if (videoPathExpected && !videoInputQueued) return
        if (audioPathExpected && !audioInputQueued) return
        if (audioPathExpected && audioTrack == null) return
        runCatching { sync.setPlaybackParams(PlaybackParams().setSpeed(1.0f)) }
            .onSuccess {
                mediaSyncStarted = true
                videoDecoder?.renderPendingOutputs()
            }.onFailure { error ->
                val reason =
                    if (videoPathExpected) {
                        PlaybackUnavailableReason.VIDEO_CODEC_ERROR
                    } else {
                        PlaybackUnavailableReason.AUDIO_UNAVAILABLE
                    }
                emitUnavailable(reason, "MediaSyncの再生開始に失敗しました: ${error.message}")
            }
    }

    fun currentMediaClockSnapshot(): MediaClockSnapshot? =
        runOnPlaybackExecutorBlocking {
            val timestamp: MediaTimestamp = mediaSync?.timestamp ?: return@runOnPlaybackExecutorBlocking null
            MediaClockSnapshot(timestamp.anchorMediaTimeUs, timestamp.anchorSytemNanoTime, timestamp.mediaClockRate)
        }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    private fun scheduleFirstFrameTimeout(generation: Long) {
        mainHandler.postDelayed({
            enqueuePlaybackAction {
                if (shouldTriggerFirstFrameTimeout(generation, playbackGeneration, videoAvailableNotified.get())) {
                    failPlayback(
                        generation,
                        PlaybackUnavailableReason.FIRST_FRAME_TIMEOUT,
                        "初回映像callbackが期限を超過しました ${FIRST_FRAME_TIMEOUT_MS}ms mode=$videoAvailabilityMode " +
                            "progress=${dataPathProgress.summary()}",
                    )
                }
            }
        }, FIRST_FRAME_TIMEOUT_MS)
    }

    // 初回映像の成功だけでは継続再生を保証できない。最後の描画callbackを既存の再生世代で監視する。
    @Suppress("ComplexCondition")
    private fun armVideoOutputStallWatchdog(generation: Long) {
        videoOutputStallTask?.let(mainHandler::removeCallbacks)
        val timeout =
            object : Runnable {
                override fun run() {
                    enqueuePlaybackAction {
                        // 古いRunnableの実行開始と新しい描画通知の間にできる競合窓を閉じる。
                        if (videoOutputStallTask !== this ||
                            videoAvailabilityMode != VideoAvailabilityMode.MEDIA_SYNC_FINAL_OUTPUT_EXACT ||
                            generation != playbackGeneration ||
                            !videoAvailableNotified.get() ||
                            !videoPathExpected
                        ) {
                            return@enqueuePlaybackAction
                        }
                        videoOutputStallTask = null
                        failPlayback(
                            generation,
                            PlaybackUnavailableReason.VIDEO_OUTPUT_RENDER_FAILED,
                            "映像描画callbackが継続期限を超過しました progress=${dataPathProgress.summary()}",
                        )
                    }
                }
            }
        videoOutputStallTask = timeout
        if (!mainHandler.postDelayed(timeout, VIDEO_OUTPUT_STALL_TIMEOUT_MS)) {
            videoOutputStallTask = null
            failPlayback(generation, PlaybackUnavailableReason.PLAYBACK_RECOVERY_FAILED, "映像出力監視を予約できません")
        }
    }

    private fun logAudioUnavailable(
        reason: PlaybackUnavailableReason,
        detail: String,
    ) {
        Log.w(
            LogTags.TIS,
            "audio を利用できませんが video は継続します inputId=$inputId sessionId=$sessionId reason=" +
                "$reason detail=$detail generation=$playbackGeneration",
        )
    }

    private fun releaseMediaEvent(event: MediaEvent) {
        if (!resourceCleanup.release("MediaEvent") { event.release() }) {
            // 新しい入力の保持を止め、有限の受理済み入力と解放義務だけを同じownerへ残す。
            handleSubmissionFailure(IllegalStateException("MediaEventの解放が未完了です"))
        }
    }

    private fun recycleLinearBlock(block: MediaCodec.LinearBlock) {
        if (!resourceCleanup.release("MediaEvent LinearBlock") { block.recycle() }) {
            handleSubmissionFailure(IllegalStateException("MediaEvent LinearBlockの返却が未完了です"))
        }
    }

    private fun releaseMediaSample(sample: MediaSample) {
        // eventとLinearBlockのFramework/native参照は別々に存在するため、両方を明示返却する。
        SectionFilterPolicy.completeCleanup(
            { releaseMediaEvent(sample.event) },
            { recycleLinearBlock(sample.block) },
        )
    }

    private fun rejectSecureMediaEvent(isAudio: Boolean) {
        if (isAudio) {
            logAudioUnavailable(
                PlaybackUnavailableReason.AUDIO_UNAVAILABLE,
                "audio secure MediaEvent は clear playback 対象外です",
            )
        } else {
            emitUnavailable(
                PlaybackUnavailableReason.VIDEO_CODEC_ERROR,
                "video secure MediaEvent は clear playback 対象外です",
            )
        }
    }

    // 入力・資源寿命を保ちながら、既存の入力拒否を発生点で返す。
    @Suppress("LongMethod", "MaxLineLength", "ReturnCount", "CyclomaticComplexMethod")
    private fun sampleFromEvent(
        event: MediaEvent,
        isAudio: Boolean,
    ): MediaSample? {
        val offset = event.offset
        val length = event.dataLength
        val rangeDecision = mediaEventBoundsDecision(offset, length, Long.MAX_VALUE)
        if (rangeDecision == MediaEventBoundsDecision.MALFORMED) {
            malformedSamplesDropped++
            Log.w(LogTags.TIS, "MediaEvent の offset/length が不正なため破棄します offset=$offset length=$length malformed=$malformedSamplesDropped")
            return null
        }
        if (rangeDecision == MediaEventBoundsDecision.OVERSIZED) {
            oversizedSamplesDropped++
            Log.w(LogTags.TIS, "MediaEvent range をblock modelのInt範囲へ安全にnarrowできません offset=$offset length=$length")
            return null
        }
        if (event.isSecureMemory) {
            rejectSecureMediaEvent(isAudio)
            return null
        }
        val block =
            event.linearBlock ?: run {
                dataPathProgress.record(PlaybackDataPathProgress.Stage.MISSING_LINEAR_BLOCK, isAudio)
                return null
            }
        var transferred = false
        try {
            val capacity =
                runCatching {
                    block
                        .map()
                        .duplicate()
                        .capacity()
                        .toLong()
                }.onFailure { Log.w(LogTags.TIS, "MediaEvent LinearBlock の map に失敗しました", it) }
                    .getOrNull() ?: return null
            if (mediaEventBoundsDecision(offset, length, capacity) == MediaEventBoundsDecision.OUT_OF_BOUNDS) {
                malformedSamplesDropped++
                Log.w(LogTags.TIS, "MediaEvent が LinearBlock 範囲外です offset=$offset length=$length capacity=$capacity")
                return null
            }
            val rawPts = event.pts
            if (!isAuthoritativePtsValid(rawPts)) {
                malformedSamplesDropped++
                val detail = "生成元が確定したMediaEventのPTSが不正です pts90k=$rawPts isAudio=$isAudio"
                if (isAudio) {
                    Log.w(
                        LogTags.TIS,
                        "$detail; playback profile contract violated",
                    )
                } else {
                    emitUnavailable(PlaybackUnavailableReason.INVALID_MEDIA_TIMESTAMP, detail)
                }
                return null
            }
            val track = if (isAudio) PtsTrack.AUDIO else PtsTrack.VIDEO
            val presentationTimeUs = ptsEpochCoordinator.normalize(track, rawPts)
            return MediaSample(event, block, offset.toInt(), length.toInt(), presentationTimeUs, isAudio).also {
                transferred = true
            }
        } finally {
            // sample構築に失敗した場合も、materializeしたLinearBlockのnative参照を残さない。
            if (!transferred) recycleLinearBlock(block)
        }
    }

    // 同じ状態・境界を扱う操作群を一つの所有者に保つ。
    @Suppress("TooManyFunctions")
    private abstract inner class DecoderPipeline : AutoCloseable {
        protected val codecReclaimed = AtomicReference<MediaCodec.CodecException?>(null)

        fun hasReclaimedCodec(): Boolean = codecReclaimed.get() != null

        fun reclaimedCodecError(originGeneration: Long): MediaCodec.CodecException? =
            codecReclaimed.get().takeIf { generation == originGeneration }

        fun markCodecReclaimed(error: Throwable) {
            if (error is MediaCodec.CodecException && isCodecReclaim(error)) {
                codecReclaimed.compareAndSet(null, error)
            }
        }

        protected fun releaseCurrentDecoderOutput(release: () -> Unit) {
            val result =
                releaseDecoderOutput(
                    isReclaimed = ::hasReclaimedCodec,
                    onReclaimed = ::markCodecReclaimed,
                    release = release,
                )
            result.getOrElse { error ->
                if (error is RuntimeException) throw error
                throw IllegalStateException("MediaCodec出力bufferの返却に失敗しました", error)
            }
        }

        protected var codec: MediaCodec? = null
        private var decoderReleased = false

        private val configurationProbe by lazy { configurationProbeKind?.let(::CodecHeaderProbe) }
        private val pendingSamples = java.util.ArrayDeque<MediaSample>()
        private val availableInputIndexes = java.util.ArrayDeque<Int>()

        // Codec callbackがowner実行中に到着しても既存の入力index返却を先に消費する。
        private val inboundCodecInputIndexes = java.util.concurrent.ConcurrentLinkedQueue<Pair<MediaCodec, Int>>()

        // FrameworkのC2Buffer複製は元MediaEventの寿命を継承しない。入力返却まで同じdecoderが保持する。
        private val queuedSamples = mutableMapOf<Int, MediaSample>()
        private var inputSubmission: InputSubmission? = null
        private val inputStopping = AtomicBoolean(false)
        protected abstract val budget: PlaybackBudget
        protected abstract val configurationProbeKind: CodecHeaderProbe.Kind?
        protected abstract val generation: Long
        private var startupDeadline: DecoderStartupDeadline? = null
        private var startupTimeout: Runnable? = null
        private var backpressureStartedAtMs: Long? = null
        var onInputAccepted: () -> Unit = {}

        open fun flowSummary(): String =
            "pendingSamples=${pendingSamples.size} availableInputs=${availableInputIndexes.size} " +
                "inboundInputCallbacks=${inboundCodecInputIndexes.size} queuedInputs=${queuedSamples.size} " +
                "nativeInputPending=${hasPendingInputSubmission()}"

        // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
        @Suppress("MaxLineLength")
        fun armStartupDeadline() {
            check(startupDeadline == null)
            val deadline = DecoderStartupDeadline(SystemClock.elapsedRealtime(), budget.decoderStartupDeadlineMs)
            startupDeadline = deadline
            val timeout =
                Runnable {
                    enqueuePlaybackAction {
                        if (generation != playbackGeneration || startupDeadline !== deadline) return@enqueuePlaybackAction
                        val expired = deadline.expire(SystemClock.elapsedRealtime()) ?: return@enqueuePlaybackAction
                        val detail =
                            "DECODER_STARTUP_TIMEOUT stage=$expired deadlineMs=${budget.decoderStartupDeadlineMs} " +
                                "progress=${dataPathProgress.summary()}"
                        val reason =
                            if (expired == DecoderStartupDeadline.Stage.CONFIGURATION) {
                                PlaybackUnavailableReason.CODEC_CONFIG_TIMEOUT
                            } else {
                                PlaybackUnavailableReason.FIRST_FRAME_TIMEOUT
                            }
                        failPlayback(generation, reason, detail)
                    }
                }
            startupTimeout = timeout
            check(mainHandler.postDelayed(timeout, budget.decoderStartupDeadlineMs)) { "decoder起動期限を予約できません" }
        }

        // 境界呼出しの失敗を漏らさず扱い、既存の診断・解放・失敗伝播へ渡す。
        @Suppress("TooGenericExceptionCaught", "ReturnCount")
        fun queue(
            sample: MediaSample,
            startupAacBytes: ByteArray?,
        ) {
            try {
                if (!prepareInputAdmission(sample)) return
                if (rejectOversizedInput(sample)) {
                    releaseMediaSample(sample)
                    stopAfterRequiredInputLoss("SAMPLE_TOO_LARGE isAudio=${sample.isAudio} size=${sample.size}")
                    return
                }
                val queueBudget = if (codec == null) budget.startup else budget.pending
                if (!withinQueueBudget(sample, queueBudget)) {
                    if (configureFullAacStartup(sample, startupAacBytes)) return
                    decoderBackpressureDrops++
                    dataPathProgress.record(PlaybackDataPathProgress.Stage.INPUT_REJECTED, sample.isAudio)
                    releaseMediaSample(sample)
                    if (stopAfterRequiredInputLoss(pendingInputDiagnostic(sample, queueBudget))) return
                    val nowMs = SystemClock.elapsedRealtime()
                    val startedAtMs = backpressureStartedAtMs ?: nowMs.also { backpressureStartedAtMs = it }
                    val deadlineMs =
                        if (startupDeadline?.firstOutputSeen ==
                            true
                        ) {
                            budget.steadyBackpressureDeadlineMs
                        } else {
                            budget.decoderStartupDeadlineMs
                        }
                    val reason =
                        "${pendingInputDiagnostic(sample, queueBudget)} " +
                            "blockedMs=${nowMs - startedAtMs} deadlineMs=$deadlineMs"
                    onSampleRejected(reason)
                    if (backpressureDeadlineReached(startedAtMs, nowMs, deadlineMs)) {
                        onBackpressureDeadline(reason)
                    }
                    return
                }
                pendingSamples.addLast(sample)
                onInputAccepted()
                queueInternal(sample, startupAacBytes)
            } catch (e: RuntimeException) {
                Log.w(LogTags.TIS, "decoder queue/drain に失敗しました", e)
                onDecoderFailure(e)
            }
        }

        fun rejectOversizedInput(sample: MediaSample): Boolean {
            if (sample.size <= budget.singleEventLimitBytes) return false
            oversizedSamplesDropped++
            dataPathProgress.record(PlaybackDataPathProgress.Stage.INPUT_REJECTED, sample.isAudio)
            onSampleRejected("SAMPLE_TOO_LARGE size=${sample.size} limit=${budget.singleEventLimitBytes}")
            return true
        }

        // 先行入力の完了処理が失敗した場合も、まだ受理していないsampleを返却する。
        @Suppress("TooGenericExceptionCaught")
        private fun prepareInputAdmission(sample: MediaSample): Boolean {
            try {
                drainIncomingCodecInputIndexes()
            } catch (error: RuntimeException) {
                releaseMediaSample(sample)
                throw error
            }
            if (inputStopping.get() || generation != playbackGeneration) {
                releaseMediaSample(sample)
                return false
            }
            return true
        }

        private fun pendingInputDiagnostic(
            sample: MediaSample,
            queueBudget: QueueBudget,
        ): String {
            val submitting = inputSubmission?.sample
            val submittingCount = if (submitting == null) 0 else 1
            val pendingBytes = pendingSamples.sumOf { it.size.toLong() }
            val heldSamples = pendingSamples.size + submittingCount
            val heldBytes = pendingBytes + (submitting?.size ?: 0)
            return "PENDING_QUEUE_FULL generation=$generation isAudio=${sample.isAudio} " +
                "pendingSamples=${pendingSamples.size} pendingBytes=$pendingBytes " +
                "submittingSamples=$submittingCount submittingBytes=${submitting?.size ?: 0} " +
                "submissionDone=${inputSubmission?.completed?.isDone} " +
                "incomingBytes=${sample.size} incomingPtsUs=${sample.presentationTimeUs} " +
                "sampleLimitExceeded=${heldSamples + 1 > queueBudget.maxSamples} " +
                "byteLimitExceeded=${heldBytes + sample.size > queueBudget.maxBytes} " +
                "maxSamples=${queueBudget.maxSamples} maxBytes=${queueBudget.maxBytes} " +
                "availableInputs=${availableInputIndexes.size} queuedInputs=${queuedSamples.size} " +
                "inboundInputCallbacks=${inboundCodecInputIndexes.size}"
        }

        // 単一ownerのみがCodecの入力所有を変更する。callback threadはindexを引き渡すだけ。
        private fun drainIncomingCodecInputIndexes() {
            if (inputStopping.get() || generation != playbackGeneration) return
            consumeInputSubmission(stopping = false)
            // native呼出し完了前にindexが返っても、借用中のMediaEventを解放しない。
            while (inputSubmission == null && !inputStopping.get()) {
                val (callbackCodec, index) = inboundCodecInputIndexes.poll() ?: return
                if (generation != playbackGeneration || codec !== callbackCodec) continue
                val isAudio = this is AudioDecoderPipeline
                dataPathProgress.record(PlaybackDataPathProgress.Stage.CODEC_INPUT_AVAILABLE, isAudio)
                queuedSamples.remove(index)?.let { sample ->
                    dataPathProgress.record(PlaybackDataPathProgress.Stage.CODEC_INPUT_RETURNED, isAudio)
                    releaseMediaSample(sample)
                }
                availableInputIndexes.addLast(index)
                drainPendingInput()
            }
        }

        // 満杯時の到着AUも構成照会し、構成後に先行AUと同じ最終ASCで照合する。
        @Suppress("TooGenericExceptionCaught", "ReturnCount")
        private fun configureFullAacStartup(
            sample: MediaSample,
            startupAacBytes: ByteArray?,
        ): Boolean {
            if (codec != null || configurationProbeKind != null) return false
            var unqueuedSample: MediaSample? = sample
            try {
                val format = scanStartupAac(sample, startupAacBytes) ?: return false
                codec =
                    createBlockModelDecoder(format, startupAacBytes?.let { sample to it }) {
                        pendingSamples.addLast(sample)
                        unqueuedSample = null
                        onInputAccepted()
                    }
            } catch (error: RuntimeException) {
                unqueuedSample?.let(::releaseMediaSample)
                throw error
            }
            drainPendingInput()
            return true
        }

        private fun queueInternal(
            sample: MediaSample,
            startupAacBytes: ByteArray?,
        ) {
            if (codec == null) {
                // 構成headerを探す間も、先に確定したstartup件数・byte予算だけで入力を保護する。
                // 過去のHAL固定event枠を代替する3件制限は設けない。
                val format = probeHeader(sample, startupAacBytes)
                if (format == null) {
                    // HEVCは元eventの先頭から開始できるpictureだけを投入する。構成表はprobeに残す。
                    if (configurationProbeKind == CodecHeaderProbe.Kind.HEVC) {
                        check(pendingSamples.removeLast() === sample)
                        releaseMediaSample(sample)
                    }
                    return
                }
                codec = createBlockModelDecoder(format, startupAacBytes?.let { sample to it })
                configurationProbe?.reset()
            }
            drainPendingInput()
        }

        // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
        @Suppress("ReturnCount")
        private fun withinQueueBudget(
            sample: MediaSample,
            queueBudget: QueueBudget,
        ): Boolean {
            val submitting = inputSubmission?.sample
            if (pendingSamples.size + (if (submitting == null) 0 else 1) + 1 > queueBudget.maxSamples) return false
            val heldBytes = pendingSamples.sumOf { it.size.toLong() } + (submitting?.size ?: 0)
            // PTSはメディア時刻であり、保持メモリや入力滞留の実時間を示さない。
            // PTSの離隔だけで拒否すると少数の有効サンプルでも圧縮入力欠落を人工的に作る。
            return heldBytes + sample.size <= queueBudget.maxBytes
        }

        private fun probeHeader(
            sample: MediaSample,
            startupAacBytes: ByteArray?,
        ): MediaFormat? {
            val probe = configurationProbe ?: return scanStartupAac(sample, startupAacBytes)
            return scanStartupHeader(probe, sample)
        }

        private fun startupHeaderInput(sample: MediaSample): ByteBuffer {
            val mapped = sample.block.map().duplicate()
            mapped.position(sample.offset)
            mapped.limit(sample.offset + sample.size)
            return mapped.slice()
        }

        @Suppress("ThrowsCount")
        private fun scanStartupAac(
            sample: MediaSample,
            startupAacBytes: ByteArray?,
        ): MediaFormat? {
            val savedError = sample.aacConfigurationError
            if (savedError is AacConfigurationProbeException && !savedError.disproved) {
                throw UnsupportedCodecFormat(savedError.message ?: "AAC構成が不正です", savedError)
            }
            val bytes = startupAacBytes ?: ByteArray(sample.size).also { startupHeaderInput(sample).get(it) }
            if (savedError != null && invalidateStartupAscAndCheckDiscard(bytes, savedError)) {
                discardStartupFrame(sample)
                return null
            }
            return try {
                formatFromCompleteAac(bytes, sample)
            } catch (error: UnsupportedCodecFormat) {
                val cause = error.cause as? IllegalArgumentException ?: throw error
                if (!invalidateStartupAscAndCheckDiscard(bytes, cause)) throw error
                discardStartupFrame(sample)
                null
            }
        }

        private fun scanStartupHeader(
            probe: CodecHeaderProbe,
            sample: MediaSample,
        ): MediaFormat? {
            val input = startupHeaderInput(sample)
            var format: MediaFormat? = null
            probe.find(input) { candidate ->
                format = formatFromBufferedHeader(candidate)
                format != null
            }
            return format
        }

        protected fun discardStartupFrame(sample: MediaSample) {
            // 満杯時は照会対象がまだ入列していないため、受付側が返却する。
            if (pendingSamples.peekLast() !== sample) return
            pendingSamples.removeLast()
            releaseMediaSample(sample)
            dataPathProgress.record(PlaybackDataPathProgress.Stage.INPUT_REJECTED, sample.isAudio)
            onSampleRejected("STARTUP_AAC_CONFIGURATION_REJECTED size=${sample.size}")
        }

        // 境界呼出しの失敗を漏らさず扱い、既存の診断・解放・失敗伝播へ渡す。
        // 構成拒否・decoder未検出・生成失敗をそれぞれの発生点で送出する。
        @Suppress("TooGenericExceptionCaught", "ThrowsCount", "MagicNumber", "MaxLineLength")
        private fun createBlockModelDecoder(
            format: MediaFormat,
            startupAac: Pair<MediaSample, ByteArray>?,
            beforeStartupReconciliation: (() -> Unit)? = null,
        ): MediaCodec {
            val decoderName =
                MediaCodecList(MediaCodecList.REGULAR_CODECS).findDecoderForFormat(format)
                    ?: throw UnsupportedCodecFormat("指定されたcodec/profile/level/寸法/音声構成に対応するdecoderがありません: $format")
            val decoder =
                try {
                    MediaCodec.createByCodecName(decoderName)
                } catch (error: java.io.IOException) {
                    throw IllegalStateException("decoder生成に失敗しました: $decoderName", error)
                }
            try {
                decoder.setCallback(
                    object : MediaCodec.Callback() {
                        // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
                        @Suppress("MaxLineLength", "MagicNumber")
                        override fun onInputBufferAvailable(
                            codec: MediaCodec,
                            index: Int,
                        ) {
                            inboundCodecInputIndexes.offer(codec to index)
                            enqueuePlaybackAction { finishCodecInput() }
                        }

                        override fun onOutputBufferAvailable(
                            codec: MediaCodec,
                            index: Int,
                            info: MediaCodec.BufferInfo,
                        ) {
                            val callbackAtNs = if (Log.isLoggable(LogTags.TIS, Log.DEBUG)) System.nanoTime() else 0L
                            enqueuePlaybackAction {
                                if (hasReclaimedCodec()) return@enqueuePlaybackAction
                                if (generation != playbackGeneration || this@DecoderPipeline.codec !== codec) {
                                    if (!decoderReleased) {
                                        releaseDecoderOutput(
                                            isReclaimed = ::hasReclaimedCodec,
                                            onReclaimed = ::markCodecReclaimed,
                                        ) {
                                            codec.releaseOutputBuffer(index, false)
                                        }
                                    }
                                    return@enqueuePlaybackAction
                                }
                                val beganAtNs = if (callbackAtNs != 0L) System.nanoTime() else 0L
                                try {
                                    completeCurrentDecoderOutputAction(::onDecoderFailure) {
                                        if (info.size > 0) {
                                            dataPathProgress.record(
                                                PlaybackDataPathProgress.Stage.CODEC_OUTPUT,
                                                this@DecoderPipeline is AudioDecoderPipeline,
                                            )
                                            startupDeadline?.onFirstOutput()
                                            startupTimeout?.let(mainHandler::removeCallbacks)
                                            startupTimeout = null
                                            backpressureStartedAtMs = null
                                        }
                                        onOutput(codec, index, info)
                                    }
                                } finally {
                                    val outputs =
                                        dataPathProgress.count(
                                            PlaybackDataPathProgress.Stage.CODEC_OUTPUT,
                                            this@DecoderPipeline is AudioDecoderPipeline,
                                        )
                                    if (beganAtNs != 0L && outputs > 0L && outputs % 32L == 0L) {
                                        Log.d(
                                            LogTags.TIS,
                                            "PLAYBACK_CODEC_OUTPUT_RETURN sessionId=$sessionId generation=$generation " +
                                                "isAudio=${this@DecoderPipeline is AudioDecoderPipeline} index=$index " +
                                                "callbackWaitUs=${(beganAtNs - callbackAtNs) / 1_000L} " +
                                                "ownerUs=${(System.nanoTime() - beganAtNs) / 1_000L} size=${info.size}",
                                        )
                                    }
                                }
                            }
                        }

                        // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
                        // 境界呼出しの失敗を漏らさず扱い、既存の診断・解放・失敗伝播へ渡す。
                        @Suppress("MaxLineLength", "TooGenericExceptionCaught")
                        override fun onOutputFormatChanged(
                            codec: MediaCodec,
                            format: MediaFormat,
                        ) {
                            enqueuePlaybackAction {
                                if (generation != playbackGeneration || this@DecoderPipeline.codec !== codec) return@enqueuePlaybackAction
                                try {
                                    onOutputFormatChanged(format)
                                } catch (error: RuntimeException) {
                                    onDecoderFailure(error)
                                }
                            }
                        }

                        override fun onError(
                            codec: MediaCodec,
                            error: MediaCodec.CodecException,
                        ) {
                            // callback発生元のCodecだけに、workerからも読める終端を先に記録する。
                            if (codec === decoder) markCodecReclaimed(error)
                            enqueuePlaybackControl {
                                if (generation == playbackGeneration && this@DecoderPipeline.codec === codec) {
                                    val video = this@DecoderPipeline as? VideoDecoderPipeline
                                    if (video?.deferObsoleteSurfaceCallback(error) != true) {
                                        onDecoderFailure(error)
                                    }
                                }
                            }
                        }
                    },
                    codecCallbackHandler,
                )

                decoder.configure(format, decoderOutputSurface(), null, MediaCodec.CONFIGURE_FLAG_USE_BLOCK_MODEL)
                onDecoderPrepared(decoder)
                decoder.start()
                beforeStartupReconciliation?.invoke()
                onDecoderConfigured(format, startupAac)
                startupDeadline?.onConfigured()
                return decoder
            } catch (error: RuntimeException) {
                resourceCleanup.release("decoder設定の巻戻し") { decoder.release() }
                throw error
            }
        }

        private fun drainPendingInput() {
            val decoder = codec
            if (decoder == null || inputStopping.get() || inputSubmission != null) return
            while (pendingSamples.isNotEmpty() && availableInputIndexes.isNotEmpty()) {
                if (this is AudioDecoderPipeline && !resolvePendingAacWithdrawal()) break
                val sample = pendingSamples.removeFirst()
                val inputIndex = availableInputIndexes.removeFirst()
                val submission = InputSubmission(decoder, inputIndex, sample)
                inputSubmission = submission
                if (this is VideoDecoderPipeline) {
                    if (!videoRenderHandler.post {
                            queueNativeInput(submission)
                            enqueuePlaybackAction {
                                if (generation == playbackGeneration && codec === decoder) finishCodecInput()
                            }
                        }
                    ) {
                        submission.completed.complete(IllegalStateException("native映像入力workerへ配送できません"))
                        consumeInputSubmission(stopping = false)
                    }
                    return
                }
                queueNativeInput(submission)
                consumeInputSubmission(stopping = false)
            }
        }

        // Future完了まではworkerだけがsubmissionの結果を書き、decoder状態はownerに残す。
        @Suppress("TooGenericExceptionCaught")
        private fun queueNativeInput(submission: InputSubmission) {
            val failure =
                try {
                    if (!inputStopping.get() && !hasReclaimedCodec()) {
                        val startedAtNs = System.nanoTime()
                        val sample = submission.sample
                        submission.codec
                            .getQueueRequest(submission.index)
                            .setLinearBlock(sample.block, sample.offset, sample.size)
                            .setPresentationTimeUs(sample.presentationTimeUs)
                            .queue()
                        submission.queueDurationNs = System.nanoTime() - startedAtNs
                        submission.queued = true
                    }
                    null
                } catch (error: RuntimeException) {
                    markCodecReclaimed(error)
                    error
                }
            submission.completed.complete(failure)
        }

        @Suppress("TooGenericExceptionCaught")
        private fun finishCodecInput() {
            if (inputStopping.get() || generation != playbackGeneration) return
            try {
                drainIncomingCodecInputIndexes()
                drainPendingInput()
            } catch (error: RuntimeException) {
                onDecoderFailure(error)
            }
        }

        @Suppress("MagicNumber", "MaxLineLength")
        private fun consumeInputSubmission(stopping: Boolean) {
            val submission = inputSubmission ?: return
            if (!submission.completed.isDone) return
            val failure = submission.completed.getNow(null)
            inputSubmission = null
            val sample = submission.sample
            if (submission.queued) {
                val verifiedAacConfiguration =
                    sample.verifiedAacConfiguration.takeIf {
                        !stopping && sample.verifiedAacInputCurrent?.invoke() == true
                    }
                sample.verifiedAacInputCurrent = null
                sample.verifiedAacConfiguration = null
                queuedSamples[submission.index] = sample
                if (!stopping) {
                    backpressureStartedAtMs = null
                    dataPathProgress.record(PlaybackDataPathProgress.Stage.CODEC_INPUT, sample.isAudio)
                    if (Log.isLoggable(LogTags.TIS, Log.DEBUG) &&
                        dataPathProgress.count(PlaybackDataPathProgress.Stage.CODEC_INPUT, sample.isAudio) % 32L == 0L
                    ) {
                        val inputCount = dataPathProgress.count(PlaybackDataPathProgress.Stage.CODEC_INPUT, sample.isAudio)
                        val returnedCount =
                            dataPathProgress.count(PlaybackDataPathProgress.Stage.CODEC_INPUT_RETURNED, sample.isAudio)
                        Log.d(
                            LogTags.TIS,
                            "PLAYBACK_CODEC_INPUT_QUEUE sessionId=$sessionId generation=$generation isAudio=${sample.isAudio} " +
                                "index=${submission.index} bytes=${sample.size} ptsUs=${sample.presentationTimeUs} " +
                                "queueUs=${submission.queueDurationNs / 1_000L} " +
                                "pending=${pendingSamples.size} queued=${queuedSamples.size} " +
                                "inputCount=$inputCount returnedCount=$returnedCount",
                        )
                    }
                    onCompressedInputQueued(sample, verifiedAacConfiguration)
                }
            } else {
                releaseMediaSample(sample)
            }
            if (failure != null) {
                if (!stopping) throw failure
                Log.w(LogTags.TIS, "停止中のCodec入力に失敗しました index=${submission.index}", failure)
            }
        }

        protected fun stopInputSubmissions() {
            inputStopping.set(true)
        }

        protected fun hasPendingInputSubmission(): Boolean = inputSubmission?.completed?.isDone == false

        @Suppress("ThrowsCount")
        protected fun awaitInputSubmissionBeforeMediaSyncRelease() {
            val submission = inputSubmission ?: return
            try {
                submission.completed.get(PLAYBACK_CONTROL_WAIT_MS, java.util.concurrent.TimeUnit.MILLISECONDS)
            } catch (error: java.util.concurrent.TimeoutException) {
                throw IllegalStateException("native映像入力が停止期限までに完了しません index=${submission.index}", error)
            } catch (error: InterruptedException) {
                Thread.currentThread().interrupt()
                throw IllegalStateException("native映像入力の回収待機が中断されました", error)
            } catch (error: java.util.concurrent.ExecutionException) {
                throw IllegalStateException("native映像入力の回収に失敗しました", error)
            }
            consumeInputSubmission(stopping = true)
        }

        protected abstract fun codecMime(): String

        protected open fun formatFromCompleteAac(
            bytes: ByteArray,
            sample: MediaSample,
        ): MediaFormat? = null

        protected open fun invalidateStartupAscAndCheckDiscard(
            bytes: ByteArray,
            cause: IllegalArgumentException,
        ): Boolean = false

        protected abstract fun formatFromBufferedHeader(candidate: CodecHeaderProbe.Candidate): MediaFormat?

        protected abstract fun decoderOutputSurface(): Surface?

        protected open fun onDecoderPrepared(codec: MediaCodec) = Unit

        protected open fun onDecoderConfigured(
            format: MediaFormat,
            startupAac: Pair<MediaSample, ByteArray>?,
        ) = Unit

        @Suppress("MaxLineLength")
        protected fun reconcileStartupAacFrames(
            startupAac: Pair<MediaSample, ByteArray>?,
            mismatch: (Lazy<ByteArray>, AacFramePresentationDto?, AribAacConfiguration?) -> Boolean,
        ) {
            val pending = pendingSamples.iterator()
            while (pending.hasNext()) {
                val sample = pending.next()
                val frame =
                    lazy(LazyThreadSafetyMode.NONE) {
                        startupAac?.takeIf { it.first === sample }?.second
                            ?: ByteArray(sample.size).also { startupHeaderInput(sample).get(it) }
                    }
                val observed = sample.startupAacLayout
                sample.startupAacLayout = null
                val savedError = sample.aacConfigurationError
                sample.aacConfigurationError = null
                val knownRejected = savedError != null && invalidateStartupAscAndCheckDiscard(frame.value, savedError)
                val reason =
                    when {
                        knownRejected -> "STARTUP_AAC_UNSUPPORTED_EVENT"
                        mismatch(frame, observed, sample.verifiedAacConfiguration) -> "STARTUP_AAC_CONFIGURATION_MISMATCH"
                        else -> continue
                    }
                pending.remove()
                releaseMediaSample(sample)
                dataPathProgress.record(PlaybackDataPathProgress.Stage.INPUT_REJECTED, sample.isAudio)
                onSampleRejected("$reason size=${sample.size}")
            }
        }

        protected open fun onOutputFormatChanged(format: MediaFormat) = Unit

        protected abstract fun onOutput(
            codec: MediaCodec,
            index: Int,
            info: MediaCodec.BufferInfo,
        )

        protected abstract fun onDecoderFailure(error: RuntimeException)

        protected abstract fun onBackpressureDeadline(detail: String)

        protected open fun onSampleRejected(reason: String) {
            Log.w(LogTags.TIS, "decoder sampleを拒否しました reason=$reason")
        }

        private fun stopAfterRequiredInputLoss(detail: String): Boolean {
            if (codec == null && configurationProbeKind != CodecHeaderProbe.Kind.HEVC) return false
            failHevcInputLoss(detail)
            return true
        }

        fun failHevcInputLoss(detail: String) {
            if (codec == null) {
                onDecoderFailure(IllegalStateException("HEVC_STARTUP_INPUT_LOSS $detail"))
            } else {
                stopAfterCompressedInputLoss(generation, detail)
            }
        }

        // 構成後の拒否は圧縮参照の欠落として扱う。構成前HEVCも連続性を失った時点で停止する。
        fun inputAdmissionRejected(rejectedAtMs: Long) {
            if (codec != null) {
                stopAfterCompressedInputLoss(
                    generation,
                    "CALLBACK_CAPACITY isAudio=${this is AudioDecoderPipeline} rejectedAtMs=$rejectedAtMs",
                )
                return
            }
            if (configurationProbeKind == CodecHeaderProbe.Kind.HEVC) {
                failHevcInputLoss("OWNER_INPUT_FULL rejectedAtMs=$rejectedAtMs")
                return
            }
            val nowMs = SystemClock.elapsedRealtime()
            val startedAtMs = backpressureStartedAtMs ?: rejectedAtMs.also { backpressureStartedAtMs = it }
            val deadlineMs =
                if (startupDeadline?.firstOutputSeen == true) {
                    budget.steadyBackpressureDeadlineMs
                } else {
                    budget.decoderStartupDeadlineMs
                }
            val detail = "OWNER_INPUT_FULL blockedMs=${nowMs - startedAtMs} deadlineMs=$deadlineMs"
            onSampleRejected(detail)
            if (backpressureDeadlineReached(startedAtMs, nowMs, deadlineMs)) {
                onBackpressureDeadline(detail)
            }
        }

        fun hasConfiguredCodec(): Boolean = codec != null

        fun discardPendingInput() {
            clearPending()
            if (codec == null) configurationProbe?.reset()
            backpressureStartedAtMs = null
            // input index、codec、初回出力状態、時刻基準は同じ再生世代に保持する。
        }

        private fun clearPending() {
            while (pendingSamples.isNotEmpty()) releaseMediaSample(pendingSamples.removeFirst())
        }

        override fun close() {
            startupDeadline?.close()
            startupTimeout?.let(mainHandler::removeCallbacks)
            startupTimeout = null
            discardPendingInput()
            availableInputIndexes.clear()
            inboundCodecInputIndexes.clear()
            val decoder = codec
            codec = null
            if (decoder != null) {
                if (!hasReclaimedCodec()) {
                    runCatching { decoder.stop() }.onFailure {
                        markCodecReclaimed(it)
                        Log.w(LogTags.TIS, "decoder stop に失敗しました", it)
                    }
                }
                completeDecoderRelease(resourceCleanup, decoder::release) {
                    decoderReleased = true
                    val completedInputs = queuedSamples.values.toList()
                    queuedSamples.clear()
                    completedInputs.forEach(::releaseMediaSample)
                    outstandingAudioOutputs.values.removeAll { it.codec === decoder }
                }
            }
        }
    }

    @Suppress("TooGenericExceptionCaught")
    private inner class VideoDecoderPipeline(
        private val kind: VideoCodecKind,
        private val codecFacts: AribCodecFacts,
        private val outputSurface: Surface,
        override val generation: Long,
        private val errorSink: (PlaybackUnavailableReason, String) -> Unit,
    ) : DecoderPipeline() {
        // Codecが貸し出した出力indexだけを保持する。payload複製や独自の枠数制限は設けない。
        private val pendingOutputs = java.util.ArrayDeque<PendingVideoOutput>()

        private val renderSubmissions = mutableListOf<RenderSubmission>()
        private val renderStopping = AtomicBoolean(false)

        fun stopRenderSubmissions(sync: MediaSync?) {
            stopInputSubmissions()
            renderStopping.set(true)
            // 実行中の呼出しだけを起こす。完了まで再生を維持し、検査直後のnative進入もpauseへ競合させない。
            if (sync != null && (hasPendingInputSubmission() || renderSubmissions.any { !it.completed.isDone })) {
                resourceCleanup.releaseOwned("MediaSync flush", sync) { sync.flush() }
            }
            awaitRenderSubmissionsBeforeMediaSyncRelease()
            awaitInputSubmissionBeforeMediaSyncRelease()
        }

        override fun flowSummary(): String =
            "${super.flowSummary()} pendingVideoOutputs=${pendingOutputs.size} " +
                "renderSubmissions=${renderSubmissions.size} " +
                "nativeRenderPending=${renderSubmissions.count { !it.completed.isDone }}"

        // Codec2は無効なSurfaceでUNKNOWN_ERRORの通知を先に送る。進行中の描画の結果と合わせて判定する。
        fun deferObsoleteSurfaceCallback(error: MediaCodec.CodecException): Boolean {
            if (error.errorCode != CODEC_UNKNOWN_ERROR || error.isRecoverable || error.isTransient) return false
            val submission =
                renderSubmissions.firstOrNull {
                    !it.completed.isDone || isObsoleteSurface(it.completed.getNow(null))
                }
            submission?.deferredFatal = error
            return submission != null
        }

        private fun isObsoleteSurface(error: RuntimeException?): Boolean =
            error is MediaCodec.CodecException && error.errorCode == CODEC_RENDER_NO_INIT

        // 完了と失敗の処理はplayback owner上で行い、native render threadでは状態を変更しない。
        private fun consumeRenderSubmission(
            submission: RenderSubmission,
            stopping: Boolean,
        ) {
            if (!renderSubmissions.remove(submission)) return
            val failure = submission.completed.getNow(null)
            if (failure != null) {
                Log.w(LogTags.TIS, "native映像bufferの返却に失敗しました index=${submission.index}", failure)
            }
            val obsoleteSurface = isObsoleteSurface(failure)

            if (!stopping && generation == playbackGeneration && codec === submission.codec) {
                val codecFailure = failure as? MediaCodec.CodecException
                when {
                    codecFailure?.errorCode == MediaCodec.CodecException.ERROR_RECLAIMED -> {
                        onDecoderFailure(codecFailure)
                    }

                    obsoleteSurface -> {
                        // MediaCodecはNO_INITを返す前に出力indexの所有を手放している。
                        val codecError = failure as MediaCodec.CodecException
                        failPlayback(
                            generation,
                            PlaybackUnavailableReason.VIDEO_OUTPUT_RENDER_FAILED,
                            codecError.diagnosticInfo,
                        )
                    }

                    // 描画経路とは独立したfatal通知を維持する。
                    else -> {
                        (submission.deferredFatal ?: failure)?.let(::onDecoderFailure)
                    }
                }
            }
        }

        @Suppress("ThrowsCount")
        fun awaitRenderSubmissionsBeforeMediaSyncRelease() {
            for (submission in renderSubmissions.toList()) {
                try {
                    // playback制御の待機期限には、既存ownerの生存性期限を使用する。
                    submission.completed.get(PLAYBACK_CONTROL_WAIT_MS, java.util.concurrent.TimeUnit.MILLISECONDS)
                } catch (error: java.util.concurrent.TimeoutException) {
                    throw IllegalStateException("native映像出力が停止期限までに返却されません index=${submission.index}", error)
                } catch (error: InterruptedException) {
                    Thread.currentThread().interrupt()
                    throw IllegalStateException("native映像出力の回収待機が中断されました index=${submission.index}", error)
                } catch (error: java.util.concurrent.ExecutionException) {
                    throw IllegalStateException("native映像出力の回収に失敗しました index=${submission.index}", error)
                }
                consumeRenderSubmission(submission, stopping = true)
            }
        }

        fun renderPendingOutputs() {
            if (!mediaSyncStarted || generation != playbackGeneration) return
            while (pendingOutputs.isNotEmpty()) {
                val decoder = codec ?: return
                val output = pendingOutputs.removeFirst()
                completeCurrentDecoderOutputAction(::onDecoderFailure) {
                    renderOutput(decoder, output.index, output.presentationTimeUs)
                }
            }
        }

        override fun close() {
            stopRenderSubmissions(mediaSync)
            // 未描画の出力bufferも既存Codecのstop/releaseで回収する。
            pendingOutputs.clear()
            super.close()
        }

        override val budget = PlaybackBudget.forVideo(kind)
        override val configurationProbeKind =
            when (kind) {
                VideoCodecKind.MPEG2 -> CodecHeaderProbe.Kind.MPEG2_VIDEO
                VideoCodecKind.AVC -> CodecHeaderProbe.Kind.AVC
                VideoCodecKind.HEVC -> CodecHeaderProbe.Kind.HEVC
            }

        override fun codecMime(): String = kind.mime

        override fun decoderOutputSurface(): Surface = outputSurface

        override fun onDecoderPrepared(codec: MediaCodec) {
            codec.setOnFrameRenderedListener(
                { callbackCodec, presentationTimeUs, renderedNanoTime ->
                    // 中間SurfaceのCCodec通知時刻はPTSの場合がある。armと同じ単調時計で受信を記録する。
                    val receivedAtNanoTime = System.nanoTime()
                    if (Log.isLoggable(LogTags.TIS, Log.DEBUG)) {
                        Log.d(
                            LogTags.TIS,
                            "PLAYBACK_CODEC_FRAME sessionId=$sessionId generation=$generation " +
                                "ptsUs=$presentationTimeUs callbackTimeNs=$renderedNanoTime " +
                                "receivedNs=$receivedAtNanoTime",
                        )
                    }
                    enqueuePlaybackAction {
                        if (generation != playbackGeneration ||
                            this@VideoDecoderPipeline.codec !== callbackCodec
                        ) {
                            return@enqueuePlaybackAction
                        }
                        dataPathProgress.record(PlaybackDataPathProgress.Stage.FRAME_RENDERED, false)
                        // stockでは入力進捗を近似根拠にする。最終出力の成功や継続とは扱わない。
                        commitCompatibilityVideoAvailability(generation, receivedAtNanoTime)
                    }
                },
                codecCallbackHandler,
            )
        }

        override fun formatFromBufferedHeader(candidate: CodecHeaderProbe.Candidate): MediaFormat? {
            val format =
                when (candidate) {
                    is CodecHeaderProbe.Candidate.Hevc -> {
                        if (candidate.startsInput) EsHeaderParser.hevcVideoFormat(candidate.config) else null
                    }

                    is CodecHeaderProbe.Candidate.Header -> {
                        when (kind) {
                            VideoCodecKind.MPEG2 -> EsHeaderParser.mpeg2VideoFormat(candidate.bytes)
                            VideoCodecKind.AVC -> EsHeaderParser.avcVideoFormat(candidate.bytes, codecFacts)
                            VideoCodecKind.HEVC -> null
                        }
                    }
                } ?: return null
            val aspect =
                (candidate as? CodecHeaderProbe.Candidate.Header)?.let {
                    EsHeaderParser.displayAspectRatio(kind, it.bytes)
                }
            onVideoFormatDiscovered(
                generation,
                VideoFormatInfo(
                    kind.streamType,
                    kind.mime,
                    getIntegerOrDefault(format, MediaFormat.KEY_WIDTH, 0),
                    getIntegerOrDefault(format, MediaFormat.KEY_HEIGHT, 0),
                    aspect,
                ),
            )
            return format
        }

        override fun onOutputFormatChanged(format: MediaFormat) {
            decodedVideoFormatInfo(kind, format)?.let { onVideoFormatDiscovered(generation, it) }
        }

        // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
        @Suppress("MaxLineLength")
        override fun onDecoderFailure(error: RuntimeException) {
            if (error is MediaCodec.CodecException) {
                markCodecReclaimed(error)
                handleCodecError(error, generation, isAudio = false)
                return
            }
            errorSink(
                if (error is UnsupportedCodecFormat) {
                    PlaybackUnavailableReason.UNSUPPORTED_VIDEO_STREAM
                } else {
                    PlaybackUnavailableReason.VIDEO_CODEC_ERROR
                },
                error.message.orEmpty(),
            )
        }

        override fun onBackpressureDeadline(detail: String) {
            errorSink(PlaybackUnavailableReason.VIDEO_CODEC_ERROR, "DECODER_BACKPRESSURE_TIMEOUT $detail")
        }

        // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
        @Suppress("MagicNumber")
        override fun onOutput(
            codec: MediaCodec,
            index: Int,
            info: MediaCodec.BufferInfo,
        ) {
            if (info.size <= 0) {
                releaseCurrentDecoderOutput { codec.releaseOutputBuffer(index, false) }
                return
            }
            if (!outputSurface.isValid) {
                releaseCurrentDecoderOutput { codec.releaseOutputBuffer(index, false) }
                errorSink(PlaybackUnavailableReason.SURFACE_NOT_SET, "video output Surface が無効です")
                return
            }
            if (mediaSyncStarted) {
                renderOutput(codec, index, info.presentationTimeUs)
            } else {
                // rate 0のMediaSyncへ同期renderすると、同じowner上の音声準備・再生開始・停止を妨げる。
                pendingOutputs.addLast(PendingVideoOutput(index, info.presentationTimeUs))
            }
        }

        @Suppress("MagicNumber", "TooGenericExceptionCaught")
        private fun renderOutput(
            codec: MediaCodec,
            index: Int,
            presentationTimeUs: Long,
        ) {
            if (Log.isLoggable(LogTags.TIS, Log.DEBUG)) {
                Log.d(
                    LogTags.TIS,
                    "PLAYBACK_VIDEO_SUBMIT sessionId=$sessionId generation=$generation " +
                        "index=$index ptsUs=$presentationTimeUs",
                )
            }
            val sync = mediaSync
            val submission =
                RenderSubmission(codec, index, java.util.concurrent.CompletableFuture())
            renderSubmissions += submission
            val posted =
                videoRenderHandler.post {
                    if (sync != null) blockedVideoOutputSync.set(sync)
                    val failure =
                        try {
                            if (!hasReclaimedCodec()) {
                                if (renderStopping.get()) {
                                    codec.releaseOutputBuffer(index, false)
                                } else {
                                    codec.releaseOutputBuffer(index, presentationTimeUs * 1_000L)
                                }
                            }
                            null
                        } catch (error: RuntimeException) {
                            markCodecReclaimed(error)
                            error
                        } finally {
                            if (sync != null) blockedVideoOutputSync.compareAndSet(sync, null)
                        }
                    submission.completed.complete(failure)
                    enqueuePlaybackAction {
                        consumeRenderSubmission(submission, stopping = false)
                        if (Log.isLoggable(LogTags.TIS, Log.DEBUG)) {
                            Log.d(
                                LogTags.TIS,
                                "PLAYBACK_VIDEO_RETURN sessionId=$sessionId generation=$generation " +
                                    "index=$index ptsUs=$presentationTimeUs",
                            )
                        }
                    }
                }
            if (!posted) {
                renderSubmissions.remove(submission)
                onDecoderFailure(IllegalStateException("native映像出力workerへ配送できません"))
            }
        }
    }

    // 独立した既存入力を明示し、引数数だけを理由に別の状態保持型を導入しない。
    // 同じ状態・境界を扱う操作群を一つの所有者に保つ。
    @Suppress("LongParameterList", "TooManyFunctions")
    private inner class AudioDecoderPipeline(
        private val kind: AudioCodecKind,
        private var stream: AribElementaryStream,
        var channelConfiguration: String?,
        dualMono: Boolean?,
        initialDualMonoPresentation: DualMonoPresentation,
        initialVolume: Float,
        override val generation: Long,
        private val errorSink: (PlaybackUnavailableReason, String) -> Unit,
    ) : DecoderPipeline() {
        private var volume: Float = initialVolume
        private var dualMonoPresentation: DualMonoPresentation = initialDualMonoPresentation
        private var eitDualMono: Boolean? = dualMono
        private var receivedAacPresentation: AacInputPresentation? = null
        private var verifiedAacInputConfiguration: AribAacConfiguration? = null
        private var aacInputCurrent: (() -> Boolean)? = null
        private var independentStereo = false

        // 経路再生成の保留入力は、構成候補の失効後も最終ASCと照合する。
        var retainUndeterminedStartupAac = false

        private var startupAacConfiguration: AribAacConfiguration? = null
        private var startupSubmittedAacAsc: ByteArray? = null
        private var configuredAacConfiguration: AribAacConfiguration? = null
        private val configuredAacAsc get() = configuredAacConfiguration?.audioSpecificConfig
        private var submittedAacAsc: ByteArray? = null
        private var pendingAacWithdrawal = false

        // 破損AUで高速照合を止めても、同じESで確認済みの設定は再生成候補にできる。
        private var confirmedAacForOutputRestart = false
        private var configuredAacMatchesInput = false
            set(value) {
                field = value
                if (value) confirmedAacForOutputRestart = true
            }
        private var signaledAacContradicted = false
        private var configuredFrontPair: AacFrontPairDto? = null
        private var configuredFrontPairNeedsRetry = false
        private var appliedPresentation: DualMonoPresentation? = null
        private var selectable = false

        fun setStartupAac(
            startup: AribAacConfiguration?,
            submitted: ByteArray?,
        ) {
            startupAacConfiguration = startup
            startupSubmittedAacAsc = submitted.takeIf { startup != null }
        }

        @Suppress("ReturnCount")
        fun aacConfigurationForRestart(sameInput: Boolean = true): AribAacConfiguration? {
            if (aacInputCurrent?.invoke() != true) return null
            if (stream.codecFacts.audioConfigHex != null) return configuredAacConfiguration.takeIf { sameInput }
            if (!sameInput) return configuredAacConfiguration.takeIf { configuredAacMatchesInput }

            // 旧Filterで確認した構成を候補にし、新Filterでの照合までは確定しない。
            if (!pendingAacWithdrawal) return configuredAacConfiguration.takeIf { confirmedAacForOutputRestart }
            val observed = verifiedAacInputConfiguration ?: return null
            val configured = configuredAacAsc ?: return null
            val inBand = observed.audioSpecificConfig
            val same = matchWithdrawnAacConfiguration(configured, inBand) ?: return null
            return if (same) configuredAacConfiguration else observed
        }

        // 外部拡張を失う場合は帯域内候補そのものを使う。係数合成は同じ設定を再利用するときだけ行う。
        fun submittedAscForRestart(startup: AribAacConfiguration?): ByteArray? {
            if (startup == null || startup !== configuredAacConfiguration) return null
            return submittedAacAsc
        }

        fun aacProgramConfigurationForRestart(): AribAacConfiguration? =
            verifiedAacInputConfiguration?.takeIf { aacInputCurrent?.invoke() == true }

        // ASCの指定解除は、同じ入力で構成を確認した場合だけ引き継ぐ。
        @Suppress("ReturnCount")
        fun matchesConfiguredAac(
            asc: String?,
            sameInput: Boolean = true,
        ): Boolean? {
            val configured = configuredAacAsc?.takeIf { hasConfiguredCodec() } ?: return false
            val currentInput = sameInput && aacInputCurrent?.invoke() == true
            val submitted = submittedAacAsc.takeIf { currentInput }
            return try {
                if (asc == null) {
                    // 撤回されたPMTは係数を指定しない。未投入のPCEは既存の投入順で反映する。
                    val verified = verifiedAacInputConfiguration?.takeIf { currentInput } ?: return false
                    matchWithdrawnAacConfiguration(configured, verified.audioSpecificConfig)
                } else {
                    val requested = NativeAribSiParser.signaledAacAsc(asc)
                    NativeAribSiParser.sameEffectiveAacDecoderConfiguration(configured, submitted, requested)
                }
            } catch (_: IllegalArgumentException) {
                false
            } catch (error: NativeSiException) {
                logAacPresentationFailure(error)
                false
            }
        }

        private fun matchWithdrawnAacConfiguration(
            configured: ByteArray,
            verified: ByteArray,
        ): Boolean? =
            try {
                sameInBandAacConfiguration(configured, verified)
            } catch (error: NativeSiException) {
                logAacPresentationFailure(error)
                null
            }

        // 次の投入機会で再照合し、結果が確定するまで既存キューを消費しない。
        @Suppress("ReturnCount")
        fun resolvePendingAacWithdrawal(): Boolean {
            if (!pendingAacWithdrawal) return true
            val configured = configuredAacAsc ?: return false
            if (aacInputCurrent?.invoke() != true) return false
            val format = verifiedAacInputConfiguration ?: return false
            val verified = format.audioSpecificConfig
            val matches = matchWithdrawnAacConfiguration(configured, verified) ?: return false
            configuredAacMatchesInput = matches
            if (matches) {
                completeAacWithdrawal()
            } else {
                pendingAacWithdrawal = false
                restartAfterUnsignaledAacMismatch(format)
            }
            return matches
        }

        // 新PIDの照合根拠にはPMTを使う。旧PIDのPCEはCodecに適用済みの係数の確認に限る。
        fun canReuseAacOnNewInput(): Boolean {
            val configured = configuredAacAsc ?: return true
            val signaled = stream.codecFacts.audioConfigHex
            val submitted = submittedAacAsc
            return when {
                signaled != null -> {
                    matchesConfiguredAac(signaled) == true
                }

                submitted == null -> {
                    true
                }

                else -> {
                    try {
                        NativeAribSiParser.sameEffectiveAacDecoderConfiguration(configured, submitted, configured)
                    } catch (error: NativeSiException) {
                        logAacPresentationFailure(error)
                        false
                    }
                }
            }
        }

        fun onAacInputQueued(verified: AribAacConfiguration?) {
            // 受信しただけのPCEを、Codecに適用済みの構成として扱わない。
            val asc = verified?.audioSpecificConfig ?: return
            submittedAacAsc = asc.takeUnless { it.contentEquals(configuredAacAsc) }
        }

        fun updateAacSignaling(
            stream: AribElementaryStream,
            sameInput: Boolean,
            withdrawalPending: Boolean = false,
        ) {
            val unsignaledCurrentInput = sameInput && stream.codecFacts.audioConfigHex == null
            pendingAacWithdrawal = unsignaledCurrentInput && (pendingAacWithdrawal || withdrawalPending)
            configuredAacMatchesInput =
                unsignaledCurrentInput && !pendingAacWithdrawal &&
                (this.stream.codecFacts.audioConfigHex != null || configuredAacMatchesInput)
            this.stream = stream
        }

        fun invalidateAudioInput() {
            setStartupAac(null, null)
            aacInputCurrent = null
            submittedAacAsc = null
            pendingAacWithdrawal = false
            confirmedAacForOutputRestart = false
            signaledAacContradicted = false
            invalidateAacInputConfiguration()
            clearReceivedAacPresentation()
            reconcilePresentation()
            onAudioPresentationChanged(generation)
        }

        private fun invalidateAacInputConfiguration() {
            configuredAacMatchesInput = false
            // 破損・未判定だけでは撤回待ちの構成は否定されない。
            if (!pendingAacWithdrawal) verifiedAacInputConfiguration = null
        }

        private fun clearReceivedAacPresentation() {
            receivedAacPresentation = null
        }

        fun hasAppliedPresentation(): Boolean = appliedPresentation != null

        // EIT=falseでも後着EITで旧PCMへ主副モードを適用し得るため、前方2 SCEの旧出力を先に回収する。
        fun mayChangePresentationOnPidSwitch(): Boolean =
            hasAppliedPresentation() || configuredFrontPair != null || configuredFrontPairNeedsRetry

        fun changePresentationInput(
            eit: Boolean?,
            requested: DualMonoPresentation,
            requirePresentation: Boolean,
        ): Boolean {
            val previousEit = eitDualMono
            val previousPresentation = dualMonoPresentation
            eitDualMono = eit
            dualMonoPresentation = requested
            reconcilePresentation()
            val applied =
                if (appliedPresentation == null) {
                    !requirePresentation
                } else {
                    selectable && appliedPresentation == requested
                }
            if (!applied && generation == playbackGeneration) {
                eitDualMono = previousEit
                dualMonoPresentation = previousPresentation
                reconcilePresentation()
            }
            return applied
        }

        // ADTSの固定ヘッダ長と13ビットのフレーム長に収まる現入力だけを検査する。
        @Suppress("ReturnCount")
        fun allowsInput(
            sample: MediaSample,
            current: () -> Boolean,
            onStartupAac: (ByteArray) -> Unit,
        ): Boolean {
            if (kind != AudioCodecKind.AAC_ADTS) return true
            if (sample.size !in Long.SIZE_BYTES..MAX_ADTS_EVENT_BYTES) {
                onSampleRejected("AAC_ADTS_INVALID_EVENT_SIZE size=${sample.size}")
                return false
            }
            val mapped = mapAacSample(sample) ?: return true
            if (canKeepAacConfiguration(mapped, sample, current)) return true
            val bytes = copyAacSample(mapped) ?: return true
            val starting = !hasConfiguredCodec()
            return observeAac(sample, bytes, current).also { accepted ->
                if (accepted && sample.verifiedAacConfiguration != null) sample.verifiedAacInputCurrent = current
                if (accepted && starting) onStartupAac(bytes)
            }
        }

        @Suppress("ReturnCount")
        private fun mapAacSample(sample: MediaSample): ByteBuffer? {
            val mapped = runCatching { sample.block.map().duplicate() }.getOrNull() ?: return null
            if (sample.offset > mapped.limit() - sample.size) return null
            mapped.position(sample.offset)
            mapped.limit(sample.offset + sample.size)
            return mapped
        }

        private fun copyAacSample(mapped: ByteBuffer): ByteArray? =
            runCatching { ByteArray(mapped.remaining()).also { mapped.get(it) } }.getOrNull()

        private fun observeAac(
            sample: MediaSample,
            bytes: ByteArray,
            current: () -> Boolean,
        ): Boolean {
            aacInputCurrent = current
            return try {
                val value = NativeAribSiParser.adtsPresentation(bytes)
                if (current()) {
                    if (!hasConfiguredCodec()) sample.startupAacLayout = value
                    when {
                        value.status == AacProbeStatusDto.Ready -> {
                            observeReadyAac(sample, bytes, value, current)
                        }

                        value.status == AacProbeStatusDto.Invalid && value.configuration != null -> {
                            val accepted = admitDisprovedAac(sample, bytes)
                            val mismatch = rejectSignaledHeaderMismatch(bytes)
                            accepted && !mismatch
                        }

                        else -> {
                            !rejectSignaledHeaderMismatch(bytes)
                        }
                    }
                } else {
                    true
                }
            } catch (error: NativeSiException) {
                if (current()) {
                    reportAacPresentationFailure(error)
                    val accepted = recoverAacConfiguration(sample, bytes, current)
                    accepted && !rejectSignaledHeaderMismatch(bytes)
                } else {
                    true
                }
            }
        }

        private fun admitDisprovedAac(
            sample: MediaSample,
            frame: ByteArray,
        ): Boolean {
            if (hasConfiguredCodec()) {
                rejectDisprovedAac(frame)
                return false
            }
            invalidateMismatchedStartupAsc(frame)
            // 完全ヘッダとPMTの矛盾は、起動所有者に渡して構成エラーとして通知する。
            sample.aacConfigurationError =
                stream.codecFacts.audioConfigHex?.let { asc ->
                    signaledStartupHeaderError(frame, asc, sample.startupAacLayout, useConfigurationProbe = true)
                }
            return sample.aacConfigurationError != null
        }

        private fun observeReadyAac(
            sample: MediaSample,
            bytes: ByteArray,
            value: AacFramePresentationDto,
            current: () -> Boolean,
        ): Boolean {
            val previous = verifiedAacInputConfiguration
            val accepted = updateAacPresentation(sample, bytes, value, current)
            if (accepted && verifiedAacInputConfiguration !== previous) {
                sample.verifiedAacConfiguration = verifiedAacInputConfiguration
            }
            return accepted
        }

        // 外部ASCのない起動中は、構成を採用できないイベントを返却する。
        private fun allowsRejectedAac(bytes: ByteArray): Boolean {
            val rejected = !hasConfiguredCodec() && stream.codecFacts.audioConfigHex == null
            if (rejected) invalidateMismatchedStartupAsc(bytes)
            return !rejected
        }

        private fun invalidateMismatchedStartupAsc(bytes: ByteArray) {
            if (hasAacHeaderMismatch(bytes, startupAacConfiguration?.audioSpecificConfig)) setStartupAac(null, null)
        }

        @Suppress("MagicNumber", "ReturnCount")
        private fun canKeepAacConfiguration(
            mapped: ByteBuffer,
            sample: MediaSample,
            current: () -> Boolean,
        ): Boolean {
            val observed = receivedAacPresentation ?: return false
            val configuration = observed.configuration ?: return false
            if (!observed.fixedAdtsConfiguration) return false
            if (configuredAacAsc == null || !hasConfiguredCodec()) return false
            if (stream.codecFacts.audioConfigHex != null && !configuredAacMatchesInput) return false
            if (aacInputCurrent?.invoke() != true || !current()) return false
            val protectedPayloadStart = if (sample.size >= 10) mapped.get(sample.offset + 9).toInt() and 0xff else 0
            return NativeAribSiParser.matchesConfirmedAdts(
                mapped.getLong(sample.offset),
                protectedPayloadStart,
                sample.size,
                configuration,
            )
        }

        private fun reportAacPresentationFailure(error: NativeSiException) {
            logAacPresentationFailure(error)
            invalidateAacPresentation()
        }

        private fun invalidateAacPresentation() {
            clearReceivedAacPresentation()
            reconcilePresentation()
            onAudioPresentationChanged(generation)
        }

        private fun logAacPresentationFailure(error: NativeSiException) {
            Log.w(
                LogTags.TIS,
                "PLAYBACK_AAC_PRESENTATION_FAILED sessionId=$sessionId generation=$generation reason=${error.reason}",
                error,
            )
        }

        // 主副の判定に失敗しても、同じ完全フレームの固定ヘッダまたは照合済みPCEから構成を取得する。
        @Suppress("ReturnCount")
        private fun recoverAacConfiguration(
            sample: MediaSample,
            bytes: ByteArray,
            current: () -> Boolean,
        ): Boolean {
            val configured = configuredAacAsc.takeIf { stream.codecFacts.audioConfigHex == null }
            try {
                val configuration =
                    NativeAribSiParser.probeAacConfiguration(
                        bytes,
                        null,
                        requireVerifiedPce = true,
                    )
                if (!current()) return true
                if (configuration == null) return checkAacConfigurationWithoutFormat(bytes, configured)
                verifiedAacInputConfiguration = configuration
                sample.verifiedAacConfiguration = configuration
                if (configured != null) restartForDetectedAacConfiguration(configuration, configured)
                val signaled = configuredAacAsc.takeIf { stream.codecFacts.audioConfigHex != null }
                if (signaled != null) {
                    val mismatch =
                        confirmedCoreMismatch(configuration.audioSpecificConfig, signaled)
                            ?: matchesInheritedAacConfiguration(bytes, signaled)?.not()
                    updateSignaledAacCompatibility(mismatch)
                    return mismatch != true
                }
            } catch (error: IllegalArgumentException) {
                if (current()) return rejectRecoveredAac(sample, bytes, configured, error)
            } catch (error: NativeSiException) {
                logAacPresentationFailure(error)
                if (current()) return checkAacConfigurationWithoutFormat(bytes, configured)
            }
            return true
        }

        private fun rejectRecoveredAac(
            sample: MediaSample,
            bytes: ByteArray,
            configured: ByteArray?,
            error: IllegalArgumentException,
        ): Boolean {
            val running = hasConfiguredCodec()
            if (!running) {
                val signaledError = preferSignaledAacError(bytes, error, sample.startupAacLayout)
                sample.aacConfigurationError = signaledError ?: sample.aacConfigurationError
            }
            if (running && error is AacConfigurationProbeException && error.disproved) {
                rejectDisprovedAac(bytes)
                return false
            }
            invalidateAacInputConfiguration()
            retireAacOnHeaderMismatch(bytes, configured)
            return allowsRejectedAac(bytes)
        }

        private fun preferSignaledAacError(
            frame: ByteArray,
            error: IllegalArgumentException,
            observed: AacFramePresentationDto? = null,
        ): IllegalArgumentException? {
            val asc = stream.codecFacts.audioConfigHex ?: return error
            val corruptEvent = (error as? AacConfigurationProbeException)?.takeIf { it.disproved }
            return try {
                NativeAribSiParser.probeAacConfiguration(frame, asc)?.let { corruptEvent }
            } catch (signaled: IllegalArgumentException) {
                signaled
            } catch (failure: NativeSiException) {
                logAacPresentationFailure(failure)
                signaledStartupHeaderError(frame, asc, observed) ?: corruptEvent
            }
        }

        private fun signaledStartupHeaderError(
            frame: ByteArray,
            asc: String,
            observed: AacFramePresentationDto? = null,
            useConfigurationProbe: Boolean = false,
        ): IllegalArgumentException? =
            try {
                if (NativeAribSiParser.signaledAacHeaderMismatch(frame, asc)) {
                    signaledHeaderMismatchError()
                } else {
                    null
                }
            } catch (invalid: IllegalArgumentException) {
                invalid
            } catch (failure: NativeSiException) {
                logAacPresentationFailure(failure)
                val confirmed = if (useConfigurationProbe) confirmSignaledStartupError(frame, asc) else null
                confirmed ?: observedSignaledHeaderError(asc, observed ?: observeStartupHeader(frame))
            }

        private fun signaledHeaderMismatchError(): AacConfigurationProbeException =
            AacConfigurationProbeException(
                "AudioSpecificConfigとADTSが不一致です",
                disproved = false,
            )

        private fun observedSignaledHeaderError(
            asc: String,
            observed: AacFramePresentationDto?,
        ): IllegalArgumentException? {
            if (observed?.configuration?.profile != ADTS_LC_PROFILE) return null
            return try {
                if (NativeAribSiParser.observedAacHeaderMismatch(observed, asc)) signaledHeaderMismatchError() else null
            } catch (invalid: IllegalArgumentException) {
                invalid
            } catch (failure: NativeSiException) {
                logAacPresentationFailure(failure)
                null
            }
        }

        private fun confirmSignaledStartupError(
            frame: ByteArray,
            asc: String,
        ): IllegalArgumentException? =
            try {
                NativeAribSiParser.probeAacConfiguration(frame, asc)
                null
            } catch (error: AacConfigurationProbeException) {
                error.takeUnless { it.disproved }
            } catch (error: IllegalArgumentException) {
                error
            } catch (failure: NativeSiException) {
                logAacPresentationFailure(failure)
                null
            }

        private fun rejectDisprovedAac(frame: ByteArray) {
            invalidateAacInputConfiguration()
            val configured = configuredAacAsc.takeIf { stream.codecFacts.audioConfigHex == null }
            retireAacOnHeaderMismatch(frame, configured)
        }

        private fun retireAacOnHeaderMismatch(
            bytes: ByteArray,
            configured: ByteArray?,
        ) {
            // 先頭PCEを採用できなくても、完全なヘッダの不一致は確定できる。
            if (hasAacHeaderMismatch(bytes, configured)) {
                restartAfterUnsignaledAacMismatch(null)
            }
        }

        private fun rejectSignaledHeaderMismatch(frame: ByteArray): Boolean {
            val signaled = configuredAacAsc.takeIf { hasConfiguredCodec() && stream.codecFacts.audioConfigHex != null }
            val mismatch = hasAacHeaderMismatch(frame, signaled)
            if (mismatch) updateSignaledAacCompatibility(mismatch = true)
            return mismatch
        }

        private fun hasAacHeaderMismatch(
            frame: ByteArray,
            asc: ByteArray?,
        ): Boolean = asc != null && matchesInheritedAacConfiguration(frame, asc, headerOnly = true) == false

        private fun checkAacConfigurationWithoutFormat(
            bytes: ByteArray,
            configured: ByteArray?,
        ): Boolean {
            val activeAsc = configuredAacAsc
            val result = activeAsc?.let { inspectInheritedAacConfiguration(bytes, it) }
            if (result == AacConfigurationMatchDto.Corrupt) {
                rejectDisprovedAac(bytes)
                return false
            }
            val matches = result?.matches
            discardIncompatibleVerifiedAacConfiguration(activeAsc, matches) { verified ->
                matchesInheritedAacConfiguration(bytes, verified)
            }
            if (configured != null) recordUnsignaledAacMatch(matches)
            if (configured != null && matches == false) {
                restartAfterUnsignaledAacMismatch(null)
            }
            if (stream.codecFacts.audioConfigHex != null) updateSignaledAacCompatibility(matches?.not())
            return matches != false
        }

        private fun inBandAacConfiguration(
            bytes: ByteArray,
            observed: AacFramePresentationDto,
        ): AribAacConfiguration? {
            val facts = stream.codecFacts
            val inBandFacts = if (facts.audioConfigHex == null) facts else facts.copy(audioConfigHex = null)
            return readAacConfiguration(bytes, inBandFacts, observed, inferMissingLayout = false)
        }

        private fun AacFramePresentationDto?.requiresVerifiedPce(): Boolean =
            this?.hasProgramConfig == true && configuration?.channelConfiguration == 0

        // 未判定入力では再生成せず、設定済みASCとの構成不一致が確定した場合だけ作り直す。
        private fun updateAacPresentation(
            sample: MediaSample,
            bytes: ByteArray,
            value: AacFramePresentationDto,
            current: () -> Boolean,
        ): Boolean {
            val configuration = checkNotNull(value.configuration)
            val sameConfiguration =
                receivedAacPresentation?.configuration == configuration && aacInputCurrent?.invoke() == true
            val order = value.elementOrder ?: receivedAacPresentation?.elementOrder.takeIf { sameConfiguration }
            val checkInBand = shouldCheckAacConfiguration(sameConfiguration, value, order)
            val configurationChanged = checkInBand && updateInBandAacConfiguration(sample, bytes, value, current)
            val configured = hasConfiguredCodec()
            val disproved = (sample.aacConfigurationError as? AacConfigurationProbeException)?.disproved == true
            if (configured) sample.aacConfigurationError = null
            return when {
                disproved && configured -> {
                    false
                }

                signaledAacInputMismatch(bytes, value, configurationChanged, checkInBand) -> {
                    acceptAacPresentation(value, order, sameConfiguration)
                    false
                }

                configurationChanged -> {
                    !value.hasProgramConfig || allowsRejectedAac(bytes)
                }

                else -> {
                    acceptAacPresentation(value, order, sameConfiguration)
                    true
                }
            }
        }

        private fun acceptAacPresentation(
            observed: AacFramePresentationDto,
            order: Int?,
            sameConfiguration: Boolean,
        ) {
            val previous = receivedAacPresentation
            val fact = observed.dualMono ?: previous?.dualMono.takeIf { sameConfiguration }
            val pair = if (observed.dualMono == null && sameConfiguration) previous?.frontPair else observed.frontPair
            val samePresentation = sameConfiguration && previous?.dualMono == fact && previous?.frontPair == pair
            val recoveredFrontPair = retryConfiguredFrontPair(observed)
            if (!samePresentation || previous?.elementOrder != order ||
                previous?.fixedAdtsConfiguration != observed.fixedAdtsConfiguration
            ) {
                receivedAacPresentation =
                    AacInputPresentation(observed.configuration, order, fact, pair, observed.fixedAdtsConfiguration)
            }
            val presentationChanged = !samePresentation || recoveredFrontPair
            if (presentationChanged || !selectable) {
                reconcilePresentation()
                if (presentationChanged || selectable) {
                    onAudioPresentationChanged(generation)
                }
            }
        }

        private fun signaledAacInputMismatch(
            frame: ByteArray,
            observed: AacFramePresentationDto,
            configurationChanged: Boolean,
            checkInBand: Boolean,
        ): Boolean {
            val signaled =
                configuredAacAsc.takeIf { hasConfiguredCodec() && stream.codecFacts.audioConfigHex != null }
                    ?: return false
            val input =
                verifiedAacInputConfiguration
                    ?.takeIf { observed.hasProgramConfig && !configurationChanged }
                    ?.audioSpecificConfig
            val mismatch =
                input?.let { confirmedCoreMismatch(it, signaled) }
                    ?: observedAacMismatch(observed, signaled)?.takeIf { it || !observed.hasProgramConfig }
                    ?: matchesInheritedAacConfiguration(frame, signaled)?.not()
            if (!observed.hasProgramConfig) {
                discardIncompatibleVerifiedAacConfiguration(signaled, mismatch?.not()) { verified ->
                    if (checkInBand) {
                        observedAacMismatch(observed, verified)?.not()
                            ?: matchesInheritedAacConfiguration(frame, verified)
                    } else {
                        null
                    }
                }
            }
            val incompatible =
                if (observed.hasProgramConfig) mismatch else inheritedSignaledAacMismatch(signaled, mismatch)
            updateSignaledAacCompatibility(incompatible)
            return incompatible == true
        }

        // 要素のタグと順序だけでは、保存済みPCEの高さなどの配置を覆せない。
        private fun inheritedSignaledAacMismatch(
            signaled: ByteArray,
            mismatch: Boolean?,
        ): Boolean? {
            val verified = verifiedAacInputConfiguration ?: return mismatch
            return if (signaledAacContradicted && confirmedCoreMismatch(verified.audioSpecificConfig, signaled) == true) {
                true
            } else {
                mismatch
            }
        }

        private fun updateSignaledAacCompatibility(mismatch: Boolean?) {
            configuredAacMatchesInput = mismatch == false
            if (mismatch == null || signaledAacContradicted == mismatch) return
            signaledAacContradicted = mismatch
            reconcilePresentation()
            onAudioPresentationChanged(generation)
        }

        private fun retryConfiguredFrontPair(value: AacFramePresentationDto): Boolean =
            configuredFrontPairNeedsRetry && value.frontPair != null && updateConfiguredFrontPair()

        // 規格フィールドが同じ場合も、新しいPCE・要素順・切替先の未確認配置を照合する。
        private fun shouldCheckAacConfiguration(
            sameConfiguration: Boolean,
            observed: AacFramePresentationDto,
            elementOrder: Int?,
        ): Boolean =
            pendingAacWithdrawal || !sameConfiguration || observed.hasProgramConfig ||
                elementOrder != receivedAacPresentation?.elementOrder ||
                (observed.fixedAdtsConfiguration && verifiedAacInputConfiguration == null) ||
                (
                    observed.elementOrder == null &&
                        configuredAacAsc != null && observed.configuration?.channelConfiguration == 0
                )

        // PMT指定中も、固定構成とPCEの確認結果を指定解除に備えて保持する。
        @Suppress("ReturnCount")
        private fun updateInBandAacConfiguration(
            sample: MediaSample,
            frame: ByteArray,
            observed: AacFramePresentationDto,
            current: () -> Boolean,
        ): Boolean {
            if (audioDecoder !== this) return false
            val facts = stream.codecFacts
            val configured = configuredAacAsc.takeIf { facts.audioConfigHex == null }
            val canVerifyFormat = observed.hasProgramConfig || observed.fixedAdtsConfiguration
            if (configured == null && !canVerifyFormat) {
                if (facts.audioConfigHex == null) {
                    discardIncompatibleVerifiedAacConfiguration(null, null) { observedAacMismatch(observed, it)?.not() }
                }
                return false
            }
            val format =
                try {
                    inBandAacConfiguration(frame, observed)
                } catch (error: UnsupportedCodecFormat) {
                    return handleInBandAacFailure(sample, frame, configured, error, current())
                }
            if (!current()) return false
            if (canVerifyFormat) {
                if (format == null) {
                    // 構成を確認できなかった観測を、継続照合の基準にしない。
                    invalidateAacInputConfiguration()
                    invalidateAacPresentation()
                    retireAacOnHeaderMismatch(frame, configured)
                    return true
                }
                verifiedAacInputConfiguration = format
            }
            return when {
                configured == null -> false
                format == null -> checkUnsignaledAacConfiguration(frame, observed, current, configured)
                else -> restartForDetectedAacConfiguration(format, configured)
            }
        }

        private fun handleInBandAacFailure(
            sample: MediaSample,
            frame: ByteArray,
            configured: ByteArray?,
            error: UnsupportedCodecFormat,
            current: Boolean,
        ): Boolean {
            if (!current) return false
            val cause = error.cause as? IllegalArgumentException
            val running = hasConfiguredCodec()
            val failure = cause?.let { if (running) it else preferSignaledAacError(frame, it) }
            val disproved = failure is AacConfigurationProbeException && failure.disproved
            if (failure != null && (!running || disproved)) sample.aacConfigurationError = failure
            if (disproved) {
                rejectDisprovedAac(frame)
            } else {
                invalidateAacInputConfiguration()
                invalidateAacPresentation()
                retireAacOnHeaderMismatch(frame, configured)
            }
            return !disproved
        }

        private fun discardIncompatibleVerifiedAacConfiguration(
            comparedAsc: ByteArray?,
            comparedMatch: Boolean?,
            compare: (ByteArray) -> Boolean?,
        ): AribAacConfiguration? {
            val verified = verifiedAacInputConfiguration ?: return null
            val verifiedAsc = verified.audioSpecificConfig
            val matches = if (verifiedAsc.contentEquals(comparedAsc)) comparedMatch else compare(verifiedAsc)
            if (matches == false) verifiedAacInputConfiguration = null
            return verified.takeIf { matches == true }
        }

        private fun sameInBandAacConfiguration(
            first: ByteArray,
            second: ByteArray,
        ): Boolean =
            first.contentEquals(second) ||
                NativeAribSiParser.sameAacDecoderConfiguration(first, second, inBandPce = true)

        private fun recordUnsignaledAacMatch(matches: Boolean?) {
            if (matches != null) configuredAacMatchesInput = matches
            if (matches == true) {
                val contradicted = signaledAacContradicted
                signaledAacContradicted = false
                if (verifiedAacInputConfiguration == null && pendingAacWithdrawal) {
                    completeAacWithdrawal()
                } else if (contradicted) {
                    reconcilePresentation()
                    onAudioPresentationChanged(generation)
                }
            }
        }

        private fun completeAacWithdrawal() {
            if (!pendingAacWithdrawal) return
            pendingAacWithdrawal = false
            signaledAacContradicted = false
            reconcilePresentation()
            onAudioPresentationChanged(generation)
        }

        private fun restartForDetectedAacConfiguration(
            format: AribAacConfiguration,
            configured: ByteArray,
        ): Boolean {
            val asc = format.audioSpecificConfig
            val changed = !sameInBandAacConfiguration(configured, asc)
            configuredAacMatchesInput = !changed
            if (!changed) {
                if (pendingAacWithdrawal) completeAacWithdrawal() else recordUnsignaledAacMatch(true)
            }
            return changed && restartPlaybackWithAacConfiguration(generation, format)
        }

        // 不一致が確定したら、配置を合成できなくても旧Codecへの投入を止める。
        @Suppress("ReturnCount")
        private fun checkUnsignaledAacConfiguration(
            frame: ByteArray,
            observed: AacFramePresentationDto,
            current: () -> Boolean,
            configured: ByteArray,
        ): Boolean {
            val matches =
                observedAacMismatch(observed, configured)?.not() ?: matchesInheritedAacConfiguration(frame, configured)
            val compatible =
                discardIncompatibleVerifiedAacConfiguration(configured, matches) { verified ->
                    observedAacMismatch(observed, verified)?.not() ?: matchesInheritedAacConfiguration(frame, verified)
                }
            recordUnsignaledAacMatch(matches)
            if (matches != false) return false
            val replacement =
                compatible?.takeIf { pendingAacWithdrawal }
                    ?: observed.takeIf { it.elementOrder != null }?.let { inferUnsignaledAacConfiguration(frame, it) }
            if (!current()) return false
            restartAfterUnsignaledAacMismatch(replacement)
            return true
        }

        private fun inferUnsignaledAacConfiguration(
            frame: ByteArray,
            observed: AacFramePresentationDto?,
        ): AribAacConfiguration? =
            try {
                readAacConfiguration(frame, stream.codecFacts, observed, inferMissingLayout = true)
            } catch (_: UnsupportedCodecFormat) {
                null
            } catch (error: NativeSiException) {
                logAacPresentationFailure(error)
                null
            }

        private fun restartAfterUnsignaledAacMismatch(startup: AribAacConfiguration?) {
            configuredAacMatchesInput = false
            if (!restartPlaybackWithAacConfiguration(generation, startup)) {
                stopAfterCompressedInputLoss(generation, "AAC_CONFIGURATION_MISMATCH")
            }
        }

        fun updateEitPresentation(eit: Boolean?) {
            eitDualMono = eit
            reconcilePresentation()
        }

        fun publishRefreshedAudioPresentation(
            eit: Boolean?,
            signalingChanged: Boolean,
        ) {
            val eitChanged = eitDualMono != eit
            if (eitChanged || (signalingChanged && !pendingAacWithdrawal)) updateEitPresentation(eit)
            // 構成を照合できず解除した選択も、同じ再生世代で再評価する。
            if (!pendingAacWithdrawal && (signalingChanged || eitChanged)) {
                onAudioPresentationChanged(generation)
            }
        }

        fun presentationOutput(pid: TsPid): AudioPresentationOutput? {
            val modeIsUnconfirmed = !selectable && appliedPresentation != null
            if (audioTrack == null || pendingAacWithdrawal || modeIsUnconfirmed) return null
            return AudioPresentationOutput(pid, selectable, appliedPresentation)
        }

        private fun reconcilePresentation() {
            if (audioTrack == null) return
            val received = receivedAacPresentation
            val fact = eitDualMono ?: received?.dualMono.takeIf { aacInputCurrent?.invoke() == true }
            val observedLayout = if (aacInputCurrent?.invoke() == true) received else null
            val matchesLayout =
                observedLayout?.dualMono?.let { it && observedLayout.frontPair == configuredFrontPair }
                    ?: (stream.codecFacts.audioConfigHex != null)
            val available =
                independentStereo && configuredFrontPair != null && matchesLayout &&
                    fact == true && !(aacInputCurrent?.invoke() == true && signaledAacContradicted)
            if (available) {
                selectable = appliedPresentation == dualMonoPresentation ||
                    setDualMonoPresentation(dualMonoPresentation)
            } else {
                clearAppliedPresentation()
            }
        }

        fun clearAppliedPresentation() {
            selectable = false
            val track = audioTrack ?: return
            if (appliedPresentation == null) return
            if (runCatching { track.setDualMonoMode(AudioTrack.DUAL_MONO_MODE_OFF) }.getOrDefault(false)) {
                appliedPresentation = null
            } else {
                errorSink(PlaybackUnavailableReason.AUDIO_UNAVAILABLE, "失効した二重音声モードを解除できません")
            }
        }

        private var outputSampleRate: Int = DEFAULT_AUDIO_SAMPLE_RATE
        private var outputChannels: Int = DEFAULT_AUDIO_CHANNEL_COUNT
        private var outputPcmFormat: OutputPcmFormat? = null
        private var outputDecoderMask: Int? = null
        override val budget = PlaybackBudget.forAudio(kind)
        override val configurationProbeKind =
            CodecHeaderProbe.Kind.MPEG_AUDIO.takeUnless { kind == AudioCodecKind.AAC_ADTS }

        fun canKeepChannelConfiguration(configuration: String?): Boolean {
            val current = outputPcmFormat ?: return true
            val nextMask = PcmChannelMaskPolicy.resolve(outputDecoderMask, current.channelCount, configuration)
            return nextMask == current.channelMask
        }

        fun setVolume(value: Float) {
            volume = value
            audioTrack?.let { track -> runCatching { track.setVolume(value) } }
        }

        fun selectPresentation(presentation: DualMonoPresentation): Boolean {
            reconcilePresentation()
            return selectable && (appliedPresentation == presentation || setDualMonoPresentation(presentation))
        }

        // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
        @Suppress("ReturnCount")
        private fun setDualMonoPresentation(presentation: DualMonoPresentation): Boolean {
            val track = audioTrack ?: return false
            val mode = audioTrackDualMonoMode(presentation)
            val applied = runCatching { track.setDualMonoMode(mode) }.getOrDefault(false)
            if (!applied) return false
            appliedPresentation = presentation
            dualMonoPresentation = presentation
            return true
        }

        override fun codecMime(): String = kind.mime

        override fun decoderOutputSurface(): Surface? = null

        override fun formatFromBufferedHeader(candidate: CodecHeaderProbe.Candidate): MediaFormat? =
            (candidate as? CodecHeaderProbe.Candidate.Header)?.let { EsHeaderParser.mpegAudioFormat(it.bytes) }

        override fun formatFromCompleteAac(
            bytes: ByteArray,
            sample: MediaSample,
        ): MediaFormat? {
            val configuration = resolveStartupAacConfiguration(bytes, sample) ?: return null
            return CodecFormatPolicy.aacAudioFormat(configuration, stream.codec).also {
                configuredAacConfiguration = configuration
            }
        }

        @Suppress("ReturnCount")
        private fun resolveStartupAacConfiguration(
            bytes: ByteArray,
            sample: MediaSample,
        ): AribAacConfiguration? {
            val candidate = startupAacConfiguration
            val detected = detectStartupAacConfiguration(bytes, sample, candidate)
            if (candidate == null) return detected
            val inherited = inheritedAacWithSubmittedMixdown(candidate) ?: return null
            if (detected != null) return reuseSignedAacMixdown(detected, inherited)?.also { setStartupAac(null, null) }

            val matches =
                sample.startupAacLayout?.let { observedAacMismatch(it, inherited.audioSpecificConfig)?.not() }
                    ?: matchesInheritedAacConfiguration(bytes, inherited.audioSpecificConfig)
                    ?: return null
            setStartupAac(null, null)
            return if (matches) {
                inherited.also { verifiedAacInputConfiguration = it }
            } else {
                inferUnsignaledAacConfiguration(bytes, sample.startupAacLayout ?: observeStartupHeader(bytes))
            }
        }

        private fun detectStartupAacConfiguration(
            bytes: ByteArray,
            sample: MediaSample,
            inherited: AribAacConfiguration?,
        ): AribAacConfiguration? {
            val observed = sample.startupAacLayout
            val facts = stream.codecFacts
            if (facts.resolved && facts.audioConfigHex == null && observed?.inBandConfiguration != null) {
                return sample.verifiedAacConfiguration ?: NativeAribSiParser.configurationFromObservation(observed)
            }
            return try {
                readAacConfiguration(bytes, facts, observed, inferMissingLayout = inherited == null)
                    .also { format ->
                        val initialUnsignaledStartup =
                            !retainUndeterminedStartupAac && stream.codecFacts.audioConfigHex == null
                        if (format == null && initialUnsignaledStartup &&
                            observed?.status == AacProbeStatusDto.Ready
                        ) {
                            discardStartupFrame(sample)
                        }
                    }
            } catch (error: NativeSiException) {
                logAacPresentationFailure(error)
                val signaledError =
                    stream.codecFacts.audioConfigHex?.let { signaledStartupHeaderError(bytes, it, observed) }
                if (signaledError != null) {
                    throw UnsupportedCodecFormat(signaledError.message ?: "AAC構成が不正です", signaledError)
                }
                verifiedStartupAacConfiguration(sample, bytes, inherited)
            }
        }

        private fun readAacConfiguration(
            bytes: ByteArray,
            facts: AribCodecFacts,
            observed: AacFramePresentationDto?,
            inferMissingLayout: Boolean,
        ): AribAacConfiguration? =
            observed
                ?.takeIf { facts.resolved }
                ?.let { CodecFormatPolicy.observedAacConfiguration(it, facts, inferMissingLayout) }
                ?: CodecFormatPolicy.adtsAudioConfiguration(
                    bytes,
                    facts,
                    inferMissingPceLayout = inferMissingLayout,
                    requireVerifiedPce = observed.requiresVerifiedPce(),
                )

        // 合成に失敗しても、投入済み係数と元のASCを保ち、次の起動入力で再照合する。
        private fun inheritedAacWithSubmittedMixdown(configuration: AribAacConfiguration): AribAacConfiguration? {
            val submitted = startupSubmittedAacAsc ?: return configuration
            return try {
                val asc = NativeAribSiParser.aacAscWithSubmittedMixdown(configuration.audioSpecificConfig, submitted)
                val inherited = asc?.let { configuration.copy(audioSpecificConfig = it) } ?: configuration
                setStartupAac(inherited, null)
                inherited
            } catch (error: NativeSiException) {
                logAacPresentationFailure(error)
                null
            }
        }

        private fun reuseSignedAacMixdown(
            detected: AribAacConfiguration,
            inherited: AribAacConfiguration,
        ): AribAacConfiguration? {
            if (stream.codecFacts.audioConfigHex == null) return detected
            val detectedAsc = detected.audioSpecificConfig
            val inheritedAsc = inherited.audioSpecificConfig
            return try {
                if (sameInBandAacConfiguration(detectedAsc, inheritedAsc)) {
                    inherited
                } else {
                    detected
                }
            } catch (error: NativeSiException) {
                logAacPresentationFailure(error)
                null
            }
        }

        private fun verifiedStartupAacConfiguration(
            sample: MediaSample,
            bytes: ByteArray,
            inherited: AribAacConfiguration?,
        ): AribAacConfiguration? =
            if (inherited != null || stream.codecFacts.audioConfigHex != null) {
                null
            } else {
                sample.verifiedAacConfiguration ?: verifiedAacInputConfiguration?.takeIf { verified ->
                    matchesInheritedAacConfiguration(bytes, verified.audioSpecificConfig) == true
                }
            }

        private fun observeStartupHeader(bytes: ByteArray): AacFramePresentationDto? =
            try {
                NativeAribSiParser.adtsPresentation(bytes)
            } catch (error: NativeSiException) {
                logAacPresentationFailure(error)
                null
            }

        override fun invalidateStartupAscAndCheckDiscard(
            bytes: ByteArray,
            cause: IllegalArgumentException,
        ): Boolean {
            if (kind != AudioCodecKind.AAC_ADTS) return false
            invalidateMismatchedStartupAsc(bytes)
            // 明示ASCの不一致は構文破損と別。最初のprobeの型付き判定をそのまま用いる。
            val rejected = (cause as? AacConfigurationProbeException)?.disproved == true
            return stream.codecFacts.audioConfigHex == null || rejected
        }

        private fun matchesInheritedAacConfiguration(
            bytes: ByteArray,
            asc: ByteArray,
            headerOnly: Boolean = false,
        ): Boolean? = inspectInheritedAacConfiguration(bytes, asc, headerOnly).matches

        private fun inspectInheritedAacConfiguration(
            bytes: ByteArray,
            asc: ByteArray,
            headerOnly: Boolean = false,
        ): AacConfigurationMatchDto =
            try {
                NativeAribSiParser.inspectInheritedAacConfiguration(bytes, asc, headerOnly)
            } catch (error: NativeSiException) {
                logAacPresentationFailure(error)
                AacConfigurationMatchDto.Unknown
            }

        override fun onDecoderConfigured(
            format: MediaFormat,
            startupAac: Pair<MediaSample, ByteArray>?,
        ) {
            configuredAacMatchesInput = configuredAacAsc != null && stream.codecFacts.audioConfigHex == null
            configuredAacAsc?.let { asc ->
                reconcileStartupAacFrames(startupAac) { frame, observed, verified ->
                    val result = startupAacInputMatch(frame, asc, observed, verified)
                    val matches = result.matches
                    if (stream.codecFacts.audioConfigHex != null && matches != null) {
                        updateSignaledAacCompatibility(!matches)
                    }
                    result == AacConfigurationMatchDto.Mismatch || result == AacConfigurationMatchDto.Corrupt
                }
            }
            updateConfiguredFrontPair()
            outputSampleRate = getIntegerOrDefault(format, MediaFormat.KEY_SAMPLE_RATE, DEFAULT_AUDIO_SAMPLE_RATE)
            outputChannels = getIntegerOrDefault(format, MediaFormat.KEY_CHANNEL_COUNT, DEFAULT_AUDIO_CHANNEL_COUNT)
        }

        @Suppress("ReturnCount", "CyclomaticComplexMethod")
        private fun startupAacInputMatch(
            frame: Lazy<ByteArray>,
            asc: ByteArray,
            saved: AacFramePresentationDto?,
            verified: AribAacConfiguration?,
        ): AacConfigurationMatchDto {
            checkHeldAacHeader(frame, saved)
            val confirmed = verified?.audioSpecificConfig
            if (saved?.status != AacProbeStatusDto.Invalid) {
                confirmed?.let { confirmedCoreMismatch(it, asc) }?.let { return startupAacMatch(it) }
            }
            val observed = saved ?: observeStartupHeader(frame.value)
            if (observed?.status == AacProbeStatusDto.Invalid && observed.configuration != null) {
                return AacConfigurationMatchDto.Corrupt
            }
            val mayContainPce = observed == null || observed.hasProgramConfig
            if (mayContainPce && confirmed == null) {
                // PMT付きprobeの候補ASCはPMT自身。PCEは元イベントから確認した値だけを使う。
                val input =
                    try {
                        val configuration = observed?.let(NativeAribSiParser::configurationFromObservation)
                        configuration?.audioSpecificConfig ?: CodecFormatPolicy
                            .adtsAudioConfiguration(
                                frame.value,
                                stream.codecFacts.copy(audioConfigHex = null),
                                requireVerifiedPce = observed.requiresVerifiedPce(),
                            )?.audioSpecificConfig
                    } catch (error: NativeSiException) {
                        logAacPresentationFailure(error)
                        null
                    } catch (error: UnsupportedCodecFormat) {
                        if ((error.cause as? AacConfigurationProbeException)?.disproved == true) {
                            return AacConfigurationMatchDto.Corrupt
                        }
                        null
                    }
                input?.let { confirmedCoreMismatch(it, asc) }?.let { return startupAacMatch(it) }
            }
            if (observed == null) return inspectInheritedAacConfiguration(frame.value, asc)
            if (mayContainPce) {
                return observedAacMismatch(observed, asc)?.takeIf { it }?.let(::startupAacMatch)
                    ?: inspectInheritedAacConfiguration(frame.value, asc)
            }
            if (observed.status != AacProbeStatusDto.Ready || observed.configuration?.profile != ADTS_LC_PROFILE) {
                return AacConfigurationMatchDto.Unknown
            }
            return observedAacMismatch(observed, asc)?.let(::startupAacMatch)
                ?: inspectInheritedAacConfiguration(frame.value, asc)
        }

        private fun checkHeldAacHeader(
            frame: Lazy<ByteArray>,
            observed: AacFramePresentationDto?,
        ) {
            val asc = stream.codecFacts.audioConfigHex ?: return
            val error =
                if (observed != null) {
                    observedSignaledHeaderError(asc, observed)
                } else {
                    signaledStartupHeaderError(frame.value, asc)
                }
            if (error != null) throw UnsupportedCodecFormat(error.message ?: "AAC構成が不正です", error)
        }

        private fun startupAacMatch(mismatch: Boolean): AacConfigurationMatchDto =
            if (mismatch) AacConfigurationMatchDto.Mismatch else AacConfigurationMatchDto.Match

        private fun observedAacMismatch(
            observed: AacFramePresentationDto,
            asc: ByteArray,
        ): Boolean? =
            try {
                observed.configuration?.let { NativeAribSiParser.matchesObservedAacConfiguration(observed, asc)?.not() }
            } catch (error: NativeSiException) {
                logAacPresentationFailure(error)
                null
            }

        private fun confirmedCoreMismatch(
            input: ByteArray,
            asc: ByteArray,
        ): Boolean? =
            try {
                NativeAribSiParser.sameAacCoreConfiguration(input, asc)?.not()
            } catch (error: NativeSiException) {
                logAacPresentationFailure(error)
                null
            }

        private fun updateConfiguredFrontPair(): Boolean {
            configuredFrontPairNeedsRetry = false
            configuredFrontPair =
                try {
                    configuredAacAsc?.let(NativeAribSiParser::frontPairForDecoder)
                } catch (error: NativeSiException) {
                    logAacPresentationFailure(error)
                    configuredFrontPairNeedsRetry = true
                    null
                }
            return configuredFrontPair != null
        }

        // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
        @Suppress("MaxLineLength")
        override fun onDecoderFailure(error: RuntimeException) {
            if (error is MediaCodec.CodecException) {
                markCodecReclaimed(error)
                handleCodecError(error, generation, isAudio = true)
                return
            }
            errorSink(
                if (error is UnsupportedCodecFormat) {
                    PlaybackUnavailableReason.UNSUPPORTED_AUDIO_STREAM
                } else {
                    PlaybackUnavailableReason.AUDIO_UNAVAILABLE
                },
                error.message.orEmpty(),
            )
        }

        override fun onBackpressureDeadline(detail: String) {
            errorSink(PlaybackUnavailableReason.AUDIO_UNAVAILABLE, "DECODER_BACKPRESSURE_TIMEOUT $detail")
        }

        // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
        @Suppress("MaxLineLength")
        override fun onOutputFormatChanged(format: MediaFormat) {
            val sampleRate = getIntegerOrDefault(format, MediaFormat.KEY_SAMPLE_RATE, outputSampleRate)
            val channelCount = getIntegerOrDefault(format, MediaFormat.KEY_CHANNEL_COUNT, outputChannels)
            val decoderMask =
                if (format.containsKey(
                        MediaFormat.KEY_CHANNEL_MASK,
                    )
                ) {
                    format.getInteger(MediaFormat.KEY_CHANNEL_MASK)
                } else {
                    null
                }
            val channelMask = PcmChannelMaskPolicy.resolve(decoderMask, channelCount, channelConfiguration)
            if (channelMask == null) {
                errorSink(
                    PlaybackUnavailableReason.AUDIO_UNAVAILABLE,
                    "復号PCMのチャンネル構成が整合しません channelCount=$channelCount " +
                        "decoderMask=$decoderMask channelConfiguration=$channelConfiguration",
                )
                return
            }
            if (decoderMask == null && kind == AudioCodecKind.AAC_ADTS && channelCount > 2) {
                Log.w(
                    LogTags.TIS,
                    "CDD C-7-2違反: 標準AAC複数チャンネルdecoder出力にKEY_CHANNEL_MASKがありません channelCount=$channelCount",
                )
            }
            val next = OutputPcmFormat(sampleRate, channelCount, channelMask)
            val previous = outputPcmFormat
            if (previous != null && previous != next) {
                restartForOutputFormatChange(previous, next)
                return
            }
            outputSampleRate = sampleRate
            outputChannels = channelCount
            outputPcmFormat = next
            outputDecoderMask = decoderMask
            // 製品のC2SoftAacDecはFDKの既定の独立出力を使う。未知のcodecや推定maskには適用しない。
            independentStereo = codec?.canonicalName == "c2.android.aac.decoder" &&
                channelCount == 2 && decoderMask == AudioFormat.CHANNEL_OUT_STEREO
            ensureAudioTrack(channelMask)
            reconcilePresentation()
            onAudioPresentationChanged(generation)
        }

        // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
        // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
        // 境界呼出しの失敗を漏らさず扱い、既存の診断・解放・失敗伝播へ渡す。
        @Suppress("MaxLineLength", "ReturnCount", "TooGenericExceptionCaught", "LongMethod")
        override fun onOutput(
            codec: MediaCodec,
            index: Int,
            info: MediaCodec.BufferInfo,
        ) {
            if (info.size <= 0) {
                releaseCurrentDecoderOutput { codec.releaseOutputBuffer(index, false) }
                return
            }
            val frame = codec.getOutputFrame(index)
            val block =
                frame.linearBlock ?: run {
                    releaseCurrentDecoderOutput { codec.releaseOutputBuffer(index, false) }
                    errorSink(PlaybackUnavailableReason.AUDIO_UNAVAILABLE, "block model audio outputにLinearBlockがありません")
                    return
                }
            val mapped = block.map().duplicate()
            val end = info.offset.toLong() + info.size.toLong()
            if (info.offset < 0 || info.size <= 0 || end > mapped.capacity().toLong()) {
                releaseCurrentDecoderOutput { codec.releaseOutputBuffer(index, false) }
                errorSink(PlaybackUnavailableReason.AUDIO_UNAVAILABLE, "audio OutputFrame rangeが不正です")
                return
            }
            mapped.position(info.offset)
            mapped.limit(info.offset + info.size)
            val bytes = mapped.slice().asReadOnlyBuffer()
            val outputClaim = claimAudioOutput(info.size, info.presentationTimeUs, budget.pending, budget.steadyBackpressureDeadlineMs)
            if (!outputClaim.accepted) {
                pcmOutputBudgetRejections++
                Log.w(
                    LogTags.TIS,
                    "PLAYBACK_PCM_OUTPUT_BUDGET_REJECT sessionId=$sessionId generation=$generation " +
                        "rejectCount=$pcmOutputBudgetRejections ptsUs=${info.presentationTimeUs} incomingBytes=${info.size} " +
                        "outstandingCount=${outstandingAudioOutputs.size} " +
                        "outstandingBytes=${outstandingAudioOutputs.values.sumOf { it.size.toLong() }} " +
                        "limitCount=${budget.pending.maxSamples} limitBytes=${budget.pending.maxBytes} " +
                        "deadlineReached=${outputClaim.deadlineReached}",
                )
                releaseCurrentDecoderOutput { codec.releaseOutputBuffer(index, false) }
                if (outputClaim.deadlineReached) errorSink(PlaybackUnavailableReason.AUDIO_UNAVAILABLE, outputClaim.detail)
                return
            }
            val bufferId = allocateAudioBufferId()
            outstandingAudioOutputs[bufferId] =
                AudioOutput(codec, codecReclaimed, index, frame, block, bytes, info.size, info.presentationTimeUs)
            val audioQueueAtNs =
                if (Log.isLoggable(LogTags.TIS, Log.DEBUG) && bufferId % AUDIO_DIAGNOSTIC_SAMPLE_INTERVAL.toInt() == 0) {
                    System.nanoTime()
                } else {
                    0L
                }
            try {
                requireNotNull(mediaSync).queueAudio(bytes, bufferId, info.presentationTimeUs)
                if (audioQueueAtNs != 0L) {
                    Log.d(
                        LogTags.TIS,
                        "PLAYBACK_MEDIASYNC_AUDIO_QUEUE sessionId=$sessionId generation=$generation " +
                            "bufferId=$bufferId bytes=${info.size} ptsUs=${info.presentationTimeUs} " +
                            "queueUs=${(System.nanoTime() - audioQueueAtNs) / NANOS_PER_MICROSECOND} " +
                            "outstanding=${outstandingAudioOutputs.size}",
                    )
                }
            } catch (error: RuntimeException) {
                releaseAudioOutput(bufferId)?.let { throw it }
                clearAudioBackpressureIfDrained()
                errorSink(PlaybackUnavailableReason.AUDIO_UNAVAILABLE, error.message.orEmpty())
            }
        }

        // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
        // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
        @Suppress("MagicNumber", "MaxLineLength")
        private fun ensureAudioTrack(channelMask: Int) {
            if (audioTrack != null) return
            val minBuffer =
                AudioTrack.getMinBufferSize(outputSampleRate, channelMask, AudioFormat.ENCODING_PCM_16BIT).coerceAtLeast(32 * 1024)
            val frameSize = outputChannels * Short.SIZE_BYTES
            val bufferSize = Math.addExact(minBuffer, (frameSize - minBuffer % frameSize) % frameSize)
            val builder =
                AudioTrack
                    .Builder()
                    .setAudioAttributes(
                        AudioAttributes
                            .Builder()
                            .setUsage(
                                AudioAttributes.USAGE_MEDIA,
                            ).setContentType(AudioAttributes.CONTENT_TYPE_MOVIE)
                            .build(),
                    ).setAudioFormat(
                        AudioFormat
                            .Builder()
                            .setSampleRate(
                                outputSampleRate,
                            ).setChannelMask(channelMask)
                            .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                            .build(),
                    ).setBufferSizeInBytes(bufferSize)
                    .setTransferMode(AudioTrack.MODE_STREAM)
                    .setContext(requireNotNull(sessionContext) { "AudioTrackにはsessionContextが必要です" })
            val created = builder.build()
            preparePlaybackResource(
                prepare = {
                    created.setVolume(volume)
                    requireNotNull(mediaSync).setAudioTrack(created)
                    observeAudioRouting(created, generation)
                },
                commit = { audioTrack = created },
                rollback = {
                    // 部分登録したlistenerも既存の所有者へ渡し、音声失敗経路で回収する。
                    audioTrack = created
                },
            )
            maybeStartMediaSync()
        }

        private fun restartForOutputFormatChange(
            previous: OutputPcmFormat,
            next: OutputPcmFormat,
        ) {
            if (generation != playbackGeneration) return
            val tuner = activeTuner
            val channel = activeChannel
            val selection = activeSelection
            if (tuner == null || channel == null || selection == null) {
                errorSink(
                    PlaybackUnavailableReason.AUDIO_UNAVAILABLE,
                    "再起動contextがない状態で音声出力形式が変わりました old=$previous new=$next",
                )
                return
            }
            Log.i(LogTags.TIS, "audio output format changed; rebuilding playback generation old=$previous new=$next")
            restartCurrentPlaybackGeneration(generation)
        }
    }

    enum class MediaEventBoundsDecision { ACCEPT, MALFORMED, OVERSIZED, OUT_OF_BOUNDS }

    private class CaptionPesSample(
        val payload: ByteArray,
        val pts90k: Long?,
    )

    // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MagicNumber", "MaxLineLength")
    private fun captionTimestampFrom(
        rawPts90k: Long?,
        superimpose: Boolean,
    ): CaptionTimestamp {
        val rawPts = rawPts90k?.takeIf { it in 0..PTS_MASK }
        val timestamp =
            rawPts?.let { raw ->
                CaptionTimestamp.Pts(
                    com.maleicacid.tvinput.common.CaptionPtsMillis(
                        ptsEpochCoordinator.normalize(if (superimpose) PtsTrack.SUPERIMPOSE else PtsTrack.CAPTION, raw) / 1_000L,
                    ),
                )
            }
                ?: CaptionTimestamp.NoPts
        if (timestamp == CaptionTimestamp.NoPts) subtitleMissingPtsSamples++
        return timestamp
    }

    // 同じ入力に対する分岐・項目写像を保持し、処理分割による状態の受け渡しを増やさない。
    // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("CyclomaticComplexMethod", "MagicNumber", "MaxLineLength", "ReturnCount")
    private fun captionSampleFromPes(
        pes: ByteArray,
        superimpose: Boolean,
    ): CaptionPesSample? {
        val invalidPesPrefix =
            pes.size < 6 || pes[0] != 0.toByte() || pes[1] != 0.toByte() || pes[2] != 1.toByte()
        if (invalidPesPrefix) return null
        val expectedStreamId = if (superimpose) PES_STREAM_ID_PRIVATE_STREAM_2 else PES_STREAM_ID_PRIVATE_STREAM_1
        if (pes[3].toInt() and 0xff != expectedStreamId) return null
        if (superimpose) {
            val payload = pes.copyOfRange(6, pes.size)
            if (!validCaptionDataHeader(payload, DATA_IDENTIFIER_SUPERIMPOSE)) return null
            return CaptionPesSample(payload, null)
        }
        if (pes.size < 9) return null
        val flags1 = pes[6].toInt() and 0xff
        val flags2 = pes[7].toInt() and 0xff
        if (flags1 and 0xc0 != 0x80) return null
        val ptsDtsFlags = (flags2 ushr 6) and 0x03
        if (ptsDtsFlags == 0x01) return null
        val headerLength = pes[8].toInt() and 0xff
        val payloadStart = 9 + headerLength
        if (payloadStart > pes.size) return null
        val pts90k =
            if (ptsDtsFlags == 0x02 || ptsDtsFlags == 0x03) {
                if (headerLength < 5 || pes.size < 14) return null
                val b0 = pes[9].toInt() and 0xff
                val b1 = pes[10].toInt() and 0xff
                val b2 = pes[11].toInt() and 0xff
                val b3 = pes[12].toInt() and 0xff
                val b4 = pes[13].toInt() and 0xff
                val expectedPrefix = if (ptsDtsFlags == 0x02) 0x20 else 0x30
                val invalidPtsMarkers =
                    b0 and 0xf0 != expectedPrefix || b0 and 0x01 != 1 || b2 and 0x01 != 1 || b4 and 0x01 != 1
                if (invalidPtsMarkers) return null
                ((b0.toLong() and 0x0eL) shl 29) or (b1.toLong() shl 22) or ((b2.toLong() and 0xfeL) shl 14) or (b3.toLong() shl 7) or
                    ((b4.toLong() and 0xfeL) ushr 1)
            } else {
                null
            }
        val payload = pes.copyOfRange(payloadStart, pes.size)
        if (!validCaptionDataHeader(payload, DATA_IDENTIFIER_CAPTION)) return null
        return CaptionPesSample(payload, pts90k)
    }

    // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
    @Suppress("MagicNumber")
    private fun validCaptionDataHeader(
        payload: ByteArray,
        expectedDataIdentifier: Int,
    ): Boolean =
        payload.size >= 3 &&
            payload[0].toInt() and 0xff == expectedDataIdentifier &&
            payload[1].toInt() and 0xff == CAPTION_PRIVATE_STREAM_ID

    internal enum class PtsTrack { VIDEO, AUDIO, CAPTION, SUPERIMPOSE }

    internal class PtsEpochCoordinator {
        private data class TrackState(
            var rawPrevious: Long,
            var extendedPrevious: Long,
        )

        private data class SharedReference(
            var raw: Long,
            var extended: Long,
        )

        private val tracks = linkedMapOf<PtsTrack, TrackState>()
        private var sharedReference: SharedReference? = null

        fun reset() {
            tracks.clear()
            sharedReference = null
        }

        // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
        @Suppress("MagicNumber")
        fun normalize(
            track: PtsTrack,
            rawPts: Long,
        ): Long = Math.multiplyExact(normalizeTicks(track, rawPts), 1_000_000L) / 90_000L

        fun normalizeTicks(
            track: PtsTrack,
            rawPts: Long,
        ): Long {
            require(rawPts in 0..PTS_MASK)
            val state = tracks[track]
            val extended =
                if (state == null) {
                    val reference = sharedReference
                    if (reference == null) PTS_HALF else reference.extended + signedDelta(reference.raw, rawPts)
                } else {
                    state.extendedPrevious + signedDelta(state.rawPrevious, rawPts)
                }
            tracks[track] = TrackState(rawPts, extended)
            val reference = sharedReference
            if (reference == null || extended > reference.extended) sharedReference = SharedReference(rawPts, extended)
            return extended
        }

        private fun signedDelta(
            previousRaw: Long,
            raw: Long,
        ): Long = Math.floorMod(raw - previousRaw + PTS_HALF, PTS_MODULUS) - PTS_HALF
    }

    private data class QueueBudget(
        val maxBytes: Long,
        val maxSamples: Int,
    )

    private data class AudioOutputClaimDecision(
        val accepted: Boolean,
        val deadlineReached: Boolean = false,
        val detail: String = "",
    )

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    private fun claimAudioOutput(
        size: Int,
        presentationTimeUs: Long,
        queueBudget: QueueBudget,
        deadlineMs: Long,
    ): AudioOutputClaimDecision {
        val byteCount =
            outstandingAudioOutputs.values.fold(size.toLong()) { total, output ->
                val outputSize = output.size.toLong()
                if (total > Long.MAX_VALUE - outputSize) Long.MAX_VALUE else total + outputSize
            }
        val sampleCount = outstandingAudioOutputs.size + 1
        if (byteCount <= queueBudget.maxBytes && sampleCount <= queueBudget.maxSamples) {
            audioOutputBackpressureStartedAtMs = null
            return AudioOutputClaimDecision(accepted = true)
        }
        decoderBackpressureDrops++
        val nowMs = SystemClock.elapsedRealtime()
        val startedAtMs = audioOutputBackpressureStartedAtMs ?: nowMs.also { audioOutputBackpressureStartedAtMs = it }
        val deadlineReached = backpressureDeadlineReached(startedAtMs, nowMs, deadlineMs)
        // PTS離隔は拒否理由ではないが、診断情報として失敗時にだけ計算する。
        val durationUs = timestampSpanUs(outstandingAudioOutputs.values.map { it.presentationTimeUs } + presentationTimeUs)
        return AudioOutputClaimDecision(
            false,
            deadlineReached,
            "AUDIO_OUTPUT_BACKPRESSURE_TIMEOUT bytes=$byteCount samples=$sampleCount ptsSpanUs=$durationUs deadlineMs=$deadlineMs",
        )
    }

    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("ReturnCount")
    private fun timestampSpanUs(timestamps: List<Long>): Long {
        val minimum = timestamps.minOrNull() ?: return 0L
        val maximum = timestamps.maxOrNull() ?: return 0L
        return runCatching { Math.subtractExact(maximum, minimum) }.getOrDefault(Long.MAX_VALUE)
    }

    private data class PlaybackBudget(
        val singleEventLimitBytes: Int,
        val startup: QueueBudget,
        val pending: QueueBudget,
        val decoderStartupDeadlineMs: Long,
        val steadyBackpressureDeadlineMs: Long,
    ) {
        companion object {
            // 設計で固定したcodec別のメモリ予算・待機時間を、この表で直接照合する。
            @Suppress("MagicNumber")
            fun forVideo(kind: VideoCodecKind): PlaybackBudget =
                when (kind) {
                    VideoCodecKind.MPEG2 -> {
                        PlaybackBudget(
                            6 * MIB,
                            QueueBudget(24L * MIB, 24),
                            QueueBudget(36L * MIB, 48),
                            4_000L,
                            2_000L,
                        )
                    }

                    VideoCodecKind.AVC -> {
                        PlaybackBudget(
                            12 * MIB,
                            QueueBudget(48L * MIB, 32),
                            QueueBudget(72L * MIB, 64),
                            5_000L,
                            2_000L,
                        )
                    }

                    VideoCodecKind.HEVC -> {
                        PlaybackBudget(
                            16 * MIB,
                            QueueBudget(64L * MIB, 32),
                            QueueBudget(96L * MIB, 64),
                            5_000L,
                            2_000L,
                        )
                    }
                }

            // 設計で固定したcodec別のメモリ予算・待機時間を、この表で直接照合する。
            @Suppress("MagicNumber")
            fun forAudio(kind: AudioCodecKind): PlaybackBudget =
                when (kind) {
                    AudioCodecKind.AAC_ADTS -> {
                        PlaybackBudget(
                            1 * MIB,
                            QueueBudget(8L * MIB, 96),
                            QueueBudget(12L * MIB, 192),
                            3_000L,
                            1_500L,
                        )
                    }

                    AudioCodecKind.MPEG1, AudioCodecKind.MPEG2 -> {
                        PlaybackBudget(
                            1 * MIB,
                            QueueBudget(8L * MIB, 96),
                            QueueBudget(12L * MIB, 192),
                            3_000L,
                            1_500L,
                        )
                    }
                }
        }
    }

    // 同じ状態・境界を扱う操作群を一つの所有者に保つ。
    @Suppress("TooManyFunctions")
    internal object EsHeaderParser {
        // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
        @Suppress("MagicNumber")
        private val AVC_SAR_TABLE =
            mapOf(
                1 to (1 to 1),
                2 to (12 to 11),
                3 to (10 to 11),
                4 to (16 to 11),
                5 to (40 to 33),
                6 to (24 to 11),
                7 to (20 to 11),
                8 to (32 to 11),
                9 to (80 to 33),
                10 to (18 to 11),
                11 to (15 to 11),
                12 to (64 to 33),
                13 to (160 to 99),
                14 to (4 to 3),
                15 to (3 to 2),
                16 to (2 to 1),
            )

        // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
        // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
        // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
        @Suppress("MagicNumber", "MaxLineLength", "ReturnCount")
        fun mpeg2VideoFormat(bytes: ByteArray): MediaFormat? {
            val pos = findStartCode(bytes, 0xb3) ?: return null
            if (pos + 7 >= bytes.size) return null
            val width = ((bytes[pos + 4].toInt() and 0xff) shl 4) or ((bytes[pos + 5].toInt() and 0xf0) ushr 4)
            val height = ((bytes[pos + 5].toInt() and 0x0f) shl 8) or (bytes[pos + 6].toInt() and 0xff)
            return MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_MPEG2, width.coerceAtLeast(1), height.coerceAtLeast(1))
        }

        // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
        // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
        // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
        @Suppress("MagicNumber", "MaxLineLength", "ReturnCount")
        fun avcVideoFormat(
            bytes: ByteArray,
            codecFacts: AribCodecFacts = AribCodecFacts(),
        ): MediaFormat? {
            val sps = findNal(bytes, 7) ?: return null
            val pps = findNal(bytes, 8) ?: return null
            val dimensions = parseAvcSpsDimensions(sps) ?: return null
            val rbsp = nalRbspPayload(sps)
            if (rbsp.size < 3) return null
            val signaling = AribAvcSignaling(rbsp[0].toInt() and 0xff, rbsp[1].toInt() and 0xff, rbsp[2].toInt() and 0xff)
            return MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, dimensions.width, dimensions.height).apply {
                CodecFormatPolicy.configureAvc(this, codecFacts, signaling)
                setByteBuffer("csd-0", ByteBuffer.wrap(sps))
                setByteBuffer("csd-1", ByteBuffer.wrap(pps))
            }
        }

        fun hevcVideoFormat(config: HevcConfigParser.Config): MediaFormat =
            MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_HEVC, config.width, config.height).apply {
                CodecFormatPolicy.configureHevc(this, config.profileTierLevel)
                setByteBuffer("csd-0", ByteBuffer.wrap(config.csd))
            }

        // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
        // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
        @Suppress("MagicNumber", "ReturnCount")
        fun displayAspectRatio(
            kind: VideoCodecKind,
            bytes: ByteArray,
        ): Double? {
            return when (kind) {
                VideoCodecKind.MPEG2 -> {
                    val pos = findStartCode(bytes, 0xb3) ?: return null
                    if (pos + 7 >= bytes.size) return null
                    val width = ((bytes[pos + 4].toInt() and 0xff) shl 4) or ((bytes[pos + 5].toInt() and 0xf0) ushr 4)
                    val height = ((bytes[pos + 5].toInt() and 0x0f) shl 8) or (bytes[pos + 6].toInt() and 0xff)
                    when ((bytes[pos + 7].toInt() ushr 4) and 0x0f) {
                        1 -> {
                            width.toDouble() / height.coerceAtLeast(1).toDouble()
                        }

                        2 -> {
                            4.0 / 3.0
                        }

                        3 -> {
                            16.0 /
                                9.0
                        }

                        4 -> {
                            2.21
                        }

                        else -> {
                            null
                        }
                    }
                }

                VideoCodecKind.AVC -> {
                    findNal(bytes, 7)?.let(::parseAvcSpsDimensions)?.let { dimensions ->
                        dimensions.width.toDouble() *
                            dimensions.sarWidth.toDouble() /
                            (dimensions.height.toDouble() * dimensions.sarHeight.toDouble())
                    }
                }

                VideoCodecKind.HEVC -> {
                    null
                }
            }
        }

        data class VideoDimensions(
            val width: Int,
            val height: Int,
            val sarWidth: Int = 1,
            val sarHeight: Int = 1,
        )

        // 同じ入力に対する分岐・項目写像を保持し、処理分割による状態の受け渡しを増やさない。
        // 同じ入力と資源寿命を扱う手順を一続きに確認できる形に保つ。
        // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
        // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
        @Suppress("CyclomaticComplexMethod", "LongMethod", "MagicNumber", "MaxLineLength")
        internal fun parseAvcSpsDimensions(spsWithStartCode: ByteArray): VideoDimensions? =
            runCatching {
                val rbsp = nalRbspPayload(spsWithStartCode)
                val bits = CodecBitReader(rbsp)
                val profileIdc = bits.readBits(8)
                bits.readBits(8)
                bits.readBits(8)
                bits.readUE()
                var chromaFormatIdc = 1
                if (profileIdc in setOf(100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135)) {
                    chromaFormatIdc = bits.readUE()
                    if (chromaFormatIdc == 3) bits.readBit()
                    bits.readUE()
                    bits.readUE()
                    bits.readBit()
                    if (bits.readBit() ==
                        1
                    ) {
                        val count =
                            if (chromaFormatIdc ==
                                3
                            ) {
                                12
                            } else {
                                8
                            }
                        repeat(count) { index -> if (bits.readBit() == 1) skipScalingList(bits, if (index < 6) 16 else 64) }
                    }
                }
                bits.readUE()
                val picOrderCntType = bits.readUE()
                if (picOrderCntType ==
                    0
                ) {
                    bits.readUE()
                } else if (picOrderCntType ==
                    1
                ) {
                    bits.readBit()
                    bits.readSE()
                    bits.readSE()
                    repeat(bits.readUE()) { bits.readSE() }
                }
                bits.readUE()
                bits.readBit()
                val picWidthInMbsMinus1 = bits.readUE()
                val picHeightInMapUnitsMinus1 = bits.readUE()
                val frameMbsOnlyFlag = bits.readBit()
                if (frameMbsOnlyFlag ==
                    0
                ) {
                    bits.readBit()
                }
                bits.readBit()
                var cropLeft = 0
                var cropRight = 0
                var cropTop = 0
                var cropBottom = 0
                if (bits.readBit() ==
                    1
                ) {
                    cropLeft = bits.readUE()
                    cropRight = bits.readUE()
                    cropTop = bits.readUE()
                    cropBottom = bits.readUE()
                }
                val frameMbsFactor = 2 - frameMbsOnlyFlag
                val cropUnitX = if (chromaFormatIdc == 0 || chromaFormatIdc == 3) 1 else 2
                val cropUnitY =
                    when (chromaFormatIdc) {
                        0 -> frameMbsFactor
                        1 -> 2 * frameMbsFactor
                        2 -> frameMbsFactor
                        else -> frameMbsFactor
                    }
                val width = ((picWidthInMbsMinus1 + 1) * 16) - (cropLeft + cropRight) * cropUnitX
                val height = ((picHeightInMapUnitsMinus1 + 1) * 16 * frameMbsFactor) - (cropTop + cropBottom) * cropUnitY
                var sarWidth = 1
                var sarHeight = 1
                if (bits.readBit() == 1 &&
                    bits.readBit() == 1
                ) {
                    val aspectRatioIdc = bits.readBits(8)
                    val sar =
                        if (aspectRatioIdc ==
                            255
                        ) {
                            bits.readBits(16) to bits.readBits(16)
                        } else {
                            AVC_SAR_TABLE[aspectRatioIdc]
                        }
                    if (sar != null && sar.first > 0 &&
                        sar.second > 0
                    ) {
                        sarWidth = sar.first
                        sarHeight = sar.second
                    }
                }
                VideoDimensions(width.coerceAtLeast(1), height.coerceAtLeast(1), sarWidth, sarHeight)
            }.getOrNull()

        // 同じ入力に対する分岐・項目写像を保持し、処理分割による状態の受け渡しを増やさない。
        // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
        // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
        @Suppress("CyclomaticComplexMethod", "MagicNumber", "MaxLineLength")
        private fun nalRbspPayload(nalWithStartCode: ByteArray): ByteArray {
            val start =
                when {
                    nalWithStartCode.size >= 5 && nalWithStartCode[0] == 0.toByte() && nalWithStartCode[1] == 0.toByte() &&
                        nalWithStartCode[2] == 0.toByte() &&
                        nalWithStartCode[3] == 1.toByte() -> 5

                    nalWithStartCode.size >= 4 && nalWithStartCode[0] == 0.toByte() &&
                        nalWithStartCode[1] == 0.toByte() &&
                        nalWithStartCode[2] == 1.toByte() -> 4

                    else -> 1
                }
            val out = ArrayList<Byte>(nalWithStartCode.size)
            var zeros = 0
            for (i in start until nalWithStartCode.size) {
                val b = nalWithStartCode[i]
                if (zeros >= 2 &&
                    b == 0x03.toByte()
                ) {
                    zeros = 0
                    continue
                }
                out += b
                zeros = if (b == 0.toByte()) zeros + 1 else 0
            }
            return out.toByteArray()
        }

        // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
        @Suppress("MagicNumber")
        private fun skipScalingList(
            bits: CodecBitReader,
            size: Int,
        ) {
            var lastScale = 8
            var nextScale = 8
            repeat(size) {
                if (nextScale !=
                    0
                ) {
                    nextScale = (lastScale + bits.readSE() + 256) % 256
                }
                lastScale = if (nextScale == 0) lastScale else nextScale
            }
        }

        // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
        // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
        // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
        @Suppress("MagicNumber", "MaxLineLength", "ReturnCount")
        fun mpegAudioFormat(bytes: ByteArray): MediaFormat? {
            val offset =
                (0 until bytes.size - 3).firstOrNull { i -> (bytes[i].toInt() and 0xff) == 0xff && (bytes[i + 1].toInt() and 0xe0) == 0xe0 }
                    ?: return null
            val b2 =
                bytes[offset + 2].toInt() and 0xff
            val b3 =
                bytes[offset + 3].toInt() and 0xff
            val version =
                (bytes[offset + 1].toInt() ushr 3) and 0x03
            val layer = (bytes[offset + 1].toInt() ushr 1) and 0x03
            if (version == 1 || layer == 0) return null
            val sampleRateIndex =
                (b2 ushr 2) and 0x03
            val channelMode =
                (b3 ushr 6) and 0x03
            val base =
                when (sampleRateIndex) {
                    0 -> 44100
                    1 -> 48000
                    2 -> 32000
                    else -> return null
                }
            val sampleRate =
                when (version) {
                    3 -> {
                        base
                    }

                    2 -> {
                        base /
                            2
                    }

                    0 -> {
                        base / 4
                    }

                    else -> {
                        base
                    }
                }
            val channels =
                if (channelMode ==
                    3
                ) {
                    1
                } else {
                    2
                }
            return MediaFormat.createAudioFormat(MediaFormat.MIMETYPE_AUDIO_MPEG, sampleRate, channels)
        }

        // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
        @Suppress("MagicNumber")
        private fun findStartCode(
            bytes: ByteArray,
            code: Int,
        ): Int? {
            for (i in 0 until bytes.size - 4) {
                val startCodeMatches =
                    bytes[i] == 0.toByte() &&
                        bytes[i + 1] == 0.toByte() &&
                        bytes[i + 2] == 1.toByte() &&
                        (bytes[i + 3].toInt() and 0xff) == code
                if (startCodeMatches) {
                    return i
                }
            }
            return null
        }

        // 同じ入力に対する分岐・項目写像を保持し、処理分割による状態の受け渡しを増やさない。
        // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
        // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
        @Suppress("CyclomaticComplexMethod", "MagicNumber", "ReturnCount")
        private fun findNal(
            bytes: ByteArray,
            nalType: Int,
        ): ByteArray? {
            var i = 0
            while (i + 3 <
                bytes.size
            ) {
                val prefixLength =
                    when {
                        i + 3 < bytes.size && bytes[i] == 0.toByte() && bytes[i + 1] == 0.toByte() &&
                            bytes[i + 2] == 0.toByte() &&
                            bytes[i + 3] == 1.toByte() -> {
                            4
                        }

                        i + 2 < bytes.size && bytes[i] == 0.toByte() && bytes[i + 1] == 0.toByte() &&
                            bytes[i + 2] == 1.toByte() -> {
                            3
                        }

                        else -> {
                            i++
                            continue
                        }
                    }
                if (i + prefixLength >=
                    bytes.size
                ) {
                    return null
                }
                val start = i
                val nalHeader =
                    bytes[i + prefixLength].toInt() and 0x1f
                i += prefixLength + 1
                while (i < bytes.size &&
                    !isStartCode(bytes, i)
                ) {
                    i++
                }
                if (nalHeader == nalType) return bytes.copyOfRange(start, i)
            }
            return null
        }

        // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
        // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
        @Suppress("MagicNumber", "MaxLineLength")
        private fun isStartCode(
            bytes: ByteArray,
            i: Int,
        ): Boolean =
            i + 2 < bytes.size && bytes[i] == 0.toByte() && bytes[i + 1] == 0.toByte() &&
                (bytes[i + 2] == 1.toByte() || (i + 3 < bytes.size && bytes[i + 2] == 0.toByte() && bytes[i + 3] == 1.toByte()))
    }

    internal object PcmChannelMaskPolicy {
        // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
        @Suppress("ReturnCount")
        fun resolve(
            decoderMask: Int?,
            channelCount: Int,
            channelConfiguration: String?,
        ): Int? {
            if (channelCount <= 0) return null
            if (decoderMask != null) {
                return decoderMask.takeIf { it != 0 && Integer.bitCount(it) == channelCount }
            }
            val arib = fromChannelConfiguration(channelConfiguration)
            if (arib != null && Integer.bitCount(arib) == channelCount) return arib
            return canonicalForCount(channelCount)
        }

        @Suppress("MagicNumber")
        fun multichannelMask(configuration: String?): Int? {
            val mask = fromChannelConfiguration(configuration)
            return mask?.takeIf { Integer.bitCount(it) > 2 }
        }

        fun fromChannelConfiguration(channelConfiguration: String?): Int? =
            when (channelConfiguration) {
                "1/0" -> AudioFormat.CHANNEL_OUT_MONO
                "1/0+1/0", "2/0" -> AudioFormat.CHANNEL_OUT_STEREO
                "2/1" -> AudioFormat.CHANNEL_OUT_STEREO or AudioFormat.CHANNEL_OUT_BACK_CENTER
                "3/0" -> AudioFormat.CHANNEL_OUT_STEREO or AudioFormat.CHANNEL_OUT_FRONT_CENTER
                "2/2" -> AudioFormat.CHANNEL_OUT_QUAD
                "3/1" -> AudioFormat.CHANNEL_OUT_SURROUND
                "3/2" -> AudioFormat.CHANNEL_OUT_QUAD or AudioFormat.CHANNEL_OUT_FRONT_CENTER
                "3/2+LFE" -> AudioFormat.CHANNEL_OUT_5POINT1
                else -> null
            }

        @Suppress("MagicNumber")
        fun canonicalForCount(channelCount: Int): Int? =
            when (channelCount) {
                1 -> AudioFormat.CHANNEL_OUT_MONO
                2 -> AudioFormat.CHANNEL_OUT_STEREO
                3 -> AudioFormat.CHANNEL_OUT_STEREO or AudioFormat.CHANNEL_OUT_FRONT_CENTER
                4 -> AudioFormat.CHANNEL_OUT_QUAD
                5 -> AudioFormat.CHANNEL_OUT_QUAD or AudioFormat.CHANNEL_OUT_FRONT_CENTER
                6 -> AudioFormat.CHANNEL_OUT_5POINT1
                8 -> AudioFormat.CHANNEL_OUT_7POINT1_SURROUND
                else -> null
            }
    }

    private fun getIntegerOrDefault(
        format: MediaFormat,
        key: String,
        defaultValue: Int,
    ): Int = if (format.containsKey(key)) format.getInteger(key) else defaultValue

    // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
    @Suppress("MagicNumber")
    private fun mapVideoStreamType(streamType: Int): Int =
        when (streamType) {
            0x02 -> AvSettings.VIDEO_STREAM_TYPE_MPEG2
            0x1b -> AvSettings.VIDEO_STREAM_TYPE_AVC
            0x24 -> AvSettings.VIDEO_STREAM_TYPE_HEVC
            else -> AvSettings.VIDEO_STREAM_TYPE_UNDEFINED
        }

    private fun wakeBlockedVideoOutputBeforeStop() {
        if (executor.isOwnerThread()) return
        val sync = blockedVideoOutputSync.getAndSet(null) ?: return
        // ネイティブ待機の起床のみ。世代更新と資源解放は従来のownerに残す。
        if (!codecCallbackHandler.post {
                runCatching { sync.flush() }.onFailure { error ->
                    Log.w(LogTags.TIS, "MediaSyncの映像出力待機解除に失敗しました sessionId=$sessionId", error)
                }
            }
        ) {
            Log.w(LogTags.TIS, "MediaSyncの映像出力待機解除を配送できません sessionId=$sessionId")
        }
    }

    fun stop() {
        wakeBlockedVideoOutputBeforeStop()
        runOnPlaybackExecutorBlocking { stopOnPlaybackExecutor() }
    }

    /** CASが準備中であっても、まだ開始していない再生世代を停止扱いにしない。 */
    fun stopIfActive(): Boolean {
        wakeBlockedVideoOutputBeforeStop()
        return runOnPlaybackExecutorBlocking {
            val active = hasActivePlaybackResources()
            if (active) stopOnPlaybackExecutor()
            active
        }
    }

    private fun hasActivePlaybackResources(): Boolean =
        activeTuner != null || activeChannel != null || mediaSync != null ||
            videoDecoder != null || audioDecoder != null || videoFilter != null ||
            audioFilter != null || subtitleFilter != null || superimposeFilter != null ||
            resourceActivityReported || resourceCleanup.hasPending

    /** 停止で世代を更新しても、失敗した再生を所有するSessionへ通知する。 */
    internal fun stopAndReportUnavailable(
        reason: PlaybackUnavailableReason,
        detail: String,
    ) {
        wakeBlockedVideoOutputBeforeStop()
        runOnPlaybackExecutorBlocking {
            val originGeneration = playbackGeneration
            SectionFilterPolicy.completeCleanup(
                { stopOnPlaybackExecutor() },
                { onVideoUnavailable(PlaybackUnavailable(reason, detail, originGeneration)) },
            )
        }
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    // 停止時もsetter-only APIの明示呼出しを保持する。
    // 世代fenceから資源回収・解除までの順序を同じowner内で保持する。
    @Suppress("MaxLineLength", "UsePropertyAccessSyntax", "LongMethod")
    private fun stopOnPlaybackExecutor() {
        Log.i(
            LogTags.TIS,
            "PLAYBACK_STOP_BEGIN inputId=$inputId sessionId=$sessionId generation=$playbackGeneration " +
                "audioOutputs=${outstandingAudioOutputs.size} progress=${dataPathProgress.summary()}",
        )
        resourceCleanup.retry()
        // 前回のMediaSync解放が未完了なら、同じownerにCodec/PCMを保持する。
        if (mediaSyncReleasePending) resourceCleanup.requireComplete()
        val generationFailure =
            runCatching { nextPlaybackGenerationOrFence() }
                .onSuccess { playbackGeneration = it }
                .exceptionOrNull()
        videoAvailableNotified.set(false)
        videoOutputStallTask?.let(mainHandler::removeCallbacks)
        videoOutputStallTask = null
        val previousVideoFilter = videoFilter
        val previousAudioFilter = audioFilter
        val previousSubtitleFilter = subtitleFilter
        val previousSuperimposeFilter = superimposeFilter
        videoFilter = null
        audioFilter = null
        subtitleFilter = null
        superimposeFilter = null
        Log.i(LogTags.TIS, "PLAYBACK_STOP_PHASE sessionId=$sessionId generation=$playbackGeneration phase=FILTERS")
        closeFilter(previousVideoFilter)
        closeFilter(previousAudioFilter)
        closeFilter(previousSubtitleFilter?.filter, previousSubtitleFilter?.input)
        closeFilter(previousSuperimposeFilter?.filter, previousSuperimposeFilter?.input)
        executor.discardDataCallbacks()
        Log.i(LogTags.TIS, "PLAYBACK_STOP_PHASE sessionId=$sessionId generation=$playbackGeneration phase=MEDIASYNC")
        val sync = mediaSync
        videoDecoder?.stopRenderSubmissions(sync)
        if (sync !=
            null
        ) {
            // Codec停止より先に入力待機を解除し、借用中のPCM bufferを返却可能にする。
            runCatching { sync.setPlaybackParams(PlaybackParams().setSpeed(0.0f)) }
            resourceCleanup.releaseOwned("MediaSync flush", sync) { sync.flush() }
            runCatching { sync.setCallback(null, null) }
            runCatching { sync.setOnErrorListener(null, null) }
        }
        mediaSync = null
        sync?.let { previous ->
            // Surface切断が失敗してもMediaSync.releaseは必ず試行する。
            // release成功なら旧Surface接続も終端するので切断のみのretryを破棄する。
            resourceCleanup.releaseOwned("MediaSync出力切断", previous) { previous.setSurface(null) }
            mediaSyncReleasePending = true
            resourceCleanup.release("MediaSync") {
                previous.release()
                resourceCleanup.completeOwnedBy(previous)
                mediaSyncReleasePending = false
            }
        }
        if (mediaSyncReleasePending) resourceCleanup.requireComplete()
        Log.i(LogTags.TIS, "PLAYBACK_STOP_PHASE sessionId=$sessionId generation=$playbackGeneration phase=AUDIO_OUTPUTS")
        releaseOutstandingAudioOutputs()
        Log.i(LogTags.TIS, "PLAYBACK_STOP_PHASE sessionId=$sessionId generation=$playbackGeneration phase=VIDEO_DECODER")
        videoDecoder?.close()
        Log.i(LogTags.TIS, "PLAYBACK_STOP_PHASE sessionId=$sessionId generation=$playbackGeneration phase=AUDIO_DECODER")
        audioDecoder?.close()
        videoDecoder = null
        audioDecoder = null
        waitingAvailabilityArm =
            null
        mediaSyncInputSurface?.let { previous -> resourceCleanup.release("MediaSync入力Surface") { previous.release() } }
        mediaSyncInputSurface = null
        Log.i(LogTags.TIS, "PLAYBACK_STOP_PHASE sessionId=$sessionId generation=$playbackGeneration phase=AUDIO_TRACK")
        releaseAudioTrack()
        mediaSyncStarted = false
        mediaSyncSurfaceFailed = false
        videoAvailabilityMode = null
        videoInputQueued = false
        audioInputQueued =
            false
        videoPathExpected = false
        audioPathExpected = false
        activeChannel = null
        activeTuner = null
        activeSelection = null
        ptsEpochCoordinator.reset()
        completeStopAfterResourceRelease(
            unregister = {
                if (resourceActivityReported) {
                    ChannelScanManager.unregisterPlaybackPipeline(sessionContext)
                    resourceActivityReported = false
                }
            },
            requireCleanupComplete = resourceCleanup::requireComplete,
            generationFailure = generationFailure,
        )
        Log.i(LogTags.TIS, "PLAYBACK_STOP_COMPLETE sessionId=$sessionId generation=$playbackGeneration")
    }

    private fun nextPlaybackGenerationOrFence(): Long {
        check(playbackGeneration != EXHAUSTED_PLAYBACK_GENERATION) { "再生generationは既に枯渇しています" }
        return try {
            RuntimeIdentity.nextLong(playbackGeneration, "再生generation")
        } catch (error: IllegalStateException) {
            playbackGeneration = EXHAUSTED_PLAYBACK_GENERATION
            throw error
        }
    }

    private fun allocateAudioBufferId(): Int {
        // 同じMediaSyncへ配送済みのcallback寿命を追跡する第二台帳は作らず、同一sync内では再利用しない。
        val next = RuntimeIdentity.nextInt(nextAudioBufferId, "MediaSync音声buffer")
        check(next > 0) { "MediaSync音声buffer IDは正でなければなりません" }
        nextAudioBufferId = next
        return next
    }

    private fun releaseOutstandingAudioOutputs() {
        outstandingAudioOutputs.keys.toList().forEach(::releaseAudioOutput)
        clearAudioBackpressureIfDrained()
    }

    private fun closeFilter(
        filter: Filter?,
        owner: CaptionInput? = null,
    ) {
        if (filter == null) return
        runCatching { filter.stop() }.onFailure { Log.w(LogTags.TIS, "AV filter stop に失敗しました", it) }
        resourceCleanup.releaseOwned("AV/PES Filter", owner, filter::close)
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    private fun emitUnavailableForGeneration(
        generation: Long,
        reason: PlaybackUnavailableReason,
        detail: String = "",
    ) {
        if (generation !=
            playbackGeneration
        ) {
            return
        }
        Log.w(
            LogTags.TIS,
            "映像を利用できません inputId=$inputId sessionId=$sessionId reason=$reason " +
                "detail=$detail generation=$generation ${decoderFlowSummary()}",
        )
        onVideoUnavailable(PlaybackUnavailable(reason, detail, generation))
    }

    private fun emitUnavailable(
        reason: PlaybackUnavailableReason,
        detail: String = "",
    ) = emitUnavailableForGeneration(playbackGeneration, reason, detail)

    fun release() {
        if (executor.isShutdown) return
        released.set(true)
        wakeBlockedVideoOutputBeforeStop()
        runOnPlaybackExecutorBlocking(cleanup = true) {
            captionManagementExpiryTasks.keys.toList().forEach(::cancelCaptionManagementExpiry)
            // 解放失敗時は既存ownerとrender workerを維持し、未解放義務を再試行できるようにする。
            stopOnPlaybackExecutor()
            resourceCleanup.requireComplete()
            executor.shutdownNow()
            codecCallbackThread.quitSafely()
            videoRenderThread.quitSafely()
        }
    }

    override fun close() = release()

    // 同じ状態・境界を扱う操作群を一つの所有者に保つ。
    @Suppress("TooManyFunctions")
    companion object {
        // Android 15 MediaCodec::onReleaseOutputBuffer: obsolete Surface の NO_INIT。
        private const val CODEC_RENDER_NO_INIT = -19

        private const val CODEC_UNKNOWN_ERROR = Int.MIN_VALUE
        private const val EXHAUSTED_PLAYBACK_GENERATION = -1L

        private const val PLAYBACK_CONTROL_WAIT_MS = 5_000L

        internal fun decodedVideoFormatInfo(
            kind: VideoCodecKind,
            format: MediaFormat,
        ): VideoFormatInfo? =
            runCatching {
                val width = format.getInteger(MediaFormat.KEY_WIDTH)
                val height = format.getInteger(MediaFormat.KEY_HEIGHT)
                require(width > 0 && height > 0)
                val cropKeys = listOf("crop-left", "crop-right", "crop-top", "crop-bottom")
                val hasCrop = cropKeys.any(format::containsKey)
                require(!hasCrop || cropKeys.all(format::containsKey))
                val left = if (hasCrop) format.getInteger("crop-left") else 0
                val right = if (hasCrop) format.getInteger("crop-right") else width - 1
                val top = if (hasCrop) format.getInteger("crop-top") else 0
                val bottom = if (hasCrop) format.getInteger("crop-bottom") else height - 1
                require(left in 0 until width && right in left until width)
                require(top in 0 until height && bottom in top until height)
                VideoFormatInfo(kind.streamType, kind.mime, right - left + 1, bottom - top + 1)
            }.getOrNull()

        // current outputのruntime失敗を既存decoder失敗通知へ渡し、data workerへ漏らさない。
        @Suppress("TooGenericExceptionCaught")
        internal fun completeCurrentDecoderOutputAction(
            onFailure: (RuntimeException) -> Unit,
            action: () -> Unit,
        ) {
            try {
                action()
            } catch (error: RuntimeException) {
                onFailure(error)
            }
        }

        internal fun completeDecoderRelease(
            cleanup: ResourceCleanup,
            release: () -> Unit,
            completeOutputs: () -> Unit,
        ) {
            cleanup.release("decoder") {
                release()
                completeOutputs()
            }
        }

        private fun isCodecReclaim(error: Throwable?): Boolean =
            error is MediaCodec.CodecException && error.errorCode == MediaCodec.CodecException.ERROR_RECLAIMED

        // 一度返却を拒まれたindexは、同じ貸出しへの再試行を登録せず親Codecで回収する。
        internal fun releaseDecoderOutput(
            isReclaimed: () -> Boolean = { false },
            onReclaimed: (MediaCodec.CodecException) -> Unit = {},
            release: () -> Unit,
        ): Result<Unit> {
            if (isReclaimed()) return Result.success(Unit)
            return runCatching(release).onFailure { error ->
                if (error is MediaCodec.CodecException && isCodecReclaim(error)) onReclaimed(error)
                Log.w(LogTags.TIS, "MediaCodec出力bufferの返却に失敗しました", error)
            }
        }

        internal fun completeStopAfterResourceRelease(
            unregister: () -> Unit,
            requireCleanupComplete: () -> Unit,
            generationFailure: Throwable?,
        ) {
            requireCleanupComplete()
            unregister()
            if (generationFailure != null) throw generationFailure
        }

        // codec/framework実行失敗を元generationの再生不可通知へ変換する境界。
        @Suppress("TooGenericExceptionCaught")
        internal fun completePlaybackFailureAction(
            originGeneration: Long,
            onUnavailable: (PlaybackUnavailable) -> Unit,
            action: () -> Unit,
        ) {
            try {
                action()
            } catch (error: RuntimeException) {
                // stopは既にgenerationを更新し得る。Sessionが保持する元世代へ通知する。
                onUnavailable(
                    PlaybackUnavailable(
                        PlaybackUnavailableReason.PLAYBACK_RECOVERY_FAILED,
                        error.message.orEmpty(),
                        originGeneration,
                    ),
                )
            }
        }

        // 境界呼出しの失敗を漏らさず扱い、既存の診断・解放・失敗伝播へ渡す。
        @Suppress("TooGenericExceptionCaught")
        internal fun preparePlaybackResource(
            prepare: () -> Unit,
            commit: () -> Unit,
            rollback: () -> Unit,
        ) {
            try {
                prepare()
                commit()
            } catch (error: RuntimeException) {
                try {
                    rollback()
                } catch (cleanup: RuntimeException) {
                    error.addSuppressed(cleanup)
                }
                throw error
            }
        }

        internal fun audioTrackDualMonoMode(presentation: DualMonoPresentation): Int =
            when (presentation) {
                DualMonoPresentation.MAIN -> AudioTrack.DUAL_MONO_MODE_LL
                DualMonoPresentation.SUB -> AudioTrack.DUAL_MONO_MODE_RR
                DualMonoPresentation.MAIN_SUB -> AudioTrack.DUAL_MONO_MODE_LR
            }

        fun shouldTriggerFirstFrameTimeout(
            timeoutGeneration: Long,
            currentGeneration: Long,
            alreadyNotified: Boolean,
        ): Boolean = timeoutGeneration == currentGeneration && !alreadyNotified

        internal fun backpressureDeadlineReached(
            startedAtMs: Long,
            nowMs: Long,
            deadlineMs: Long,
        ): Boolean = deadlineMs > 0L && nowMs >= startedAtMs && nowMs - startedAtMs >= deadlineMs

        internal fun isAuthoritativePtsValid(pts90k: Long?): Boolean = pts90k != null && pts90k in 0..PTS_MASK

        // 不正rangeを発生点で分類し、呼出元が既存counterと資源解放を扱う。
        @Suppress("ReturnCount")
        internal fun mediaEventBoundsDecision(
            offset: Long,
            dataLength: Long,
            mappedCapacity: Long,
        ): MediaEventBoundsDecision {
            if (offset <
                0L ||
                dataLength <= 0L
            ) {
                return MediaEventBoundsDecision.MALFORMED
            }
            val end =
                offset + dataLength
            if (end <
                offset
            ) {
                return MediaEventBoundsDecision.MALFORMED
            }
            if (offset > Int.MAX_VALUE.toLong() ||
                dataLength > Int.MAX_VALUE.toLong()
            ) {
                return MediaEventBoundsDecision.OVERSIZED
            }
            if (end >
                mappedCapacity
            ) {
                return MediaEventBoundsDecision.OUT_OF_BOUNDS
            }
            return MediaEventBoundsDecision.ACCEPT
        }

        // 本番Filter設定と試験で同じstream_type対応表を照合する。
        @Suppress("MagicNumber")
        internal fun audioFilterStreamType(streamType: Int): Int =
            when (streamType) {
                0x03 -> AvSettings.AUDIO_STREAM_TYPE_MPEG1
                0x04 -> AvSettings.AUDIO_STREAM_TYPE_MPEG2
                0x0f -> AvSettings.AUDIO_STREAM_TYPE_AAC_ADTS
                else -> AvSettings.AUDIO_STREAM_TYPE_UNDEFINED
            }

        private const val AV_FILTER_BUFFER_BYTES = 16 * 1024 * 1024L
        private const val SUBTITLE_FILTER_BUFFER_BYTES = 256 * 1024L
        private const val MAX_SUBTITLE_PES_BYTES = 256 * 1024
        private const val PES_STREAM_ID_PRIVATE_STREAM_1 = 0xbd
        private const val PES_STREAM_ID_PRIVATE_STREAM_2 = 0xbf
        private const val DATA_IDENTIFIER_CAPTION = 0x80
        private const val DATA_IDENTIFIER_SUPERIMPOSE = 0x81
        private const val CAPTION_PRIVATE_STREAM_ID = 0xff
        // 診断の間引きと異常値の表示閾値であり、データ受付・再生の予算ではない。

        private const val NANOS_PER_MICROSECOND = 1_000L
        private const val AUDIO_DIAGNOSTIC_SAMPLE_INTERVAL = 32L
        private const val AUDIO_DIAGNOSTIC_SLOW_US = 100_000L

        private const val ADTS_LC_PROFILE = 1
        private const val MAX_ADTS_EVENT_BYTES = (1 shl 13) - 1
        private const val DEFAULT_AUDIO_SAMPLE_RATE = 48_000
        private const val DEFAULT_AUDIO_CHANNEL_COUNT = 2
        private const val FIRST_FRAME_TIMEOUT_MS = 10_000L
        private const val SERVICE_TYPE_DIGITAL_AUDIO = 0x02
        private const val KIB = 1024
        private const val MIB = 1024 * KIB
        private const val PTS_MODULUS = 1L shl 33
        private const val PTS_HALF = 1L shl 32
        private const val PTS_MASK = PTS_MODULUS - 1L
        private const val VIDEO_OUTPUT_STALL_TIMEOUT_MS = 6_000L
    }
}
