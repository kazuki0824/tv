package com.maleicacid.tvinput.tis

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.media.tv.TvContentRating
import android.media.tv.TvContract
import android.media.tv.TvInputManager
import android.media.tv.TvInputService
import android.media.tv.TvTrackInfo
import android.media.tv.tuner.frontend.OnTuneEventListener
import android.net.Uri
import android.os.Bundle
import android.view.Surface
import android.view.View
import com.maleicacid.tvinput.aribsi.AribRatingMapper
import com.maleicacid.tvinput.aribsi.AribService
import com.maleicacid.tvinput.aribsi.AribSiEngine
import com.maleicacid.tvinput.aribsi.ProgramPublishSnapshot
import com.maleicacid.tvinput.aribsi.SectionIngestController
import com.maleicacid.tvinput.aribsi.SiDiscoveryProfile
import com.maleicacid.tvinput.aribsi.SiParseStatus
import com.maleicacid.tvinput.common.CaptionTimestamp
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.common.TsPid
import com.maleicacid.tvinput.db.ChannelRecord
import java.util.concurrent.CompletableFuture
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference

// 同じ所有者の状態と解放順を維持し、行数だけを理由に責務を分割しない。
// 同じ状態・境界を扱う操作群を一つの所有者に保つ。
@Suppress("LargeClass", "TooManyFunctions")
class MaleicacidLiveSession(
    serviceContext: Context,
    private val sessionContext: Context,
    inputId: String,
    private val sessionId: String,
) : TvInputService.Session(sessionContext) {
    private val appContext = serviceContext.applicationContext
    private val tvInputManager: TvInputManager? = appContext.getSystemService(TvInputManager::class.java)
    private val aribSiEngine = AribSiEngine(serviceContext)
    private val sectionIngestController = SectionIngestController(aribSiEngine)

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    private val tunerController = TunerController(serviceContext, inputId, sessionId = sessionId, sessionContext = sessionContext)
    private val casController =
        CasController(mediaCasFactory = FrameworkMediaCasBridgeFactory(serviceContext, sessionId))
    private val currentProgramRatingResolver = CurrentProgramRatingResolver(appContext, inputId)
    private val releaseOnce = AtomicBoolean(false)
    private val releaseScheduleLock = Any()
    private var releaseScheduled = false
    private var releaseRetryRequested = false
    private val controlStalled = AtomicBoolean(false)
    private val sectionReturnWaiters = mutableSetOf<(Long?) -> Unit>()
    private var tunerReturned = false

    private var filterRetry: CompletableFuture<*>? = null
    private var filterRetryUsed = false
    private var retryPendingPids = emptySet<TsPid>()
    private var releaseCleanup: ResourceCleanup? = null
    private var parentalReceiverRegistered = false

    // 完全登録の印ではなく、部分成功も含めたunregister義務。登録失敗はaccepted tune失敗で回収する。
    private var programObserverRegistered = false
    private val programProviderDirty = AtomicBoolean(false)
    private val programRatingRefreshQueued = AtomicBoolean(false)
    private val programPublisher =
        LiveProgramPublisher(
            serviceContext,
            inputId,
            releaseOnce,
            programProviderDirty,
            onOutdated = { input ->
                enqueueSessionAction(control = true) {
                    if (input.tuneGeneration == currentGeneration && currentService == input.service) {
                        requestSiRefresh(input.tuneGeneration)
                    }
                }
            },
        ) { input ->
            enqueueSessionAction(control = true) {
                if (input.tuneGeneration == currentGeneration && currentService == input.service) {
                    reevaluateProviderRating()
                }
            }
        }
    private val programProviderObserver =
        object : android.database.ContentObserver(null) {
            override fun onChange(selfChange: Boolean) {
                programProviderDirty.set(true)
                if (releaseOnce.get() || !programRatingRefreshQueued.compareAndSet(false, true)) return
                sessionExecutor.executeOrderedCallback(releaseOnce::get, ::handleSubmissionFailure) {
                    programRatingRefreshQueued.set(false)
                    reevaluateProviderRating()
                }
            }
        }

    private val sessionExecutor =
        LifecycleSerialExecutor(
            "maleicacid-live-session-$sessionId",
            maxPendingDataTasks = SESSION_MAX_PENDING_DATA_TASKS,
        )
    private val siRefreshQueued = AtomicBoolean(false)
    private val siRefreshPending = AtomicReference<SiRefreshRequest?>(null)

    private data class SiRefreshRequest(
        val generation: Long,
        val requestedNs: Long,
    )

    private val tuneRequestLock = Any()
    private var pendingTuneUri: Uri? = null
    private var tuneRequestQueued = false

    private var surface: Surface? = null
    private var currentChannelUri: Uri? = null
    private var currentService: ServiceKey? = null
    private var currentRatingProfile: AribRatingMapper.BroadcastProfile = AribRatingMapper.BroadcastProfile.UNRESOLVED
    private var currentGeneration: Long = 0L
    private var captionEnabled: Boolean = false
    private var streamVolume: Float = 1.0f
    private var playbackState: PlaybackStartState = PlaybackStartState.Idle

    // 同時に一件の再開予約だけを保持し、取消・実行後は後の障害を受け付ける。
    private var playbackRetryTask: PlaybackRetryTask? = null

    private class PlaybackRetryTask(
        val diagnostic: String,
        private val runTask: (PlaybackRetryTask) -> Unit,
    ) : Runnable {
        override fun run() = runTask(this)
    }

    // セクション更新ごとの重複ログを抑える診断用の最終出力値.判定の正本ではない。
    private var lastPlaybackGateDiagnostic: String? = null
    private var latestLiveSnapshot: com.maleicacid.tvinput.aribsi.LivePlaybackSnapshot? = null
    private val latestService: AribService?
        get() = latestLiveSnapshot?.services?.firstOrNull { it.serviceKey == currentService }
    private val latestVideoMetadataByProgramKey = linkedMapOf<String, ProgramVideoMetadataPolicy.Observation>()
    private var videoTrackFormat: Pair<Long, PlaybackPipeline.VideoFormatInfo>? = null
    private var preferredAudioTrackId: String? = null
    private var audioFallbackDisabled: Boolean = false
    private var dualMonoPresentation: PlaybackPipeline.DualMonoPresentation = PlaybackPipeline.DualMonoPresentation.MAIN
    private var frontendSignalUnavailable: Boolean = false
    private var selectedSubtitleIntent: TunerController.SubtitleIntent? = null
    private var publishedSubtitleTrackId: String? = null
    private var subtitleExplicitlyDisabled: Boolean = false
    private var publishedTracks: Set<TvTrackInfo> = emptySet()
    private val captionOverlayView = CaptionOverlayView(appContext)
    private val captionController =
        AribCaptionController(
            captionOverlayView,
            mediaClock = { tunerController.currentMediaClockSnapshot() },
        )

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    private val superimposeController =
        AribCaptionController(
            captionOverlayView,
            { tunerController.currentMediaClockSnapshot() },
            overlayLayerId = "superimpose",
            allowNoPts = true,
            broadcastDeadline = { statementTime, generation -> tunerController.broadcastDeadlineUntil(statementTime, generation) },
        )
    private val temporaryUnblocks = TemporaryContentUnblocks()
    private val unblockTimerHandler = android.os.Handler(android.os.Looper.getMainLooper())
    private var unblockExpiryTask: Runnable? = null
    private var lastParentalAccessState: ParentalAccessState = ParentalAccessState.UNKNOWN
    private var lastBlockedRating: TvContentRating? = null
    private var lastAllowedProgram: CurrentProgramRatingResolver.CurrentProgramRatingSet? = null

    private enum class ParentalAccessState {
        UNKNOWN,
        ALLOWED,
        ALLOWED_BEFORE_SDT,
        BLOCKED,
        ;

        fun allowsPlayback(): Boolean = this == ALLOWED || this == ALLOWED_BEFORE_SDT
    }

    private sealed class ContentAccessDecision {
        data class Block(
            val rating: TvContentRating,
        ) : ContentAccessDecision()

        sealed class Allow(
            val beforeSdt: Boolean,
        ) : ContentAccessDecision() {
            object Confirmed : Allow(beforeSdt = false)

            object BeforeSdt : Allow(beforeSdt = true)
        }

        object AwaitCurrentRating : ContentAccessDecision()

        data class HoldPrevious(
            val reason: String,
        ) : ContentAccessDecision()
    }

    private val parentalControlReceiver =
        object : BroadcastReceiver() {
            override fun onReceive(
                context: Context?,
                intent: Intent?,
            ) {
                enqueueSessionAction { reevaluateParentalControls() }
            }
        }

    init {
        tunerController.setSectionIngestController(sectionIngestController)
        tunerController.setCasController(casController)
        tunerController.setOnSectionIngestedCallback { _, _, generation -> requestSiRefresh(generation) }
        tunerController.setPlaybackCallbacks(
            onVideoAvailable = { generation ->
                enqueueVideoCallback("AVAILABLE", generation) { handleFirstFrameAvailable(generation) }
            },
            onVideoUnavailable = { reason ->
                enqueueVideoCallback("UNAVAILABLE", reason.generation) { handlePlaybackUnavailable(reason) }
            },
        )
        tunerController.setOnVideoFormatDiscoveredCallback { generation, info ->
            enqueueSessionAction { updateCurrentProgramVideoMetadata(generation, info) }
        }
        tunerController.setOnCaptionInputStartedCallback { generation, input ->
            sessionExecutor.executeOrderedCallback(releaseOnce::get, ::handleSubmissionFailure) {
                if (generation != currentGeneration) return@executeOrderedCallback
                val wanted = selectedSubtitleIntent ?: return@executeOrderedCallback
                if (wanted.input != null || !input.stream.sameCaptionSource(wanted.stream)) {
                    return@executeOrderedCallback
                }
                // 通知が遅れたときも、最初の実入力へだけ結び付ける。既に退役していれば通常の選択に戻す。
                selectedSubtitleIntent = wanted.copy(input = input)
                latestService?.let(::updateTracks)
            }
        }
        tunerController.setOnSubtitleContinuityLostCallback { generation, trackId, input ->
            onSubtitleInputInvalidated(generation, trackId, input)
        }
        tunerController.setOnSubtitlePesCallback(
            { generation, trackId, input ->
                onSubtitleInputInvalidated(generation, trackId, input, managementExpired = true)
            },
            ::onSubtitlePes,
        )
        tunerController.setOnBroadcastClockUpdatedCallback {
            superimposeController.onBroadcastClockChanged()
        }
        tunerController.setOnPlaybackGenerationRestartedCallback { restart ->
            enqueueSessionAction { handlePlaybackGenerationRestart(restart) }
        }
        tunerController.setOnTunerResourceLostCallback { tuneGeneration ->
            enqueueSessionAction { handleTunerResourceLost(tuneGeneration) }
        }
        tunerController.setOnTuneEventCallback { tuneGeneration, event ->
            enqueueSessionAction { handleFrontendTuneEvent(tuneGeneration, event) }
        }
        superimposeController.setEnabled(true)
        runCatching { setOverlayViewEnabled(true) }
        ChannelScanManager.registerLiveSession(this)
        registerParentalControlReceiver()
    }

    private fun onSubtitleInputInvalidated(
        generation: Long,
        trackId: String,
        input: PlaybackPipeline.CaptionInput,
        managementExpired: Boolean = false,
    ) {
        enqueueSessionAction {
            if (!input.isCurrent) return@enqueueSessionAction
            val acceptsGeneration = PlaybackStartTransitions.acceptsGeneration(playbackState, generation)
            if (acceptsGeneration) {
                val sourceId = trackId.takeIf { managementExpired }
                if (trackId.startsWith("superimpose:")) {
                    superimposeController.flushForSubtitleContinuityLoss(sourceId)
                } else {
                    captionController.flushForSubtitleContinuityLoss(sourceId)
                }
            }
            // 管理の失効は字幕入力に属し、映像・音声の停止中も公開言語に反映する。
            latestService?.let(::updateTracks)
        }
    }

    // 配送元の世代、管理の受理、本文とその時刻を同じ通知で受け取る。
    @Suppress("LongParameterList")
    private fun onSubtitlePes(
        generation: Long,
        input: PlaybackPipeline.CaptionInput,
        pesData: ByteArray,
        timestamp: CaptionTimestamp,
        broadcastStatementTime: AribBroadcastClock.StatementTime?,
        managementReceived: Boolean,
    ) {
        enqueueSessionAction {
            if (!input.isCurrent) return@enqueueSessionAction
            val acceptsGeneration = PlaybackStartTransitions.acceptsGeneration(playbackState, generation)
            // Rust字幕JNIが確定した管理言語は、AV停止後に通知が届いても公開する。
            if (managementReceived) latestService?.let(::updateTracks)
            if (acceptsGeneration) {
                val trackId = input.sourceId
                if (trackId.startsWith("superimpose:")) {
                    if (broadcastStatementTime != null) {
                        superimposeController.onBroadcastTimedPesData(trackId, pesData, broadcastStatementTime)
                    } else {
                        superimposeController.onPesData(trackId, pesData, timestamp)
                    }
                } else {
                    captionController.onPesData(trackId, pesData, timestamp)
                }
            }
        }
    }

    // 未開始・解放済みの同期要求は待たずに拒否する。
    @Suppress("ReturnCount")
    private fun runSessionControl(
        onNotStarted: (() -> Unit)? = null,
        action: () -> Boolean,
    ): Boolean {
        if (releaseOnce.get()) return false
        if (controlStalled.get() && !sessionExecutor.isOwnerThread()) {
            if (onNotStarted != null) enqueueSessionAction(control = true, action = onNotStarted)
            return false
        }
        return runCatching {
            sessionExecutor.callControl(SESSION_CONTROL_WAIT_MS) { !releaseOnce.get() && action() }
        }.onFailure { error ->
            when (error) {
                is ControlResultUnknownException -> {
                    onRelease()
                }

                is ControlNotStartedException -> {
                    // 未開始の表示先変更は順序を保って復帰後に適用する。
                    // それ以外の同期要求で同じ待ちを繰り返さない。
                    controlStalled.set(true)
                    enqueueSessionAction(control = true) {
                        try {
                            onNotStarted?.invoke()
                        } finally {
                            controlStalled.set(false)
                        }
                    }
                }
            }
        }.getOrDefault(false)
    }

    private fun enqueueSessionAction(
        control: Boolean = false,
        action: () -> Unit,
    ) {
        sessionExecutor.executeCallback(
            control = control,
            isReleased = releaseOnce::get,
            onFailure = ::handleSubmissionFailure,
            action = action,
        )
    }

    private fun handleSubmissionFailure(error: RuntimeException) {
        if (!releaseOnce.compareAndSet(false, true)) return
        android.util.Log.w(com.maleicacid.tvinput.common.LogTags.TIS, "session owner投入失敗: 同じownerで解放します", error)
        sessionExecutor.executeTerminalCleanup {
            runCatching {
                try {
                    notifyVideoUnavailable(TvInputManager.VIDEO_UNAVAILABLE_REASON_UNKNOWN)
                } finally {
                    onRelease()
                }
            }.onFailure { android.util.Log.w(com.maleicacid.tvinput.common.LogTags.TIS, "投入失敗の後片付けを再試行まで保持します", it) }
        }
    }

    private fun enqueueVideoCallback(
        event: String,
        generation: Long,
        action: () -> Unit,
    ) {
        val queuedNs = System.nanoTime()
        enqueueSessionAction {
            val waitNs = System.nanoTime() - queuedNs
            val tag = com.maleicacid.tvinput.common.LogTags.TIS
            if (android.util.Log.isLoggable(tag, android.util.Log.DEBUG)) {
                android.util.Log.d(
                    tag,
                    "SESSION_VIDEO_CALLBACK sessionId=$sessionId generation=$generation " +
                        "event=$event ownerWaitNs=$waitNs",
                )
            }
            action()
        }
    }

    private fun requestSiRefresh(generation: Long) {
        if (releaseOnce.get()) return
        if (siRefreshPending.get() == null) {
            siRefreshPending.compareAndSet(null, SiRefreshRequest(generation, System.nanoTime()))
        }
        enqueuePendingSiRefresh()
    }

    private fun enqueuePendingSiRefresh() {
        if (releaseOnce.get() || siRefreshPending.get() == null) return
        if (!siRefreshQueued.compareAndSet(false, true)) return
        sessionExecutor.executeCallback(
            isReleased = releaseOnce::get,
            onFailure = { error ->
                siRefreshQueued.set(false)
                handleSubmissionFailure(error)
            },
        ) {
            val request = siRefreshPending.getAndSet(null)
            val startedNs = System.nanoTime()
            val executionGeneration = currentGeneration
            try {
                if (request != null) refreshDynamicSiAndCasFilters()
            } finally {
                val elapsedNs = System.nanoTime() - startedNs
                siRefreshQueued.set(false)
                val tag = com.maleicacid.tvinput.common.LogTags.TIS
                if (request != null && android.util.Log.isLoggable(tag, android.util.Log.DEBUG)) {
                    val ownerWaitNs =
                        if (request.generation == executionGeneration) startedNs - request.requestedNs else null
                    android.util.Log.d(
                        tag,
                        "SESSION_SI_REFRESH sessionId=$sessionId tuneGeneration=$executionGeneration " +
                            "requestGeneration=${request.generation} ownerWaitNs=$ownerWaitNs runNs=$elapsedNs",
                    )
                }
                enqueuePendingSiRefresh()
            }
        }
    }

    override fun onSetSurface(surface: Surface?): Boolean =
        runSessionControl(onNotStarted = {
            if (surface == null || surface.isValid) onSetSurfaceOnSessionExecutor(surface)
        }) { onSetSurfaceOnSessionExecutor(surface) }

    private fun onSetSurfaceOnSessionExecutor(surface: Surface?): Boolean {
        this.surface = surface
        tunerController.setSurface(surface)
        tracePlaybackGate(if (surface == null) "SURFACE_DETACHED" else "SURFACE_ATTACHED")
        // 現在の再生世代にboundされた選択を優先し、SI一時未取得で予約を失効させない。
        val signature =
            when (val state = playbackState) {
                is PlaybackStartState.Starting -> state.signature
                is PlaybackStartState.WaitingFirstOutput -> state.signature
                is PlaybackStartState.Started -> state.signature
                is PlaybackStartState.Failed -> state.signature
                PlaybackStartState.Idle, PlaybackStartState.Stopped -> null
            }
        val audioOnly =
            signature?.takeIf { it.serviceKey == currentService }?.let { it.videoPid == null && it.audioPid != null }
                ?: PlaybackPolicy.isAudioOnlyService(latestService?.serviceType)
        if (audioOnly) {
            if (playbackState !is PlaybackStartState.Started && playbackRetryTask == null) {
                refreshDynamicSiAndCasFilters()
            }
            return true
        }
        cancelPlaybackRetry()
        if (surface?.isValid != true) {
            playbackState = PlaybackStartState.Stopped
            tunerController.stopPlayback()
            beginCaptionPresentationGeneration(-1L, false)
            // 表示先の返却は再生障害ではない。実障害の通知は既存の失敗経路に委ねる。
        } else {
            playbackState = PlaybackStartState.Idle
            refreshDynamicSiAndCasFilters()
        }
        return true
    }

    override fun onCreateOverlayView(): View = captionOverlayView

    override fun onSetStreamVolume(volume: Float) {
        enqueueSessionAction(control = true) { onSetStreamVolumeOnSessionExecutor(volume) }
    }

    private fun onSetStreamVolumeOnSessionExecutor(volume: Float) {
        streamVolume = volume.coerceIn(0.0f, 1.0f)
        tunerController.setStreamVolume(streamVolume)
    }

    override fun onSetCaptionEnabled(enabled: Boolean) {
        enqueueSessionAction(control = true) {
            captionEnabled = enabled
            captionController.setEnabled(enabled)
            if (!currentServicePolicy().registrationReady) return@enqueueSessionAction
            latestService?.let {
                updateSubtitleSelection(
                    tunerController.tracksFor(it.streams, currentDefaultComponentGroupTags(it.serviceKey)),
                    it,
                )
            }
        }
    }

    override fun onTune(channelUri: Uri?): Boolean {
        if (channelUri == null || releaseOnce.get()) return false
        synchronized(tuneRequestLock) {
            pendingTuneUri = channelUri
            return scheduleLatestTuneRequestLocked()
        }
    }

    private fun scheduleLatestTuneRequestLocked(): Boolean {
        val released = releaseOnce.get()
        if (released) {
            pendingTuneUri = null
        }
        val queued =
            when {
                released -> {
                    false
                }

                tuneRequestQueued -> {
                    true
                }

                else -> {
                    tuneRequestQueued = true
                    runCatching {
                        enqueueSessionAction(control = true) { processLatestTuneRequest() }
                        true
                    }.onFailure {
                        tuneRequestQueued = false
                        pendingTuneUri = null
                    }.getOrDefault(false)
                }
            }
        return queued
    }

    private fun processLatestTuneRequest() {
        val channelUri =
            synchronized(tuneRequestLock) {
                pendingTuneUri.also { pendingTuneUri = null }
            }
        try {
            if (channelUri != null && !releaseOnce.get()) {
                runCatching { onTuneOnSessionExecutor(channelUri) }
                    .onFailure { failure -> handleAcceptedTuneFailure(channelUri, failure) }
            }
        } finally {
            val reschedule =
                synchronized(tuneRequestLock) {
                    tuneRequestQueued = false
                    pendingTuneUri != null && !releaseOnce.get()
                }
            if (reschedule) {
                synchronized(tuneRequestLock) {
                    scheduleLatestTuneRequestLocked()
                }
            }
        }
    }

    private fun handleAcceptedTuneFailure(
        channelUri: Uri,
        failure: Throwable,
    ) = handleAcceptedTuneFailure(channelUri, failure, retry = false)

    private fun handleAcceptedTuneFailure(
        channelUri: Uri,
        failure: Throwable,
        retry: Boolean,
    ) {
        synchronized(tuneRequestLock) {
            if (releaseOnce.get()) return
            val canPreserveReplacement =
                when (failure) {
                    is RetriedTuneRejected -> true
                    is TunerController.SectionOpenDenied -> failure.rollbackCompleted
                    is TunerController.InitialSectionSetupFailed -> retry && failure.rollbackCompleted
                    else -> false
                }
            if (canPreserveReplacement && pendingTuneUri != null) {
                return
            }
            releaseOnce.set(true)
        }
        runCatching {
            releaseOnSessionExecutor()
            sessionExecutor.shutdown()
        }.onFailure { cleanup ->
            if (cleanup !== failure) failure.addSuppressed(cleanup)
        }
        runCatching {
            notifyVideoUnavailable(TvInputManager.VIDEO_UNAVAILABLE_REASON_UNKNOWN)
        }.onFailure { notification ->
            if (notification !== failure) failure.addSuppressed(notification)
        }
        android.util.Log.w(
            com.maleicacid.tvinput.common.LogTags.TIS,
            "accepted live tuneの非同期初期化に失敗しました uri=$channelUri",
            failure,
        )
    }

    private fun registerProgramProviderObserver() {
        if (programObserverRegistered) return
        val resolver = appContext.contentResolver
        resolver.registerContentObserver(TvContract.Channels.CONTENT_URI, true, programProviderObserver)
        programObserverRegistered = true
        resolver.registerContentObserver(TvContract.Programs.CONTENT_URI, true, programProviderObserver)
    }

    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("ReturnCount")
    private fun onTuneOnSessionExecutor(channelUri: Uri?): Boolean {
        if (channelUri == null) return false
        cancelFilterRetry()
        filterRetryUsed = false
        retryPendingPids = emptySet()
        prepareSessionForTune(channelUri)
        return try {
            tuneLiveChannel(channelUri)
        } catch (denied: TunerController.SectionOpenDenied) {
            if (!denied.rollbackCompleted) throw denied
            retryAfterReturn(channelUri, returningLiveSessions(denied.attemptStartedAtNanos), denied)
            true
        }
    }

    private fun returningLiveSessions(attempt: Long): List<MaleicacidLiveSession> =
        ChannelScanManager.otherLiveSessions(this).filter { peer ->
            if (!peer.releaseOnce.get()) return@filter false
            val controller = peer.tunerController
            // SDK応答から保持への切替で、どちらも未取得に見えない順で読む。
            val opening = controller.sectionFilterOpenInFlight
            val held = controller.hasSectionFilterLease
            val returnedAt = controller.sectionFilterReturnedAtNanos
            opening || held || (returnedAt != null && returnedAt - attempt >= 0)
        }

    private fun hasReturningLiveSession(attempt: Long): Boolean =
        returningLiveSessions(attempt).isNotEmpty() || ChannelScanManager.liveSectionFilterReturnedSince(attempt)

    private fun propagateDynamicDenial(denied: TunerController.SectionOpenDenied): Boolean =
        denied.pid in retryPendingPids || hasReturningLiveSession(denied.attemptStartedAtNanos)

    private fun recordSectionReacquired() {
        if (retryPendingPids.isNotEmpty()) {
            retryPendingPids = tunerController.unopenedSectionPids(retryPendingPids)
        }
    }

    private fun cancelFilterRetry() {
        val previous = filterRetry
        filterRetry = null
        previous?.cancel(false)
    }

    private fun retryAfterReturn(
        uri: Uri,
        returning: List<MaleicacidLiveSession>,
        denied: TunerController.SectionOpenDenied,
        attempt: Long = denied.attemptStartedAtNanos,
    ) {
        val wait = CompletableFuture<Boolean>()
        val remaining = AtomicInteger(returning.size)
        val receiveReturn: (Long?) -> Unit = { returnedAt ->
            if (returnedAt != null && returnedAt - attempt >= 0) {
                wait.complete(true)
            } else if (remaining.decrementAndGet() == 0) {
                wait.complete(false)
            }
        }
        // 一覧から外れたSessionも、取得開始後の返却済み時刻で拾う。
        if (ChannelScanManager.liveSectionFilterReturnedSince(attempt)) {
            wait.complete(true)
        } else {
            if (returning.isEmpty()) throw denied
            for (peer in returning) {
                if (wait.isDone) break
                peer.addSectionReturnWaiter(receiveReturn)
            }
        }
        filterRetryUsed = true
        filterRetry = wait
        wait.orTimeout(SESSION_CONTROL_WAIT_MS, TimeUnit.MILLISECONDS).whenComplete { returned, failure ->
            // 置換・期限切れ・解放では、相手のTuner返却より先に待機登録を解除する。
            returning.forEach { peer -> peer.removeSectionReturnWaiter(receiveReturn) }
            if (wait.isCancelled) return@whenComplete
            enqueueSessionAction(control = true) {
                if (filterRetry !== wait) return@enqueueSessionAction
                filterRetry = null
                completeFilterRetry(uri, denied, returned == true, failure)
            }
        }
    }

    private fun completeFilterRetry(
        uri: Uri,
        denied: TunerController.SectionOpenDenied,
        returned: Boolean,
        failure: Throwable?,
    ) {
        synchronized(tuneRequestLock) {
            if (releaseOnce.get() || pendingTuneUri != null) return
        }
        if (returned) {
            // 再試行は一度だけ。再度の取得拒否も通常の初期化失敗として処理する。
            runCatching { tuneLiveChannel(uri, retry = true) }
                .onFailure { handleAcceptedTuneFailure(uri, it, retry = true) }
        } else {
            if (failure != null) denied.addSuppressed(failure)
            handleAcceptedTuneFailure(uri, denied, retry = true)
        }
    }

    private fun addSectionReturnWaiter(waiter: (Long?) -> Unit) {
        synchronized(sectionReturnWaiters) {
            if (!tunerReturned) {
                sectionReturnWaiters.add(waiter)
                return
            }
        }
        waiter(tunerController.sectionFilterReturnedAtNanos)
    }

    private fun removeSectionReturnWaiter(waiter: (Long?) -> Unit) {
        synchronized(sectionReturnWaiters) { sectionReturnWaiters.remove(waiter) }
    }

    private fun publishTunerReturn() {
        val returnedAt = tunerController.sectionFilterReturnedAtNanos
        if (returnedAt != null) ChannelScanManager.recordLiveSectionFilterReturn(returnedAt)
        val waiters =
            synchronized(sectionReturnWaiters) {
                tunerReturned = true
                sectionReturnWaiters.toList().also { sectionReturnWaiters.clear() }
            }
        waiters.forEach { it(returnedAt) }
    }

    private class RetriedTuneRejected : IllegalStateException("再試行の選局が失敗しました")

    private fun tuneLiveChannel(
        channelUri: Uri,
        retry: Boolean = false,
    ): Boolean {
        val outcome =
            tunerController.tuneForLive(channelUri) { channel ->
                aribSiEngine.reset(
                    when {
                        channel.deliverySystem == ChannelRecord.DELIVERY_SYSTEM_ISDB_T -> SiDiscoveryProfile.ISDB_T
                        channel.satelliteBand == "110CS" -> SiDiscoveryProfile.CS110
                        else -> SiDiscoveryProfile.BS
                    },
                )
                sectionIngestController.resetForTune()
            }
        if (!outcome.success || outcome.channel == null) {
            tracePlaybackGate("TUNE_FAILED result=${outcome.resultCode} detail=${outcome.message}")
            if (retry) throw RetriedTuneRejected()
            notifyVideoUnavailable(TvInputManager.VIDEO_UNAVAILABLE_REASON_UNKNOWN)
            return false
        }
        currentService = outcome.channel.serviceKey
        currentRatingProfile = AribRatingMapper.profileForDeliverySystem(outcome.channel.deliverySystem)
        currentGeneration = outcome.generation
        tracePlaybackGate(
            "TUNE_ACCEPTED delivery=${outcome.channel.deliverySystem} " +
                "serviceType=${outcome.channel.serviceType}",
        )
        if (PlaybackPolicy.isAudioOnlyService(outcome.channel.serviceType)) {
            notifyVideoUnavailable(TvInputManager.VIDEO_UNAVAILABLE_REASON_AUDIO_ONLY)
        }
        refreshDynamicSiAndCasFilters()
        return true
    }

    private fun prepareSessionForTune(
        channelUri: Uri,
        retry: Boolean = false,
    ) {
        if (retry) retractPublishedTracks()
        programPublisher.reset()
        lastPlaybackGateDiagnostic = null
        notifyVideoUnavailable(TvInputManager.VIDEO_UNAVAILABLE_REASON_TUNING)
        playbackState = PlaybackStartState.Idle
        cancelPlaybackRetry()
        currentService = null
        currentRatingProfile = AribRatingMapper.BroadcastProfile.UNRESOLVED
        currentGeneration = 0L
        beginCaptionPresentationGeneration(-1L, false)
        currentChannelUri = channelUri
        latestLiveSnapshot = null
        latestVideoMetadataByProgramKey.clear()
        videoTrackFormat = null
        clearTemporaryUnblocks()
        lastParentalAccessState = ParentalAccessState.UNKNOWN
        lastBlockedRating = null
        lastAllowedProgram = null
        registerProgramProviderObserver()
        if (!retry) {
            preferredAudioTrackId = null
            audioFallbackDisabled = false
            dualMonoPresentation = PlaybackPipeline.DualMonoPresentation.MAIN
            selectedSubtitleIntent = null
            subtitleExplicitlyDisabled = false
        } else {
            // 同じ局の選択希望だけ残す。旧世代の字幕入力やparserは再利用しない。
            selectedSubtitleIntent = selectedSubtitleIntent?.copy(input = null)
        }
        frontendSignalUnavailable = false
        publishedSubtitleTrackId = null
        captionController.setEnabled(captionEnabled)
        captionController.selectTrack(null)
        superimposeController.setEnabled(true)
        superimposeController.selectTrack(null)
        publishedTracks = emptySet()
    }

    private fun mapUnavailableReason(unavailable: PlaybackPipeline.PlaybackUnavailable): Int =
        when (unavailable.reason) {
            PlaybackPipeline.PlaybackUnavailableReason.SURFACE_NOT_SET,
            PlaybackPipeline.PlaybackUnavailableReason.SURFACE_DETACHED,
            PlaybackPipeline.PlaybackUnavailableReason.FIRST_FRAME_TIMEOUT,
            -> TvInputManager.VIDEO_UNAVAILABLE_REASON_BUFFERING

            PlaybackPipeline.PlaybackUnavailableReason.CAS_NO_KEY -> TvInputManager.VIDEO_UNAVAILABLE_REASON_CAS_UNKNOWN

            else -> TvInputManager.VIDEO_UNAVAILABLE_REASON_UNKNOWN
        }

    // 巻き戻しと再試行の境界でSDK・ownerの実行時失敗を既存の選局終端へ渡す。
    @Suppress("TooGenericExceptionCaught")
    private fun refreshDynamicSiAndCasFilters() {
        if (filterRetry != null) return
        try {
            refreshDynamicSiAndCasFiltersOnSessionExecutor()
        } catch (denied: TunerController.SectionOpenDenied) {
            val uri = currentChannelUri ?: throw denied
            val lastDenial = denied.lastCleanDenial()
            if (lastDenial == null) {
                handleAcceptedTuneFailure(uri, denied, retry = filterRetryUsed)
                return
            }
            // CAS更新の拒否処理も成功した場合のみ、選局全体を巻き戻して同じ再試行へ渡す。
            try {
                tunerController.rollbackDynamicSectionDenial(currentGeneration, denied)
                if (!denied.rollbackCompleted || filterRetryUsed) throw denied
                retryPendingPids = denied.deniedPids()
                prepareSessionForTune(uri, retry = true)
                retryAfterReturn(
                    uri,
                    returningLiveSessions(lastDenial.attemptStartedAtNanos),
                    denied,
                    lastDenial.attemptStartedAtNanos,
                )
            } catch (failure: RuntimeException) {
                if (failure !== denied) denied.addSuppressed(failure)
                handleAcceptedTuneFailure(uri, denied, retry = filterRetryUsed)
            }
        }
    }

    // 同じ入力に対する分岐・項目写像を保持し、処理分割による状態の受け渡しを増やさない。
    // 同じ入力と資源寿命を扱う手順を一続きに確認できる形に保つ。
    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    // 境界呼出しの失敗を漏らさず扱い、既存の診断・解放・失敗伝播へ渡す。
    @Suppress("CyclomaticComplexMethod", "ComplexCondition", "LongMethod", "MaxLineLength", "ReturnCount", "TooGenericExceptionCaught")
    private fun refreshDynamicSiAndCasFiltersOnSessionExecutor() {
        val serviceKey = currentService ?: return
        val previouslyPending = initialLiveSiPending(currentServicePolicy())
        val transaction = aribSiEngine.liveControlSnapshot(serviceKey)
        latestLiveSnapshot = transaction
        val service = transaction.services.firstOrNull { it.serviceKey == serviceKey }
        val pmtPids = transaction.pmtPidsFor(serviceKey)
        val decision = currentServicePolicy()
        if (!decision.registrationReady) refreshCurrentProgramRatingState(false)
        // 登録可能と判定したPMT trackは、CA descriptor解決・CAS確立・AV再生開始を待たずに通知する。
        // 不完全／不適格なserviceは広告せず、字幕言語は管理PES受信後だけ追加する。
        if (service == null) {
            superimposeController.selectTrack(null)
            retractPublishedTracks()
        } else {
            updateTracks(service)
        }
        if (playbackState == PlaybackStartState.Idle && previouslyPending && initialLiveSiPending(decision)) {
            // SDT-actualの受理と、同じPIDのSDT-other/BATの受信を混同しない。
            val nitDelivery = if ("NIT" in decision.reasons) " ${sectionIngestController.nitDeliveryDiagnostic()}" else ""
            val sdtDelivery = if ("SDT" in decision.reasons) " ${sectionIngestController.sdtDeliveryDiagnostic()}" else ""
            tracePlaybackGate(
                "SI_PENDING servicePresent=${service != null} pmtPids=$pmtPids " +
                    "state=${decision.state} reasons=${decision.reasons}$nitDelivery$sdtDelivery",
            )
            tunerController.updatePmtFilters(pmtPids, currentGeneration, ::propagateDynamicDenial)
            recordSectionReacquired()
            publishLiveProgramSnapshot()
            return
        }
        val allCaMetadata = if (ENABLE_CAS_ORCHESTRATION) transaction.effectiveCaMetadata else emptyList()
        val caMetadata = SectionFilterPolicy.metadataForLiveService(decision.requiresCas, serviceKey, allCaMetadata)
        val casResult =
            try {
                tunerController.updateCasMetadataAndFilters(
                    caMetadata,
                    pmtPids,
                    currentGeneration,
                    decision.casDecisionReady,
                    confirmedClear = decision.clearLivePlaybackStaticallyEligible,
                    retryableOpenDenial = ::propagateDynamicDenial,
                )
            } catch (denied: TunerController.SectionOpenDenied) {
                throw denied
            } catch (failure: Exception) {
                cancelPlaybackRetry()
                playbackState = PlaybackStartState.Stopped
                try {
                    SectionFilterPolicy.completeCleanup(
                        { beginCaptionPresentationGeneration(-1L, false) },
                        { notifyVideoUnavailable(TvInputManager.VIDEO_UNAVAILABLE_REASON_UNKNOWN) },
                    )
                } catch (cleanup: Exception) {
                    if (cleanup !== failure) failure.addSuppressed(cleanup)
                }
                throw failure
            }
        recordSectionReacquired()
        publishLiveProgramSnapshot()
        if (casResult == null) {
            tracePlaybackGate("CAS_FILTER_UPDATE_UNAVAILABLE state=${decision.state} reasons=${decision.reasons}")
            return
        }
        if (!decision.casDecisionReady) {
            tracePlaybackGate(
                "CAS_FACTS_PENDING state=${decision.state} registrationReady=${decision.registrationReady} " +
                    "reasons=${decision.reasons}",
            )
            // 情報収集中はCAS故障ではない。再生中だけ停止してbufferingへ遷移する。
            if (playbackState is PlaybackStartState.Started ||
                playbackState is PlaybackStartState.WaitingFirstOutput ||
                playbackState is PlaybackStartState.Starting || playbackRetryTask != null
            ) {
                cancelPlaybackRetry()
                playbackState = PlaybackStartState.Stopped
                // ControllerのCAS更新が既にpipelineを停止しているため、世代を二重に進めない。
                beginCaptionPresentationGeneration(-1L, false)
                notifyVideoUnavailable(TvInputManager.VIDEO_UNAVAILABLE_REASON_BUFFERING)
            }
        }
        if (decision.registrationReady) refreshCurrentProgramRatingState(true)
        if (!decision.casDecisionReady) return
        val casLinkageReady = currentCasLinkageReady()
        // 接続待ちと実際のCAS失敗を区別する。未準備をCAS_UNKNOWNへ昇格させない。
        val casErrors =
            casResult.diagnostics
                .filter { it.state == CasController.State.ERROR }
                .map { "${it.errorCode}:system=${it.caSystemId}:pid=${it.pid?.value}" }
        // 再取得したSI/CASが準備済みなら、その局で不要になった旧PIDの再試行義務も終了する。
        if (casErrors.isEmpty() && (!decision.requiresCas || casLinkageReady)) retryPendingPids = emptySet()
        val casUnavailableReason = casGateUnavailableReason(decision, casLinkageReady, casErrors.isNotEmpty())
        if (casUnavailableReason != null) {
            tracePlaybackGate(
                "CAS_GATE_${if (casErrors.isEmpty()) "PENDING" else "ERROR"} " +
                    "requiresCas=${decision.requiresCas} linkageReady=$casLinkageReady " +
                    "reasons=${decision.reasons} casErrors=$casErrors",
            )
            val wasActive =
                playbackState is PlaybackStartState.Started ||
                    playbackState is PlaybackStartState.WaitingFirstOutput ||
                    playbackState is PlaybackStartState.Starting || playbackRetryTask != null
            if (wasActive) {
                cancelPlaybackRetry()
                playbackState = PlaybackStartState.Stopped
                tunerController.stopPlayback()
                beginCaptionPresentationGeneration(-1L, false)
            }
            if (wasActive || casErrors.isNotEmpty()) notifyVideoUnavailable(casUnavailableReason)
            return
        }
        if (service != null) {
            maybeStartPlayback(service)
        } else {
            tracePlaybackGate("SERVICE_NOT_RESOLVED state=${decision.state} reasons=${decision.reasons}")
        }
    }

    private fun currentCasLinkageReady(): Boolean =
        currentService?.let { tunerController.isServiceDescramblingReady(it, currentGeneration) } == true

    private fun currentServicePolicy() =
        com.maleicacid.tvinput.aribsi.ServicePolicyEvaluator
            .evaluateLive(latestLiveSnapshot, currentService)

    private fun tracePlaybackGate(stage: String) {
        val snapshot =
            "generation=$currentGeneration service=$currentService " +
                "surfaceReady=${surface != null} playbackState=$playbackState stage=$stage"
        if (snapshot == lastPlaybackGateDiagnostic) return
        lastPlaybackGateDiagnostic = snapshot
        android.util.Log.i(
            com.maleicacid.tvinput.common.LogTags.TIS,
            "live再生判定 sessionId=$sessionId $snapshot",
        )
    }

    // 同じ入力に対する分岐・項目写像を保持し、処理分割による状態の受け渡しを増やさない。
    // 同じ入力と資源寿命を扱う手順を一続きに確認できる形に保つ。
    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("CyclomaticComplexMethod", "LongMethod", "ReturnCount")
    private fun maybeStartPlayback(service: AribService): Boolean {
        if (releaseOnce.get() || frontendSignalUnavailable || playbackRetryTask != null) return false
        val servicePolicy = currentServicePolicy()
        val casLinkageReady = currentCasLinkageReady()
        if (!servicePolicy.livePlaybackEligible(casLinkageReady)) {
            tracePlaybackGate(
                "START_GATED state=${servicePolicy.state} casReady=${servicePolicy.casDecisionReady} " +
                    "requiresCas=${servicePolicy.requiresCas} linkageReady=$casLinkageReady " +
                    "reasons=${servicePolicy.reasons}",
            )
            return false
        }
        when (val decision = contentAccessDecision()) {
            is ContentAccessDecision.Block -> {
                tracePlaybackGate("PARENTAL_BLOCKED")
                rememberBlockedContent(decision.rating)
                stopPlaybackForBlockedContent(decision.rating)
                return false
            }

            is ContentAccessDecision.Allow -> {
                notifyAllowedContent(decision.beforeSdt)
            }

            ContentAccessDecision.AwaitCurrentRating -> {
                pauseForCurrentRating()
                return false
            }

            is ContentAccessDecision.HoldPrevious -> {
                holdPreviousParentalAccessState(decision.reason)
                if (!lastParentalAccessState.allowsPlayback()) {
                    tracePlaybackGate("PARENTAL_DECISION_PENDING reason=${decision.reason}")
                    return false
                }
            }
        }
        val initialSelection =
            tunerController.selectAvStreams(
                service.serviceKey,
                service.pcrPid,
                service.streams,
                preferredAudioTrackId,
                selectedSubtitleIntent,
                audioExplicitlyDisabled = audioFallbackDisabled,
                subtitleExplicitlyDisabled = subtitleExplicitlyDisabled,
                defaultComponentGroupTags = currentDefaultComponentGroupTags(service.serviceKey),
                dualMonoPresentation = dualMonoPresentation,
            )
        val currentAudioComponent =
            currentAudioComponent(service.serviceKey, initialSelection.audio?.componentTag)
        val selection =
            initialSelection.copy(
                audioChannelConfiguration = currentAudioComponent?.channelConfiguration,
                audioDualMono = currentAudioComponent?.dualMono,
            )
        val audioOnly = PlaybackPolicy.isAudioOnlyService(service.serviceType)
        val partialReception =
            latestLiveSnapshot?.semanticFactsByServiceKey?.get(service.serviceKey)?.partialReception == true
        if (PlaybackPolicy.shouldRejectSelection(service.serviceType ?: -1, selection, partialReception)) {
            tracePlaybackGate(
                "UNSUPPORTED_AV_SELECTION videoType=${selection.video?.streamType} " +
                    "audioType=${selection.audio?.streamType} audioOnly=$audioOnly",
            )
            cancelPlaybackRetry()
            playbackState = PlaybackStartState.Stopped
            tunerController.stopPlayback()
            beginCaptionPresentationGeneration(-1L, false)
            val failure =
                if (audioOnly) {
                    PlaybackPipeline.PlaybackUnavailable(
                        PlaybackPipeline.PlaybackUnavailableReason.UNSUPPORTED_AUDIO_STREAM,
                        "audio-only serviceに現行対応のaudio ESがありません service=${service.serviceKey}",
                    )
                } else {
                    PlaybackPipeline.PlaybackUnavailable(
                        PlaybackPipeline.PlaybackUnavailableReason.UNSUPPORTED_VIDEO_STREAM,
                        "audio-video serviceに現行対応のvideo ESがありません service=${service.serviceKey}",
                    )
                }
            notifyVideoUnavailable(mapUnavailableReason(failure))
            return false
        }
        // SI更新などの再評価で、Surface待ちを失敗試行や新しい再生世代へ変換しない。
        if (selection.video != null && surface?.isValid != true) {
            tracePlaybackGate("START_WAITING_SURFACE")
            return false
        }
        val signature = playbackSignatureFor(service, selection)
        if (signature == null) {
            tracePlaybackGate("INVALID_PLAYBACK_SIGNATURE")
            return false
        }
        val stateBeforeAttempt =
            PlaybackStartTransitions.reconcileAudioComponent(playbackState, signature) { generation ->
                tunerController.refreshEquivalentAudioComponent(selection, generation)
            }
        playbackState = stateBeforeAttempt
        if (!PlaybackStartTransitions.shouldAttempt(stateBeforeAttempt, signature)) {
            tracePlaybackGate("START_SKIPPED state=$stateBeforeAttempt")
            if (stateBeforeAttempt is PlaybackStartState.Started ||
                stateBeforeAttempt is PlaybackStartState.WaitingFirstOutput
            ) {
                PlaybackStartTransitions.pipelineGeneration(stateBeforeAttempt)?.let {
                    tunerController.refreshCaptionInputs(selection, it)
                }
            }
            return stateBeforeAttempt is PlaybackStartState.Started && stateBeforeAttempt.signature == signature
        }
        tracePlaybackGate(
            "START_ATTEMPT videoPid=${selection.video?.elementaryPid} videoType=${selection.video?.streamType} " +
                "audioPid=${selection.audio?.elementaryPid} audioType=${selection.audio?.streamType} " +
                "requiresCas=${servicePolicy.requiresCas}",
        )
        cancelPlaybackRetry()
        playbackState = PlaybackStartState.Starting(signature)
        val result = tunerController.startPlayback(selection, servicePolicy.requiresCas, currentGeneration)
        val next =
            if (result == null) {
                PlaybackStartState.Failed(signature, pipelineGeneration = null)
            } else {
                PlaybackStartTransitions.afterRestartResult(
                    playbackState,
                    signature,
                    result.generation,
                    result.firstFramePending,
                    result.firstFramePending || (if (audioOnly) result.startedAudio else result.startedVideo),
                )
            }
        tracePlaybackGate(
            "START_RESULT video=${result?.startedVideo} audio=${result?.startedAudio} " +
                "firstFramePending=${result?.firstFramePending} pipelineGeneration=${result?.generation} " +
                "diagnostics=${result?.diagnostics} next=$next",
        )
        commitPlaybackStartResult(next, ::updatePlaybackStartState) { notifyVideoUnavailable(it) }
        val started = next is PlaybackStartState.Started
        if (started && audioOnly) notifyVideoUnavailable(TvInputManager.VIDEO_UNAVAILABLE_REASON_AUDIO_ONLY)
        return started
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("MaxLineLength", "ReturnCount")
    private fun playbackSignatureFor(
        service: AribService,
        selection: TunerController.AvStreamSelection,
    ): AvPlaybackSignature? {
        val video = selection.video
        if (PlaybackPolicy.isAudioOnlyService(service.serviceType) && selection.audio == null) return null
        if (!PlaybackPolicy.isAudioOnlyService(service.serviceType) && video == null) return null
        val audio = selection.audio
        return AvPlaybackSignature(
            serviceKey = service.serviceKey,
            pcrPid = selection.pcrPid,
            videoPid = video?.elementaryPid,
            videoStreamType = video?.streamType,
            audioPid = audio?.elementaryPid,
            audioStreamType = audio?.streamType,
            videoConfiguration = video?.let { DecoderConfigurationIdentity.from(it) },
            audioConfiguration =
                audio?.let {
                    DecoderConfigurationIdentity.from(
                        it,
                        selection.audioChannelConfiguration,
                        selection.audioDualMono,
                    )
                },
            subtitlePid = selection.subtitle?.elementaryPid,
            subtitleDataComponentId = selection.subtitle?.dataComponentId,
            superimposePid = selection.superimpose?.elementaryPid,
            superimposeDataComponentId = selection.superimpose?.dataComponentId,
            clear = !currentServicePolicy().requiresCas,
            keyTokenAvailable = currentServicePolicy().requiresCas && currentCasLinkageReady(),
        )
    }

    override fun onAppPrivateCommand(
        action: String,
        data: Bundle?,
    ) {
        enqueueSessionAction {
            if (action != ACTION_SET_DUAL_MONO_PRESENTATION || !currentServicePolicy().registrationReady) {
                return@enqueueSessionAction
            }
            val presentation =
                when (data?.getString(EXTRA_DUAL_MONO_PRESENTATION)) {
                    DUAL_MONO_MAIN -> PlaybackPipeline.DualMonoPresentation.MAIN
                    DUAL_MONO_SUB -> PlaybackPipeline.DualMonoPresentation.SUB
                    DUAL_MONO_MAIN_SUB -> PlaybackPipeline.DualMonoPresentation.MAIN_SUB
                    else -> return@enqueueSessionAction
                }
            if (tunerController.setDualMonoPresentation(presentation) == true) {
                dualMonoPresentation = presentation
                latestService?.let { service ->
                    displayTracksFor(service)
                        .firstOrNull { track ->
                            track.type == TvTrackInfo.TYPE_AUDIO &&
                                TunerSelectionPolicy.physicalAudioTrackId(track) == preferredAudioTrackId &&
                                track.audioPresentation == presentation
                        }?.let { notifyTrackSelected(TvTrackInfo.TYPE_AUDIO, it.id) }
                }
            }
        }
    }

    override fun onSelectTrack(
        type: Int,
        trackId: String?,
    ): Boolean = runSessionControl { onSelectTrackOnSessionExecutor(type, trackId) }

    // 同じ入力に対する分岐・項目写像を保持し、処理分割による状態の受け渡しを増やさない。
    // 同じ入力と資源寿命を扱う手順を一続きに確認できる形に保つ。
    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("CyclomaticComplexMethod", "LongMethod", "MaxLineLength", "ReturnCount", "NestedBlockDepth")
    private fun onSelectTrackOnSessionExecutor(
        type: Int,
        trackId: String?,
    ): Boolean {
        val service = latestService ?: return false
        if (trackId != null && !currentServicePolicy().registrationReady) return false
        val defaultComponentGroupTags = currentDefaultComponentGroupTags(service.serviceKey)
        val tracks = displayTracksFor(service, defaultComponentGroupTags)
        return when (type) {
            TvTrackInfo.TYPE_AUDIO -> {
                val requested =
                    trackId?.let { wanted ->
                        tracks.firstOrNull { it.type == TvTrackInfo.TYPE_AUDIO && it.id == wanted }
                    } ?: return false
                val physicalTrackId = TunerSelectionPolicy.physicalAudioTrackId(requested)
                val presentation = requested.audioPresentation ?: PlaybackPipeline.DualMonoPresentation.MAIN
                // 再生準備前は既存Sessionの選択意図だけを更新する。
                // 開始処理中は入力構成が確定済みなので、適用したと偽って受理しない。
                if (playbackState is PlaybackStartState.Idle ||
                    playbackState is PlaybackStartState.Stopped ||
                    playbackState is PlaybackStartState.Failed
                ) {
                    preferredAudioTrackId = physicalTrackId
                    dualMonoPresentation = presentation
                    audioFallbackDisabled = false
                    notifyTrackSelected(TvTrackInfo.TYPE_AUDIO, requested.id)
                    return true
                }
                if (playbackState !is PlaybackStartState.Started) return false
                if (physicalTrackId == preferredAudioTrackId && requested.audioPresentation != null) {
                    val applied = tunerController.setDualMonoPresentation(presentation, physicalTrackId)
                    // 選択意図と実音声経路は別物。経路不在時は通常の音声再取得へ進む。
                    if (applied != null) {
                        if (!applied) return false
                        dualMonoPresentation = presentation
                        audioFallbackDisabled = false
                        notifyTrackSelected(TvTrackInfo.TYPE_AUDIO, requested.id)
                        return true
                    }
                }
                val previousAudioTrackId = preferredAudioTrackId
                val previousAudioFallbackDisabled = audioFallbackDisabled
                val previousDualMonoPresentation = dualMonoPresentation
                preferredAudioTrackId = physicalTrackId
                audioFallbackDisabled = false
                dualMonoPresentation = presentation
                val initialSelection =
                    tunerController.selectAvStreams(
                        service.serviceKey,
                        service.pcrPid,
                        service.streams,
                        preferredAudioTrackId,
                        selectedSubtitleIntent,
                        audioExplicitlyDisabled = false,
                        subtitleExplicitlyDisabled = subtitleExplicitlyDisabled,
                        defaultComponentGroupTags = defaultComponentGroupTags,
                        dualMonoPresentation = dualMonoPresentation,
                    )
                val currentAudioComponent =
                    currentAudioComponent(service.serviceKey, initialSelection.audio?.componentTag)
                val selection =
                    initialSelection.copy(
                        audioChannelConfiguration = currentAudioComponent?.channelConfiguration,
                        audioDualMono = currentAudioComponent?.dualMono,
                    )
                val signature =
                    playbackSignatureFor(service, selection) ?: run {
                        preferredAudioTrackId = previousAudioTrackId
                        audioFallbackDisabled = previousAudioFallbackDisabled
                        dualMonoPresentation = previousDualMonoPresentation
                        return false
                    }
                val switched = tunerController.switchAudioTrack(selection)
                if (switched != null && switched.generation >= 0L) {
                    val next =
                        PlaybackStartTransitions.afterRestartResult(
                            playbackState,
                            signature,
                            switched.generation,
                            switched.firstFramePending,
                            switched.switchedAudio,
                        )
                    commitPlaybackStartResult(next, ::updatePlaybackStartState) { notifyVideoUnavailable(it) }
                }
                if (switched?.switchedAudio == true) {
                    if (switched.generation < 0L) {
                        (playbackState as? PlaybackStartState.Started)?.let { current ->
                            updatePlaybackStartState(current.copy(signature = signature))
                        }
                    }
                    notifyTrackSelected(TvTrackInfo.TYPE_AUDIO, requested.id)
                    true
                } else {
                    preferredAudioTrackId = previousAudioTrackId
                    audioFallbackDisabled = previousAudioFallbackDisabled
                    dualMonoPresentation = previousDualMonoPresentation
                    false
                }
            }

            TvTrackInfo.TYPE_VIDEO -> {
                if (trackId == null) return false
                val currentVideo = tracks.firstOrNull { it.type == TvTrackInfo.TYPE_VIDEO }?.id
                if (trackId == currentVideo) {
                    notifyTrackSelected(TvTrackInfo.TYPE_VIDEO, trackId)
                    true
                } else {
                    false
                }
            }

            TvTrackInfo.TYPE_SUBTITLE -> {
                if (trackId == null) {
                    selectedSubtitleIntent = null
                    subtitleExplicitlyDisabled = true
                    captionController.selectTrack(null)
                    notifySubtitleSelection(null)
                    maybeStartPlayback(service)
                    true
                } else {
                    val subtitle = tracks.firstOrNull { it.type == TvTrackInfo.TYPE_SUBTITLE && it.id == trackId } ?: return false
                    selectedSubtitleIntent = subtitle.subtitleIntent()
                    subtitleExplicitlyDisabled = false
                    captionController.selectTrack(subtitle)
                    if (captionEnabled) notifySubtitleSelection(subtitle.id)
                    maybeStartPlayback(service)
                    true
                }
            }

            else -> {
                false
            }
        }
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    private fun currentProgramEvent(
        serviceKey: ServiceKey,
        nowMillis: Long = System.currentTimeMillis(),
    ) = currentProgramRatingResolver.currentEvent(latestLiveSnapshot?.programs, serviceKey, nowMillis)

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("MaxLineLength", "ReturnCount")
    private fun currentAudioComponent(
        serviceKey: ServiceKey,
        componentTag: Int?,
        nowMillis: Long = System.currentTimeMillis(),
    ): com.maleicacid.tvinput.aribsi.AribComponentEntry? {
        componentTag ?: return null
        val currentEvent = currentProgramEvent(serviceKey, nowMillis) ?: return null
        return currentEvent.descriptors.components.audio
            .firstOrNull { component -> component.parseStatus == SiParseStatus.OK && component.componentTag == componentTag }
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("MaxLineLength", "ReturnCount")
    private fun currentVideoComponent(
        serviceKey: ServiceKey,
        componentTag: Int?,
        nowMillis: Long = System.currentTimeMillis(),
    ): com.maleicacid.tvinput.aribsi.AribComponentEntry? {
        componentTag ?: return null
        val currentEvent = currentProgramEvent(serviceKey, nowMillis) ?: return null
        return currentEvent.descriptors.components.video
            .firstOrNull { component -> component.parseStatus == SiParseStatus.OK && component.componentTag == componentTag }
    }

    private fun currentDefaultComponentGroupTags(
        serviceKey: ServiceKey,
        nowMillis: Long = System.currentTimeMillis(),
    ): Set<Int>? {
        val currentEvent = currentProgramEvent(serviceKey, nowMillis) ?: return null
        return currentEvent.descriptors.componentGroups
            .asSequence()
            .filter { it.componentGroupType == 0 }
            .flatMap { it.groups.asSequence() }
            .firstOrNull { it.componentGroupId == 0 }
            ?.componentTags
            ?.toSet()
            ?.takeIf { it.isNotEmpty() }
    }

    // 同じ入力に対する分岐・項目写像を保持し、処理分割による状態の受け渡しを増やさない。
    // 同じ入力と資源寿命を扱う手順を一続きに確認できる形に保つ。
    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    private fun displayTracksFor(
        service: AribService,
        defaultComponentGroupTags: Set<Int>? = currentDefaultComponentGroupTags(service.serviceKey),
    ): List<TunerController.TisTrack> =
        TunerSelectionPolicy.withDualMonoPresentations(
            tunerController.tracksFor(service.streams, defaultComponentGroupTags),
        ) { componentTag -> currentAudioComponent(service.serviceKey, componentTag) }

    // 視聴制限の早期判定は、登録前に入力を確認できた場合に限る。
    private fun isPlaybackBeforeRegistration(): Boolean {
        val decision = currentServicePolicy()
        return decision.liveInputReady && !decision.registrationReady
    }

    private fun retractPublishedTracks() {
        clearWithdrawnAvSelections(emptySet())
        if (publishedSubtitleTrackId != null) notifySubtitleSelection(null)
        if (publishedTracks.isNotEmpty()) {
            publishedTracks = emptySet()
            notifyTracksChanged(emptyList())
        }
    }

    // TIFの選択IDは一覧とは独立して保持される。消えた種別だけを解除する。
    private fun clearWithdrawnAvSelections(next: Set<TvTrackInfo>) {
        for (type in listOf(TvTrackInfo.TYPE_VIDEO, TvTrackInfo.TYPE_AUDIO)) {
            if (publishedTracks.any { it.type == type } && next.none { it.type == type }) {
                notifyTrackSelected(type, null)
            }
        }
    }

    @Suppress("CyclomaticComplexMethod", "LongMethod", "MaxLineLength")
    private fun updateTracks(service: AribService) {
        updateSuperimposeSelection(service)
        if (!currentServicePolicy().registrationReady) {
            retractPublishedTracks()
            updateSubtitleSelection(
                tunerController.tracksFor(service.streams, currentDefaultComponentGroupTags(service.serviceKey)),
                service,
                publishSelection = false,
            )
            return
        }
        val defaultComponentGroupTags = currentDefaultComponentGroupTags(service.serviceKey)
        val tracks = displayTracksFor(service, defaultComponentGroupTags)
        val audioMetadataByTrackId =
            tracks
                .filter { it.type == TvTrackInfo.TYPE_AUDIO }
                .associate { track ->
                    val component = currentAudioComponent(service.serviceKey, track.componentTag)
                    val projected = AudioTrackMetadataPolicy.project(track.streamType, track.language, component)
                    val presentationLabel =
                        when (track.audioPresentation) {
                            PlaybackPipeline.DualMonoPresentation.MAIN -> "主音声"
                            PlaybackPipeline.DualMonoPresentation.SUB -> "副音声"
                            PlaybackPipeline.DualMonoPresentation.MAIN_SUB -> "主音声＋副音声"
                            null -> null
                        }
                    track.id to
                        projected.copy(
                            language =
                                if (track.audioPresentation == PlaybackPipeline.DualMonoPresentation.SUB) {
                                    component?.secondLanguage?.takeIf { it.isNotBlank() } ?: projected.language
                                } else {
                                    projected.language
                                },
                            description =
                                listOfNotNull(projected.description, presentationLabel)
                                    .joinToString(" / ")
                                    .takeIf { it.isNotBlank() },
                        )
                }
        val videoMetadataByTrackId =
            tracks
                .filter { it.type == TvTrackInfo.TYPE_VIDEO }
                .associate { track ->
                    val component = currentVideoComponent(service.serviceKey, track.componentTag)
                    val exact = exactVideoFormatForTrack(service, track)
                    track.id to VideoTrackMetadataPolicy.project(component, exact)
                }
        val projectedTracks =
            tracks.map { track ->
                val builder = TvTrackInfo.Builder(track.type, track.id)
                val audioMetadata = audioMetadataByTrackId[track.id]
                val videoMetadata = videoMetadataByTrackId[track.id]
                val language = audioMetadata?.language ?: track.language
                LanguageCodeNormalizer.normalizeForTvTrackLanguage(language)?.let(builder::setLanguage)
                if (track.type == TvTrackInfo.TYPE_AUDIO && audioMetadata != null) {
                    audioMetadata.encoding?.let(builder::setEncoding)
                    audioMetadata.channelCount?.let(builder::setAudioChannelCount)
                    audioMetadata.sampleRateHz?.let(builder::setAudioSampleRate)
                    audioMetadata.description?.let(builder::setDescription)
                    if (audioMetadata.audioDescription) builder.setAudioDescription(true)
                    if (audioMetadata.hardOfHearing) builder.setHardOfHearing(true)
                }
                if (track.type == TvTrackInfo.TYPE_VIDEO && videoMetadata != null) {
                    videoMetadata.description?.let(builder::setDescription)
                    videoMetadata.width?.let(builder::setVideoWidth)
                    videoMetadata.height?.let(builder::setVideoHeight)
                }
                builder.build()
            }
        val projectedTrackSet = projectedTracks.toSet()
        val tracksChanged = projectedTrackSet != publishedTracks
        if (tracksChanged) {
            clearWithdrawnAvSelections(projectedTrackSet)
            publishedTracks = projectedTrackSet
            notifyTracksChanged(projectedTracks)
            // 映像・音声の選択通知はトラック集合の更新時に行う。
            // 明示的な選択操作はonSelectTrackで別途通知する。
            tracks.firstOrNull { it.type == TvTrackInfo.TYPE_VIDEO }?.let { notifyTrackSelected(TvTrackInfo.TYPE_VIDEO, it.id) }
            val selectedAudio =
                preferredAudioTrackId?.let { wanted ->
                    tracks.firstOrNull { track ->
                        track.type == TvTrackInfo.TYPE_AUDIO &&
                            TunerSelectionPolicy.physicalAudioTrackId(track) == wanted &&
                            (track.audioPresentation == null || track.audioPresentation == dualMonoPresentation)
                    }
                } ?: tracks.firstOrNull { it.type == TvTrackInfo.TYPE_AUDIO }
            selectedAudio?.let {
                preferredAudioTrackId = TunerSelectionPolicy.physicalAudioTrackId(it)
                // EITから論理選択肢が消えても、物理PIDの通知だけで実音声modeを変更したことにしない。
                it.audioPresentation?.let { presentation -> dualMonoPresentation = presentation }
                notifyTrackSelected(TvTrackInfo.TYPE_AUDIO, it.id)
            }
        }
        // 同じID・言語でも再開した字幕入力のparserが別なら内部選択を更新する。
        updateSubtitleSelection(tracks, service)
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    private fun updateSubtitleSelection(
        tracks: List<TunerController.TisTrack>,
        service: AribService,
        publishSelection: Boolean = true,
    ) {
        if (subtitleExplicitlyDisabled) {
            selectedSubtitleIntent = null
            captionController.selectTrack(null)
            return
        }
        val wanted = selectedSubtitleIntent
        val pmtParsed = latestLiveSnapshot?.semanticFactsByServiceKey?.get(service.serviceKey)?.pmtParsed == true
        // PMT未確定は入力退役の根拠にしない。既に退役した入力は再結合しない。
        val pending =
            wanted != null &&
                (
                    (!pmtParsed && wanted.input?.isCurrent != false) ||
                        (wanted.awaitsManagement() && wanted.currentStream(service.streams) != null)
                )
        val selected =
            tracks.firstOrNull { it.type == TvTrackInfo.TYPE_SUBTITLE && it.matchesSubtitleIntent(wanted) }
                ?: if (!pending) {
                    tracks.firstOrNull { it.type == TvTrackInfo.TYPE_SUBTITLE }
                } else {
                    null
                }
        // 管理の再取得中は公開選択を解除し、同じ入力での選択意図は保持する。
        if (selected != null || !pending) selectedSubtitleIntent = selected?.subtitleIntent()
        captionController.selectTrack(selected)
        val effective = selected?.id.takeIf { captionEnabled }
        if (publishSelection && effective != publishedSubtitleTrackId) notifySubtitleSelection(effective)
    }

    private fun notifySubtitleSelection(trackId: String?) {
        publishedSubtitleTrackId = trackId
        notifyTrackSelected(TvTrackInfo.TYPE_SUBTITLE, trackId)
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    private fun updateSuperimposeSelection(service: AribService) {
        if (PlaybackPolicy.isAudioOnlyService(service.serviceType)) {
            superimposeController.selectTrack(null)
            return
        }
        val track = tunerController.superimposeTrackFor(service.streams, currentDefaultComponentGroupTags(service.serviceKey))
        superimposeController.selectTrack(track?.takeIf { it.automaticPresentationOnReception == true })
    }

    private fun beginCaptionPresentationGeneration(
        generation: Long,
        hasVideo: Boolean,
    ) {
        captionController.beginPlaybackGeneration(generation, hasVideo)
        superimposeController.beginPlaybackGeneration(generation, hasVideo)
    }

    private fun onCaptionPlaybackClockChanged() {
        captionController.onPlaybackClockChanged()
        superimposeController.onPlaybackClockChanged()
    }

    private fun updatePlaybackStartState(next: PlaybackStartState) {
        playbackState = next
        if (next is PlaybackStartState.Failed) {
            beginCaptionPresentationGeneration(-1L, false)
        } else {
            beginCaptionPresentationGeneration(
                PlaybackStartTransitions.pipelineGeneration(next) ?: -1L,
                hasVideo = PlaybackStartTransitions.signature(next)?.videoPid != null,
            )
        }
        onCaptionPlaybackClockChanged()
    }

    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("ReturnCount")
    private fun handleFirstFrameAvailable(generation: Long) {
        val state = playbackState as? PlaybackStartState.WaitingFirstOutput ?: return
        if (state.pipelineGeneration != generation || !tunerController.isCurrentPlaybackGeneration(generation)) return
        playbackState = PlaybackStartState.Started(state.signature, state.pipelineGeneration)
        tracePlaybackGate("FIRST_FRAME_AVAILABLE pipelineGeneration=$generation")
        onCaptionPlaybackClockChanged()
        when (val decision = contentAccessDecision()) {
            is ContentAccessDecision.Block -> {
                rememberBlockedContent(decision.rating)
                stopPlaybackForBlockedContent(decision.rating)
                return
            }

            is ContentAccessDecision.Allow -> {
                notifyAllowedContent(decision.beforeSdt)
                notifyVideoAvailable()
            }

            ContentAccessDecision.AwaitCurrentRating -> {
                pauseForCurrentRating()
            }

            is ContentAccessDecision.HoldPrevious -> {
                holdPreviousParentalAccessState(decision.reason)
                if (lastParentalAccessState.allowsPlayback()) notifyVideoAvailable()
            }
        }
    }

    private fun handlePlaybackGenerationRestart(restart: PlaybackPipeline.PlaybackGenerationRestart) {
        acceptPlaybackGenerationRestart(
            playbackState,
            restart,
            accept = ::updatePlaybackStartState,
            notifyUnavailable = { notifyVideoUnavailable(it) },
        )
    }

    private fun handleTunerResourceLost(lostTuneGeneration: Long) {
        if (lostTuneGeneration != currentGeneration) return
        frontendSignalUnavailable = false
        cancelPlaybackRetry()
        playbackState = PlaybackStartState.Stopped
        beginCaptionPresentationGeneration(-1L, false)
        notifyVideoUnavailable(TvInputManager.VIDEO_UNAVAILABLE_REASON_UNKNOWN)
    }

    private fun handleFrontendTuneEvent(
        tuneGeneration: Long,
        event: Int,
    ) {
        if (tuneGeneration != currentGeneration) return
        when (event) {
            OnTuneEventListener.SIGNAL_NO_SIGNAL, OnTuneEventListener.SIGNAL_LOST_LOCK -> {
                frontendSignalUnavailable = true
                cancelPlaybackRetry()
                playbackState = PlaybackStartState.Stopped
                tunerController.stopPlayback()
                beginCaptionPresentationGeneration(-1L, false)
                notifyVideoUnavailable(TvInputManager.VIDEO_UNAVAILABLE_REASON_WEAK_SIGNAL)
            }

            OnTuneEventListener.SIGNAL_LOCKED -> {
                if (!frontendSignalUnavailable) return
                frontendSignalUnavailable = false
                playbackState = PlaybackStartState.Idle
                refreshDynamicSiAndCasFilters()
            }
        }
    }

    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("ReturnCount", "LongMethod", "CyclomaticComplexMethod")
    private fun handlePlaybackUnavailable(reason: PlaybackPipeline.PlaybackUnavailable) {
        if (!PlaybackStartTransitions.acceptsUnavailable(playbackState, reason.generation)) {
            android.util.Log.w(
                com.maleicacid.tvinput.common.LogTags.TIS,
                "旧世代または失敗確定済みの再生不能通知を破棄します reason=${reason.reason} generation=${reason.generation}",
            )
            return
        }
        android.util.Log.w(
            com.maleicacid.tvinput.common.LogTags.TIS,
            "PLAYBACK_UNAVAILABLE_ACCEPTED sessionId=$sessionId generation=${reason.generation} " +
                "reason=${reason.reason} detail=${reason.detail}",
        )
        if (reason.reason == PlaybackPipeline.PlaybackUnavailableReason.PLAYBACK_RECOVERY_FAILED) {
            cancelPlaybackRetry()
            playbackState = PlaybackStartTransitions.failCurrentGeneration(playbackState, reason.generation)
            beginCaptionPresentationGeneration(-1L, false)
            notifyVideoUnavailable(mapUnavailableReason(reason))
            return
        }
        val audioFailure =
            reason.reason == PlaybackPipeline.PlaybackUnavailableReason.AUDIO_UNAVAILABLE ||
                reason.reason == PlaybackPipeline.PlaybackUnavailableReason.AUDIO_FILTER_NOT_STARTED ||
                reason.reason == PlaybackPipeline.PlaybackUnavailableReason.UNSUPPORTED_AUDIO_STREAM
        if (audioFailure) {
            if (PlaybackPolicy.isAudioOnlyService(latestService?.serviceType)) {
                if (!PlaybackStartTransitions.acceptsGeneration(playbackState, reason.generation)) {
                    android.util.Log.w(
                        com.maleicacid.tvinput.common.LogTags.TIS,
                        "旧generationのaudio unavailableを破棄します reason=${reason.reason} generation=${reason.generation}",
                    )
                    return
                }
                playbackState = PlaybackStartTransitions.failCurrentGeneration(playbackState, reason.generation)
                beginCaptionPresentationGeneration(-1L, false)
                notifyVideoUnavailable(mapUnavailableReason(reason))
                return
            }
            android.util.Log.w(
                com.maleicacid.tvinput.common.LogTags.TIS,
                "audio unavailable は video unavailable として通知しません reason=${reason.reason} detail=${reason.detail}",
            )
            return
        }
        // ECM失敗でpipelineが停止済みなら、直後の復旧通知が最新readyを観測しても同じ署名を再開できる。
        if (reason.reason == PlaybackPipeline.PlaybackUnavailableReason.CAS_NO_KEY ||
            reason.reason == PlaybackPipeline.PlaybackUnavailableReason.CODEC_RESOURCES_RECLAIMED ||
            reason.reason == PlaybackPipeline.PlaybackUnavailableReason.SURFACE_NOT_SET
        ) {
            cancelPlaybackRetry()
            playbackState = PlaybackStartState.Stopped
        }
        if (reason.reason == PlaybackPipeline.PlaybackUnavailableReason.AUDIO_FALLBACK_REQUIRED) {
            audioFallbackDisabled = true
        }
        val videoStartupFailed =
            isRecoverablePlaybackFailure(reason.reason) ||
                reason.reason == PlaybackPipeline.PlaybackUnavailableReason.VIDEO_CODEC_ERROR ||
                reason.reason == PlaybackPipeline.PlaybackUnavailableReason.UNSUPPORTED_VIDEO_STREAM ||
                reason.reason == PlaybackPipeline.PlaybackUnavailableReason.VIDEO_FILTER_NOT_STARTED
        if (videoStartupFailed) {
            val signature = PlaybackStartTransitions.signature(playbackState)
            if (signature != null) {
                playbackState =
                    PlaybackStartState.Failed(
                        signature,
                        PlaybackStartTransitions.pipelineGeneration(playbackState),
                    )
            }
        }
        val retryScheduled = scheduleRecoverablePlaybackRetry(reason)
        val unavailableReason =
            if (retryScheduled && reason.reason == PlaybackPipeline.PlaybackUnavailableReason.COMPRESSED_INPUT_LOSS) {
                TvInputManager.VIDEO_UNAVAILABLE_REASON_BUFFERING
            } else {
                mapUnavailableReason(reason)
            }
        notifyVideoUnavailable(unavailableReason)
    }

    private fun cancelPlaybackRetry() {
        playbackRetryTask?.let {
            unblockTimerHandler.removeCallbacks(it)
            android.util.Log.d(
                com.maleicacid.tvinput.common.LogTags.TIS,
                "${it.diagnostic} stage=cancelled",
            )
        }
        playbackRetryTask = null
    }

    // 同じ再生世代と回復権限の照合を一つの境界で完結する。
    @Suppress("ComplexCondition", "ReturnCount")
    private fun scheduleRecoverablePlaybackRetry(reason: PlaybackPipeline.PlaybackUnavailable): Boolean {
        val failed = playbackState as? PlaybackStartState.Failed ?: return false
        // 映像Surfaceは失敗した再生世代に映像がある場合だけ再試行の前提とする。
        if (!isRecoverablePlaybackFailure(reason.reason) || releaseOnce.get() ||
            frontendSignalUnavailable || (failed.signature.videoPid != null && surface?.isValid != true)
        ) {
            return false
        }
        if (failed.pipelineGeneration != reason.generation || playbackRetryTask != null) return false
        val tuneGeneration = currentGeneration
        val diagnostic =
            "PLAYBACK_RETRY sessionId=$sessionId tuneGeneration=$tuneGeneration " +
                "generation=${reason.generation} reason=${reason.reason}"
        val tag = com.maleicacid.tvinput.common.LogTags.TIS
        // Handlerの遅延と同じuptimeでtimer発火とsession ownerへの配送を分ける。
        val scheduledMs = android.os.SystemClock.uptimeMillis()
        // 予約を消費してから通常の開始入口へ戻る。過去の復旧回数は開始条件にしない。
        val task =
            PlaybackRetryTask(diagnostic) { reservation ->
                val firedMs = android.os.SystemClock.uptimeMillis()
                android.util.Log.d(tag, "$diagnostic stage=timer elapsedMs=${firedMs - scheduledMs}")
                val dispatchedMs = android.os.SystemClock.uptimeMillis()
                enqueueSessionAction {
                    val ownerWaitMs = android.os.SystemClock.uptimeMillis() - dispatchedMs
                    android.util.Log.d(tag, "$diagnostic stage=owner ownerWaitMs=$ownerWaitMs")
                    if (playbackRetryTask !== reservation) return@enqueueSessionAction
                    playbackRetryTask = null
                    val skipped = playbackRetrySkipCause(failed, tuneGeneration)
                    if (skipped != null) {
                        android.util.Log.d(tag, "$diagnostic stage=skipped cause=$skipped")
                        return@enqueueSessionAction
                    }
                    playbackState = PlaybackStartState.Idle
                    android.util.Log.d(tag, "$diagnostic stage=eligible servicePresent=${latestService != null}")
                    latestService?.let(::maybeStartPlayback)
                }
            }
        playbackRetryTask = task
        if (!unblockTimerHandler.postDelayed(task, RECOVERABLE_PLAYBACK_RETRY_DELAY_MS)) {
            playbackRetryTask = null
            android.util.Log.w(com.maleicacid.tvinput.common.LogTags.TIS, "再生再試行timerの投入に失敗しました")
            return false
        }
        android.util.Log.d(tag, "$diagnostic stage=scheduled delayMs=$RECOVERABLE_PLAYBACK_RETRY_DELAY_MS")
        return true
    }

    private fun playbackRetrySkipCause(
        failed: PlaybackStartState.Failed,
        tuneGeneration: Long,
    ): String? =
        when {
            releaseOnce.get() -> "released"
            tuneGeneration != currentGeneration -> "generation_changed"
            playbackState != failed -> "state_changed"
            failed.signature.videoPid != null && surface?.isValid != true -> "surface_invalid"
            frontendSignalUnavailable -> "frontend_unavailable"
            else -> null
        }

    private fun stopPlaybackForBlockedContent(rating: TvContentRating) {
        notifyContentBlocked(rating)
        stopPlaybackForContentAccess()
    }

    private fun pauseForCurrentRating() {
        val active =
            when (playbackState) {
                is PlaybackStartState.Started,
                is PlaybackStartState.WaitingFirstOutput,
                is PlaybackStartState.Starting,
                -> true

                else -> false
            }
        if (active || playbackRetryTask != null) {
            stopPlaybackForContentAccess()
            notifyVideoUnavailable(TvInputManager.VIDEO_UNAVAILABLE_REASON_BUFFERING)
        }
        // 未確定時は直前の許可に戻さない。制限設定の変更でも同じ扱いとする。
        lastParentalAccessState = ParentalAccessState.UNKNOWN
        lastBlockedRating = null
        lastAllowedProgram = null
    }

    private fun stopPlaybackForContentAccess() {
        cancelPlaybackRetry()
        playbackState = PlaybackStartState.Stopped
        tunerController.stopPlayback()
        beginCaptionPresentationGeneration(-1L, false)
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("MaxLineLength", "ReturnCount")
    private fun contentAccessDecision(): ContentAccessDecision {
        val manager = tvInputManager
        if (manager?.isParentalControlsEnabled != true) {
            lastAllowedProgram = null
            return ContentAccessDecision.Allow.Confirmed
        }
        val programs = latestLiveSnapshot?.programs
        val authority = currentProgramRatingResolver.eitAuthority(programs, currentService)
        // 地上では完成SDTの階層宣言が必要。衛星では現p/f actualの番組を確認できた場合だけ早期評価する。
        val hasCurrentSatelliteRating =
            currentRatingProfile == AribRatingMapper.BroadcastProfile.BS_CS &&
                (authority as? CurrentProgramRatingResolver.EitAuthority.PresentObserved)?.event != null
        val beforeSdt = isPlaybackBeforeRegistration()
        if (beforeSdt && !hasCurrentSatelliteRating) {
            if (authority == CurrentProgramRatingResolver.EitAuthority.AuthoritativeEmpty) {
                clearTemporaryUnblocks()
            }
            return ContentAccessDecision.AwaitCurrentRating
        }
        return when (
            val result =
                currentProgramRatingResolver.resolveDetailed(
                    channelUri = currentChannelUri,
                    serviceKey = currentService,
                    latestEvents = programs?.events.orEmpty(),
                    eitAuthority = authority,
                    ratingProfile = currentRatingProfile,
                )
        ) {
            is CurrentProgramRatingResolver.ResolveResult.Ratings -> {
                val ratingSet = result.ratingSet
                clearUnblocksIfCurrentProgramChanged(ratingSet)
                decideCurrentRating(manager, ratingSet, authority, programs, beforeSdt)
            }

            is CurrentProgramRatingResolver.ResolveResult.ProviderQueryFailed -> {
                // p/fに基づく早期許可は、そのp/fが判定根拠から外れた後に継承しない。
                if (lastParentalAccessState == ParentalAccessState.ALLOWED_BEFORE_SDT) {
                    android.util.Log.w(
                        com.maleicacid.tvinput.common.LogTags.TIS,
                        "先行視聴の根拠失効後にTvProvider照会が失敗したため、現在番組の判定を待ちます reason=${result.reason}",
                    )
                }
                holdPendingCurrentRating(result.reason)
            }
        }
    }

    private fun decideCurrentRating(
        manager: TvInputManager,
        ratingSet: CurrentProgramRatingResolver.CurrentProgramRatingSet,
        authority: CurrentProgramRatingResolver.EitAuthority,
        programs: ProgramPublishSnapshot?,
        beforeSdt: Boolean,
    ): ContentAccessDecision {
        val pendingRating =
            programs?.let {
                currentProgramRatingResolver.unpublishedScheduleRating(
                    ratingSet,
                    it,
                    currentRatingProfile,
                    authority,
                    currentChannelUri,
                )
            }
        val pending = (pendingRating as? CurrentProgramRatingResolver.PendingScheduleRating.Known)?.ratingSet
        val reason = "CURRENT_RATING_PUBLICATION_PENDING"
        return when {
            pendingRating == CurrentProgramRatingResolver.PendingScheduleRating.AwaitPublication -> {
                clearTemporaryUnblocks()
                ContentAccessDecision.AwaitCurrentRating
            }

            bothRatingsAllowPlayback(manager, ratingSet, pending) -> {
                lastAllowedProgram = ratingSet
                ContentAccessDecision.Allow.Confirmed
            }

            pending != null && lastParentalAccessState.allowsPlayback() &&
                lastAllowedProgram?.sameOccurrence(pending) != true -> {
                clearTemporaryUnblocks()
                ContentAccessDecision.AwaitCurrentRating
            }

            pending != null && ratingSet.hasCurrentRowSelection() && !ratingSet.sameOccurrence(pending) -> {
                holdPendingCurrentRating(reason)
            }

            else -> {
                finishCurrentRatingDecision(manager, ratingSet, pending != null, beforeSdt, reason)
            }
        }
    }

    private fun finishCurrentRatingDecision(
        manager: TvInputManager,
        ratingSet: CurrentProgramRatingResolver.CurrentProgramRatingSet,
        awaitingPublication: Boolean,
        beforeSdt: Boolean,
        reason: String,
    ): ContentAccessDecision {
        val blocked = blockedCurrentRating(manager, ratingSet)
        return when {
            blocked != null -> {
                ContentAccessDecision.Block(blocked)
            }

            awaitingPublication -> {
                holdPendingCurrentRating(reason)
            }

            else -> {
                lastAllowedProgram = ratingSet
                if (beforeSdt) ContentAccessDecision.Allow.BeforeSdt else ContentAccessDecision.Allow.Confirmed
            }
        }
    }

    // 異なる放送回に一時解除を引き継がず、保存行と受信済みの評価の両方を確認する。
    private fun bothRatingsAllowPlayback(
        manager: TvInputManager,
        stored: CurrentProgramRatingResolver.CurrentProgramRatingSet,
        pending: CurrentProgramRatingResolver.CurrentProgramRatingSet?,
    ): Boolean =
        pending != null &&
            pending.ratingsForBlocking().none(manager::isRatingBlocked) &&
            stored.ratingsForBlocking().none(manager::isRatingBlocked)

    private fun holdPendingCurrentRating(reason: String): ContentAccessDecision =
        if (lastParentalAccessState == ParentalAccessState.ALLOWED_BEFORE_SDT) {
            ContentAccessDecision.AwaitCurrentRating
        } else {
            ContentAccessDecision.HoldPrevious(reason)
        }

    private fun blockedCurrentRating(
        manager: TvInputManager,
        ratingSet: CurrentProgramRatingResolver.CurrentProgramRatingSet,
    ): TvContentRating? {
        val now = System.currentTimeMillis()
        val elapsed = android.os.SystemClock.elapsedRealtime()
        return ratingSet.ratingsForBlocking().firstOrNull { rating ->
            !temporaryUnblocks.contains(rating, now, elapsed) && manager.isRatingBlocked(rating)
        }
    }

    private fun notifyAllowedContent(
        beforeSdt: Boolean,
        unblockResponse: Boolean = false,
    ) {
        val changed = !lastParentalAccessState.allowsPlayback()
        lastParentalAccessState =
            if (beforeSdt) ParentalAccessState.ALLOWED_BEFORE_SDT else ParentalAccessState.ALLOWED
        lastBlockedRating = null
        if (changed || unblockResponse) notifyContentAllowed()
    }

    private fun rememberBlockedContent(rating: TvContentRating) {
        lastParentalAccessState = ParentalAccessState.BLOCKED
        lastBlockedRating = rating
    }

    private fun holdPreviousParentalAccessState(reason: String) {
        when (lastParentalAccessState) {
            ParentalAccessState.ALLOWED, ParentalAccessState.ALLOWED_BEFORE_SDT -> {
                android.util.Log.w(
                    com.maleicacid.tvinput.common.LogTags.TIS,
                    "現在番組の評価を保留し、直前の許可状態を維持します reason=$reason",
                )
            }

            ParentalAccessState.BLOCKED -> {
                val blocked = lastBlockedRating
                android.util.Log.w(
                    com.maleicacid.tvinput.common.LogTags.TIS,
                    "現在番組の評価を保留し、直前の遮断状態を維持します reason=$reason",
                )
                if (blocked !=
                    null
                ) {
                    stopPlaybackForBlockedContent(blocked)
                } else {
                    notifyVideoUnavailable(TvInputManager.VIDEO_UNAVAILABLE_REASON_UNKNOWN)
                }
            }

            ParentalAccessState.UNKNOWN -> {
                android.util.Log.w(
                    com.maleicacid.tvinput.common.LogTags.TIS,
                    "現在番組の評価を保留し、初回の許可通知を出しません reason=$reason",
                )
                notifyVideoUnavailable(TvInputManager.VIDEO_UNAVAILABLE_REASON_UNKNOWN)
            }
        }
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    private fun clearUnblocksIfCurrentProgramChanged(ratingSet: CurrentProgramRatingResolver.CurrentProgramRatingSet) {
        val current = ratingSet.takeIf { it.hasCurrentRowSelection() }
        temporaryUnblocks.updateProgram(current?.serviceKey, current?.eventId)
        ratingSet.endTimeMillis?.let {
            temporaryUnblocks.restrictEnd(it, System.currentTimeMillis(), android.os.SystemClock.elapsedRealtime())
        }
        armUnblockExpiration()
    }

    private fun clearTemporaryUnblocks() {
        temporaryUnblocks.clear()
        unblockExpiryTask?.let(unblockTimerHandler::removeCallbacks)
        unblockExpiryTask = null
    }

    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("ReturnCount")
    private fun armUnblockExpiration(): Boolean {
        unblockExpiryTask?.let(unblockTimerHandler::removeCallbacks)
        unblockExpiryTask = null
        val delay =
            temporaryUnblocks.nextDelayMillis(System.currentTimeMillis(), android.os.SystemClock.elapsedRealtime())
                ?: return true
        val task =
            object : Runnable {
                override fun run() {
                    enqueueSessionAction {
                        if (unblockExpiryTask !== this) return@enqueueSessionAction
                        unblockExpiryTask = null
                        temporaryUnblocks.expire(System.currentTimeMillis(), android.os.SystemClock.elapsedRealtime())
                        reevaluateParentalControls()
                        armUnblockExpiration()
                    }
                }
            }
        unblockExpiryTask = task
        if (unblockTimerHandler.postDelayed(task, delay)) return true
        clearTemporaryUnblocks()
        android.util.Log.w(com.maleicacid.tvinput.common.LogTags.TIS, "一時解除の失効通知を予約できないため解除を取り消します")
        return false
    }

    private fun reevaluateProviderRating() {
        val service = currentService ?: return
        // 初回SI待ちの評価は通常のSI更新に任せ、別局の通知でTUNINGを失敗に変えない。
        val awaitingInitialAccess =
            playbackState == PlaybackStartState.Idle && lastParentalAccessState == ParentalAccessState.UNKNOWN
        if (tvInputManager?.isParentalControlsEnabled != true ||
            (awaitingInitialAccess && initialLiveSiPending(currentServicePolicy()))
        ) {
            return
        }
        val authority = currentProgramRatingResolver.eitAuthority(latestLiveSnapshot?.programs, service)
        if (authority == CurrentProgramRatingResolver.EitAuthority.Unconfirmed ||
            authority == CurrentProgramRatingResolver.EitAuthority.PfNotBroadcast
        ) {
            reevaluateParentalControls(skipUnchanged = true)
        }
    }

    private fun reevaluateParentalControls(
        unblockResponse: Boolean = false,
        skipUnchanged: Boolean = false,
    ) {
        when (val decision = contentAccessDecision()) {
            is ContentAccessDecision.Block -> {
                if (skipUnchanged && isAlreadyStoppedForRating(decision.rating)) return
                rememberBlockedContent(decision.rating)
                stopPlaybackForBlockedContent(decision.rating)
            }

            is ContentAccessDecision.Allow -> {
                val retry = !skipUnchanged || !lastParentalAccessState.allowsPlayback()
                notifyAllowedContent(decision.beforeSdt, unblockResponse)
                if (retry) {
                    latestService?.let { service ->
                        playbackState = PlaybackStartTransitions.allowRetry(playbackState)
                        maybeStartPlayback(service)
                    }
                }
            }

            ContentAccessDecision.AwaitCurrentRating -> {
                pauseForCurrentRating()
            }

            is ContentAccessDecision.HoldPrevious -> {
                if (!skipUnchanged || !isAlreadyStoppedForRating(lastBlockedRating)) {
                    holdPreviousParentalAccessState(decision.reason)
                }
            }
        }
    }

    private fun isAlreadyStoppedForRating(rating: TvContentRating?): Boolean =
        rating != null && lastParentalAccessState == ParentalAccessState.BLOCKED &&
            lastBlockedRating == rating && playbackState == PlaybackStartState.Stopped

    private fun exactVideoFormatForTrack(
        service: AribService,
        track: TunerController.TisTrack,
    ): PlaybackPipeline.VideoFormatInfo? {
        val source = PlaybackStartTransitions.signature(playbackState)
        val stream = service.streams.firstOrNull { it.elementaryPid == track.pid }
        if (source == null || stream == null) return null
        val currentVideo =
            source.copy(
                serviceKey = service.serviceKey,
                videoPid = track.pid,
                videoStreamType = track.streamType,
                videoConfiguration = DecoderConfigurationIdentity.from(stream),
            )
        return videoTrackFormat
            ?.takeIf {
                source == currentVideo &&
                    PlaybackStartTransitions.acceptsGeneration(playbackState, it.first) &&
                    it.second.streamType == track.streamType
            }?.second
    }

    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("ReturnCount")
    private fun updateCurrentProgramVideoMetadata(
        generation: Long,
        info: PlaybackPipeline.VideoFormatInfo,
    ) {
        if (!PlaybackStartTransitions.acceptsGeneration(playbackState, generation)) return
        videoTrackFormat = generation to info
        latestService?.let(::updateTracks)
        captionController.updateVideoGeometry(
            generation,
            info.width,
            info.height,
            info.displayAspectRatio,
        )
        superimposeController.updateVideoGeometry(
            generation,
            info.width,
            info.height,
            info.displayAspectRatio,
        )
        val key = currentService ?: return
        val now = System.currentTimeMillis()
        val transaction = latestLiveSnapshot?.programs ?: return
        val updatedKeys =
            transaction.events
                .mapNotNull { event ->
                    val identity = event.stableIdentity ?: return@mapNotNull null
                    if (!ProgramVideoMetadataPolicy.eventContainsTime(event, key, now)) return@mapNotNull null
                    latestVideoMetadataByProgramKey[identity] =
                        ProgramVideoMetadataPolicy.Observation(event.startTimeMillis, info)
                    identity
                }.toSet()
        if (updatedKeys.isNotEmpty()) requestProgramPublication(updatedKeys)
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    private fun refreshCurrentProgramRatingState(registrationReady: Boolean) {
        if (!temporaryUnblocks.hasGrants) return
        val programs = latestLiveSnapshot?.programs
        val authority = currentProgramRatingResolver.eitAuthority(programs, currentService)
        // 登録前も確定済みpresentは解除維持に反映する。未確定時はProvider照会を増やさない。
        val confirmed =
            authority == CurrentProgramRatingResolver.EitAuthority.AuthoritativeEmpty ||
                authority is CurrentProgramRatingResolver.EitAuthority.PresentObserved
        if (!registrationReady && !confirmed) return
        when (
            val result =
                currentProgramRatingResolver.resolveDetailed(
                    channelUri = currentChannelUri,
                    serviceKey = currentService,
                    latestEvents = programs?.events.orEmpty(),
                    eitAuthority = authority,
                    ratingProfile = currentRatingProfile,
                )
        ) {
            is CurrentProgramRatingResolver.ResolveResult.Ratings -> {
                clearUnblocksIfCurrentProgramChanged(result.ratingSet)
            }

            is CurrentProgramRatingResolver.ResolveResult.ProviderQueryFailed -> {
                android.util.Log.w(
                    com.maleicacid.tvinput.common.LogTags.TIS,
                    "TvProvider rating query failure中のため unblock 状態を更新しません reason=${result.reason}",
                )
            }
        }
    }

    // JNI/domain snapshotの実行失敗を従来のsession終了経路へ一貫して渡す。
    @Suppress("TooGenericExceptionCaught")
    private fun publishLiveProgramSnapshot() {
        val generation = currentGeneration
        val reader = aribSiEngine.publicationSnapshotReader()
        requestProgramPublication(null) {
            try {
                reader()
            } catch (error: RuntimeException) {
                // 旧parserの終了等は現世代に伝播させない。現行snapshot失敗は従来の終了経路へ渡す。
                enqueueSessionAction(control = true) {
                    if (currentGeneration == generation) handleSubmissionFailure(error)
                }
                throw error
            }
        }
    }

    private fun requestProgramPublication(
        videoKeys: Set<String>?,
        readSnapshot: (() -> com.maleicacid.tvinput.aribsi.LivePlaybackSnapshot)? = null,
    ) {
        programPublisher.submit(
            LiveProgramPublisher.Input(
                snapshot = latestLiveSnapshot?.programs ?: return,
                service = currentService ?: return,
                profile = currentRatingProfile,
                decision = currentServicePolicy(),
                video = latestVideoMetadataByProgramKey.toMap(),
                videoKeys = videoKeys,
                tuneGeneration = currentGeneration,
                readSnapshot = readSnapshot,
            ),
        )
    }

    // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
    @Suppress("MagicNumber")
    private fun registerParentalControlReceiver() {
        val filter =
            IntentFilter().apply {
                addAction(TvInputManager.ACTION_BLOCKED_RATINGS_CHANGED)
                addAction(TvInputManager.ACTION_PARENTAL_CONTROLS_ENABLED_CHANGED)
            }
        runCatching {
            appContext.registerReceiver(parentalControlReceiver, filter, Context.RECEIVER_NOT_EXPORTED)
            parentalReceiverRegistered = true
        }
    }

    private fun unregisterParentalControlReceiver() {
        if (!parentalReceiverRegistered) return
        appContext.unregisterReceiver(parentalControlReceiver)
        parentalReceiverRegistered = false
    }

    override fun onUnblockContent(unblockedRating: TvContentRating?) {
        enqueueSessionAction { onUnblockContentOnSessionExecutor(unblockedRating) }
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("MaxLineLength", "ReturnCount")
    private fun onUnblockContentOnSessionExecutor(unblockedRating: TvContentRating?) {
        val rating = unblockedRating ?: return
        val ratingSet =
            when (
                val result =
                    currentProgramRatingResolver.resolveDetailed(
                        channelUri = currentChannelUri,
                        serviceKey = currentService,
                        latestEvents = latestLiveSnapshot?.programs?.events.orEmpty(),
                        eitAuthority = currentProgramRatingResolver.eitAuthority(latestLiveSnapshot?.programs, currentService),
                        ratingProfile = currentRatingProfile,
                    )
            ) {
                is CurrentProgramRatingResolver.ResolveResult.Ratings -> {
                    clearUnblocksIfCurrentProgramChanged(result.ratingSet)
                    result.ratingSet
                }

                is CurrentProgramRatingResolver.ResolveResult.ProviderQueryFailed -> {
                    android.util.Log.w(
                        com.maleicacid.tvinput.common.LogTags.TIS,
                        "TvProvider rating query failure中のため unblock 状態を更新しません reason=${result.reason}",
                    )
                    return
                }
            }
        if (!ratingSet.acceptsTemporaryUnblock(rating)) return
        val endTimeMillis = ratingSet.endTimeMillis ?: return
        if (!temporaryUnblocks.grant(
                rating,
                endTimeMillis,
                System.currentTimeMillis(),
                android.os.SystemClock.elapsedRealtime(),
            )
        ) {
            return
        }
        if (!armUnblockExpiration()) {
            reevaluateParentalControls()
            return
        }
        reevaluateParentalControls(unblockResponse = true)
    }

    override fun onRelease() {
        releaseOnce.set(true)
        scheduleRelease(retry = true)
    }

    private fun scheduleRelease(retry: Boolean) {
        synchronized(releaseScheduleLock) {
            if (sessionExecutor.isShutdown) return
            if (releaseScheduled) {
                if (retry) releaseRetryRequested = true
                return
            }
            releaseScheduled = true
        }
        sessionExecutor.executeTerminalCleanup {
            val result =
                runCatching {
                    if (!sessionExecutor.isShutdown) {
                        releaseOnSessionExecutor()
                        sessionExecutor.shutdown()
                    }
                }.onFailure { error ->
                    android.util.Log.w(com.maleicacid.tvinput.common.LogTags.TIS, "live session解放を再試行まで保持します", error)
                }
            val retryPending =
                synchronized(releaseScheduleLock) {
                    releaseScheduled = false
                    (result.isFailure && releaseRetryRequested).also { releaseRetryRequested = false }
                }
            if (retryPending) scheduleRelease(retry = false)
        }
    }

    internal fun retryReleaseIfPending() {
        if (releaseOnce.get()) scheduleRelease(retry = true)
    }

    private fun releaseOnSessionExecutor() {
        cancelFilterRetry()
        programPublisher.reset()
        surface = null
        currentChannelUri = null
        synchronized(tuneRequestLock) { pendingTuneUri = null }
        captionEnabled = false
        selectedSubtitleIntent = null
        cancelPlaybackRetry()
        playbackState = PlaybackStartState.Stopped
        val pending = releaseCleanup
        val cleanup = pending ?: ResourceCleanup().also { releaseCleanup = it }
        if (pending == null) {
            cleanup.release("temporary unblock") { clearTemporaryUnblocks() }
            cleanup.release("caption") { captionController.close() }
            cleanup.release("superimpose") { superimposeController.close() }
            cleanup.release("parental receiver") { unregisterParentalControlReceiver() }
            cleanup.release("program observer") {
                if (programObserverRegistered) {
                    appContext.contentResolver.unregisterContentObserver(programProviderObserver)
                    programObserverRegistered = false
                }
            }
            // TunerControllerがCASも閉じ、内部の失敗資源だけを保持する。
            cleanup.release("tuner/CAS") {
                tunerController.release()
                publishTunerReturn()
            }
            cleanup.release("SI engine") { aribSiEngine.close() }
        } else {
            cleanup.retry()
        }
        cleanup.requireComplete()
        ChannelScanManager.unregisterLiveSession(appContext, this)
    }

    companion object {
        internal fun isRecoverablePlaybackFailure(reason: PlaybackPipeline.PlaybackUnavailableReason): Boolean =
            reason == PlaybackPipeline.PlaybackUnavailableReason.CODEC_CONFIG_TIMEOUT ||
                reason == PlaybackPipeline.PlaybackUnavailableReason.FIRST_FRAME_TIMEOUT ||
                reason == PlaybackPipeline.PlaybackUnavailableReason.VIDEO_OUTPUT_RENDER_FAILED ||
                reason == PlaybackPipeline.PlaybackUnavailableReason.RECOVERABLE_CODEC_ERROR ||
                reason == PlaybackPipeline.PlaybackUnavailableReason.COMPRESSED_INPUT_LOSS ||
                reason == PlaybackPipeline.PlaybackUnavailableReason.AUDIO_FALLBACK_REQUIRED

        internal fun casGateUnavailableReason(
            decision: com.maleicacid.tvinput.aribsi.ServicePolicyDecision,
            linkageReady: Boolean,
            hasCasError: Boolean,
        ): Int? =
            when {
                hasCasError -> TvInputManager.VIDEO_UNAVAILABLE_REASON_CAS_UNKNOWN
                !decision.livePlaybackEligible(linkageReady) -> TvInputManager.VIDEO_UNAVAILABLE_REASON_BUFFERING
                else -> null
            }

        internal fun initialLiveSiPending(decision: com.maleicacid.tvinput.aribsi.ServicePolicyDecision): Boolean =
            !decision.liveInputReady && decision.state == com.maleicacid.tvinput.aribsi.ServicePolicyState.PENDING

        internal fun commitPlaybackStartResult(
            next: PlaybackStartState,
            accept: (PlaybackStartState) -> Unit,
            notifyUnavailable: (Int) -> Unit,
        ) {
            accept(next)
            if (next is PlaybackStartState.Failed) notifyUnavailable(TvInputManager.VIDEO_UNAVAILABLE_REASON_UNKNOWN)
        }

        internal fun acceptPlaybackGenerationRestart(
            current: PlaybackStartState,
            restart: PlaybackPipeline.PlaybackGenerationRestart,
            accept: (PlaybackStartState) -> Unit,
            notifyUnavailable: (Int) -> Unit,
        ) {
            if (!PlaybackStartTransitions.acceptsGeneration(current, restart.originGeneration)) return
            val signature = PlaybackStartTransitions.signature(current) ?: return
            val result = restart.result
            val next =
                PlaybackStartTransitions.afterRestartResult(
                    current,
                    signature,
                    result.generation,
                    result.firstFramePending,
                    result.startedVideo || result.startedAudio || result.firstFramePending,
                )
            commitPlaybackStartResult(next, accept, notifyUnavailable)
        }

        private const val ENABLE_CAS_ORCHESTRATION = true
        private const val SESSION_CONTROL_WAIT_MS = 1_500L
        private const val RECOVERABLE_PLAYBACK_RETRY_DELAY_MS = 300L
        private const val SESSION_MAX_PENDING_DATA_TASKS = 64
        const val ACTION_SET_DUAL_MONO_PRESENTATION = "com.maleicacid.tvinput.tis.action.SET_DUAL_MONO_PRESENTATION"
        const val EXTRA_DUAL_MONO_PRESENTATION = "presentation"
        const val DUAL_MONO_MAIN = "main"
        const val DUAL_MONO_SUB = "sub"
        const val DUAL_MONO_MAIN_SUB = "main_sub"
    }
}
