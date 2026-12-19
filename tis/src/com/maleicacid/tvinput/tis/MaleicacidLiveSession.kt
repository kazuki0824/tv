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
import com.maleicacid.tvinput.aribsi.AribComponentEntry
import com.maleicacid.tvinput.aribsi.AribElementaryStream
import com.maleicacid.tvinput.aribsi.AribEvent
import com.maleicacid.tvinput.aribsi.AribRatingMapper
import com.maleicacid.tvinput.aribsi.AribService
import com.maleicacid.tvinput.aribsi.AribSiEngine
import com.maleicacid.tvinput.aribsi.SectionIngestController
import com.maleicacid.tvinput.aribsi.SiDiscoveryProfile
import com.maleicacid.tvinput.aribsi.SiParseStatus
import com.maleicacid.tvinput.common.CaptionTimestamp
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.db.ChannelRecord
import com.maleicacid.tvinput.db.ProgramRecord
import java.util.concurrent.atomic.AtomicBoolean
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
    private val eventModelMapper =
        com.maleicacid.tvinput.aribsi
            .EventModelMapper()
    private val tvProviderWriter = TvProviderWriter(serviceContext, inputId)
    private val currentProgramRatingResolver = CurrentProgramRatingResolver(appContext)
    private val programPublishCoordinator = ProgramPublishCoordinator(tvProviderWriter)
    private val releaseOnce = AtomicBoolean(false)
    private var releaseCleanup: ResourceCleanup? = null
    private var parentalReceiverRegistered = false

    // 完全登録の印ではなく、部分成功も含めたunregister義務。登録失敗はaccepted tune失敗で回収する。
    private var programObserverRegistered = false
    private val programProviderDirty = AtomicBoolean(false)
    private val programProviderObserver =
        object : android.database.ContentObserver(null) {
            override fun onChange(selfChange: Boolean) {
                programProviderDirty.set(true)
            }
        }

    private val sessionExecutor =
        LifecycleSerialExecutor(
            "maleicacid-live-session-$sessionId",
            maxPendingDataTasks = SESSION_MAX_PENDING_DATA_TASKS,
        )
    private val siRefreshQueued = AtomicBoolean(false)
    private val siRefreshDirty = AtomicBoolean(false)
    private val pendingAudioPresentationGeneration = AtomicReference<Long?>(null)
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
    private var playbackRetryTask: Runnable? = null

    // セクション更新ごとの重複ログを抑える診断用の最終出力値.判定の正本ではない。
    private var lastPlaybackGateDiagnostic: String? = null
    private var latestLiveSnapshot: com.maleicacid.tvinput.aribsi.LivePlaybackSnapshot? = null
    private val latestService: AribService?
        get() = latestLiveSnapshot?.services?.firstOrNull { it.serviceKey == currentService }
    private val latestVideoMetadataByProgramKey = linkedMapOf<String, PlaybackPipeline.VideoFormatInfo>()
    private var videoTrackFormat: Pair<Long, PlaybackPipeline.VideoFormatInfo>? = null
    private var preferredAudioTrackId: String? = null
    private var audioFallbackDisabled: Boolean = false
    private var dualMonoPresentation: PlaybackPipeline.DualMonoPresentation = PlaybackPipeline.DualMonoPresentation.MAIN
    private var frontendSignalUnavailable: Boolean = false
    private var selectedSubtitleIntent: TunerController.SubtitleIntent? = null
    private var publishedSubtitleTrackId: String? = null
    private var subtitleExplicitlyDisabled: Boolean = false
    private var notifiedAudioTrackId: String? = null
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

    private enum class ParentalAccessState { UNKNOWN, ALLOWED, BLOCKED }

    private sealed class ContentAccessDecision {
        data class Block(
            val rating: TvContentRating,
        ) : ContentAccessDecision()

        object Allow : ContentAccessDecision()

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
        tunerController.setOnSectionIngestedCallback { _, _ -> requestSiRefresh() }
        tunerController.setPlaybackCallbacks(
            onVideoAvailable = { generation -> enqueueSessionAction { handleFirstFrameAvailable(generation) } },
            onVideoUnavailable = { reason -> enqueueSessionAction { handlePlaybackUnavailable(reason) } },
        )
        tunerController.setOnAudioPresentationChanged(::requestAudioPresentationRefresh)
        tunerController.setOnVideoFormatDiscoveredCallback { generation, info ->
            enqueueSessionAction { updateCurrentProgramVideoMetadata(generation, info) }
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
            refreshPublishedTracks()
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
            if (managementReceived) refreshPublishedTracks()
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

    @Suppress("MaxLineLength")
    private fun <T> runOnSessionExecutorBlocking(
        cleanup: Boolean = false,
        action: () -> T,
    ): T =
        try {
            sessionExecutor.callControl(SESSION_CONTROL_WAIT_MS, cleanup = cleanup) {
                check(cleanup || !releaseOnce.get()) { "解放中のownerへ通常controlを実行できません" }
                action()
            }
        } catch (error: ControlResultUnknownException) {
            releaseOnce.set(true)
            sessionExecutor.executeCleanupControl { onRelease() }
            throw error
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

    private fun requestAudioPresentationRefresh(generation: Long) {
        if (releaseOnce.get()) return
        val pending =
            pendingAudioPresentationGeneration.getAndUpdate { previous ->
                maxOf(previous ?: generation, generation)
            }
        if (pending != null) return
        enqueueSessionAction {
            // 実行中の変更は次の一件にまとめ、処理時点の有効な出力から一覧を再評価する。
            val latest = pendingAudioPresentationGeneration.getAndSet(null) ?: return@enqueueSessionAction
            if (PlaybackStartTransitions.acceptsGeneration(playbackState, latest)) {
                refreshPublishedTracks(::updateTracksFromSi)
            }
        }
    }

    private fun requestSiRefresh() {
        if (releaseOnce.get()) return
        siRefreshDirty.set(true)
        if (!siRefreshQueued.compareAndSet(false, true)) return
        sessionExecutor.executeCallback(
            isReleased = releaseOnce::get,
            onFailure = { error ->
                siRefreshQueued.set(false)
                handleSubmissionFailure(error)
            },
        ) {
            try {
                siRefreshDirty.set(false)
                refreshDynamicSiAndCasFilters()
            } finally {
                siRefreshQueued.set(false)
                if (siRefreshDirty.get() && !releaseOnce.get()) requestSiRefresh()
            }
        }
    }

    override fun onSetSurface(surface: Surface?): Boolean =
        !releaseOnce.get() &&
            runCatching {
                runOnSessionExecutorBlocking {
                    !releaseOnce.get() && onSetSurfaceOnSessionExecutor(surface)
                }
            }.getOrDefault(false)

    private fun onSetSurfaceOnSessionExecutor(surface: Surface?): Boolean {
        this.surface = surface
        tunerController.setSurface(surface)
        tracePlaybackGate(if (surface == null) "SURFACE_DETACHED" else "SURFACE_ATTACHED")
        // 現在の再生世代にboundされた選択を優先し、SI一時未取得で予約を失効させない。
        val selection = PlaybackStartTransitions.request(playbackState)?.selection
        val audioOnly =
            selection?.takeIf { it.serviceKey == currentService }?.let { it.video == null && it.audio != null }
                ?: PlaybackPolicy.isAudioOnlyService(latestService?.serviceType)
        if (audioOnly) {
            if (playbackState !is PlaybackStartState.Started && playbackRetryTask == null) {
                refreshDynamicSiAndCasFilters()
            }
            return true
        }
        cancelPlaybackRetry()
        if (surface?.isValid != true) {
            stopPlaybackAndRefreshTracks()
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
            val service = latestService
            if (service != null && currentServicePolicy().registrationReady) {
                updateSubtitleSelection(
                    tunerController.tracksFor(service.streams, currentDefaultComponentGroupTags(service.serviceKey)),
                    service.streams,
                )
            } else {
                refreshPublishedTracks()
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
    ) {
        releaseOnce.set(true)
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
        prepareSessionForTune(channelUri)
        val outcome =
            tunerController.tuneForLive(channelUri) {
                aribSiEngine.reset()
                sectionIngestController.resetForTune()
            }
        if (!outcome.success || outcome.channel == null) {
            tracePlaybackGate("TUNE_FAILED result=${outcome.resultCode} detail=${outcome.message}")
            notifyVideoUnavailable(TvInputManager.VIDEO_UNAVAILABLE_REASON_UNKNOWN)
            return false
        }
        currentService = outcome.channel.serviceKey
        aribSiEngine.setDiscoveryProfile(
            when {
                outcome.channel.deliverySystem == ChannelRecord.DELIVERY_SYSTEM_ISDB_T -> SiDiscoveryProfile.ISDB_T
                outcome.channel.satelliteBand == "110CS" -> SiDiscoveryProfile.CS110
                else -> SiDiscoveryProfile.BS
            },
        )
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

    private fun prepareSessionForTune(channelUri: Uri) {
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
        programPublishCoordinator.reset()
        registerProgramProviderObserver()
        preferredAudioTrackId = null
        audioFallbackDisabled = false
        dualMonoPresentation = PlaybackPipeline.DualMonoPresentation.MAIN
        frontendSignalUnavailable = false
        selectedSubtitleIntent = null
        publishedSubtitleTrackId = null
        subtitleExplicitlyDisabled = false
        captionController.setEnabled(captionEnabled)
        captionController.selectTrack(null)
        superimposeController.setEnabled(true)
        superimposeController.selectTrack(null)
        notifiedAudioTrackId = null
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

    // 同じ入力に対する分岐・項目写像を保持し、処理分割による状態の受け渡しを増やさない。
    // 同じ入力と資源寿命を扱う手順を一続きに確認できる形に保つ。
    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    // 境界呼出しの失敗を漏らさず扱い、既存の診断・解放・失敗伝播へ渡す。
    @Suppress("CyclomaticComplexMethod", "ComplexCondition", "LongMethod", "MaxLineLength", "ReturnCount", "TooGenericExceptionCaught")
    private fun refreshDynamicSiAndCasFilters() {
        val serviceKey = currentService ?: return
        val previouslyPending = initialLiveSiPending(currentServicePolicy())
        val transaction = aribSiEngine.livePlaybackSnapshot()
        latestLiveSnapshot = transaction
        val service = transaction.services.firstOrNull { it.serviceKey == serviceKey }
        val pmtPids = transaction.pmtPidsFor(serviceKey)
        val decision = currentServicePolicy()
        // 登録可能と判定したPMT trackは、CA descriptor解決・CAS確立・AV再生開始を待たずに通知する。
        // 不完全／不適格なserviceは広告せず、字幕言語は管理PES受信後だけ追加する。
        if (decision.registrationReady && service != null) {
            updateTracksFromSi(service)
        } else {
            refreshPublishedTracks()
        }
        if (playbackState == PlaybackStartState.Idle && previouslyPending && initialLiveSiPending(decision)) {
            // SDT-actualの受理と、同じPIDのSDT-other/BATの受信を混同しない。
            val sdtDelivery = if ("SDT" in decision.reasons) " ${sectionIngestController.sdtDeliveryDiagnostic()}" else ""
            tracePlaybackGate(
                "SI_PENDING servicePresent=${service != null} pmtPids=$pmtPids " +
                    "state=${decision.state} reasons=${decision.reasons}$sdtDelivery",
            )
            tunerController.updatePmtFilters(pmtPids, currentGeneration)
            publishLiveProgramSnapshot()
            return
        }
        val allCaMetadata = if (ENABLE_CAS_ORCHESTRATION) transaction.effectiveCaMetadata else emptyList()
        val caMetadata = SectionFilterPolicy.metadataForLiveService(decision.requiresCas, serviceKey, allCaMetadata)
        val casResult =
            try {
                tunerController.updateCasMetadataAndFilters(caMetadata, pmtPids, currentGeneration, decision.casDecisionReady)
            } catch (failure: Exception) {
                cancelPlaybackRetry()
                playbackState = PlaybackStartState.Stopped
                try {
                    SectionFilterPolicy.completeCleanup(
                        { beginCaptionPresentationGeneration(-1L, false) },
                        ::refreshPublishedTracks,
                        { notifyVideoUnavailable(TvInputManager.VIDEO_UNAVAILABLE_REASON_UNKNOWN) },
                    )
                } catch (cleanup: Exception) {
                    if (cleanup !== failure) failure.addSuppressed(cleanup)
                }
                throw failure
            }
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
                refreshPublishedTracks()
                notifyVideoUnavailable(TvInputManager.VIDEO_UNAVAILABLE_REASON_BUFFERING)
            }
        }
        if (decision.registrationReady) refreshCurrentProgramRatingState()
        if (!decision.casDecisionReady) return
        val casLinkageReady = currentCasLinkageReady()
        // 接続待ちと実際のCAS失敗を区別する。未準備をCAS_UNKNOWNへ昇格させない。
        val casErrors =
            casResult.diagnostics
                .filter { it.state == CasController.State.ERROR }
                .map { "${it.errorCode}:system=${it.caSystemId}:pid=${it.pid?.value}" }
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
                stopPlaybackAndRefreshTracks()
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

            ContentAccessDecision.Allow -> {
                notifyAllowedContent()
            }

            is ContentAccessDecision.HoldPrevious -> {
                holdPreviousParentalAccessState(decision.reason)
                if (lastParentalAccessState != ParentalAccessState.ALLOWED) {
                    tracePlaybackGate("PARENTAL_DECISION_PENDING reason=${decision.reason}")
                    return false
                }
            }
        }
        val currentEvent = currentProgramEvent(service.serviceKey)
        val initialSelection =
            tunerController.selectAvStreams(
                service.serviceKey,
                service.pcrPid,
                service.streams,
                preferredAudioTrackId,
                selectedSubtitleIntent,
                audioExplicitlyDisabled = audioFallbackDisabled,
                subtitleExplicitlyDisabled = subtitleExplicitlyDisabled,
                defaultComponentGroupTags = defaultComponentGroupTags(currentEvent),
                dualMonoPresentation = dualMonoPresentation,
            )
        val currentAudioComponent =
            audioComponentsByTag(currentEvent)[initialSelection.audio?.componentTag]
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
            stopPlaybackAndRefreshTracks()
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
        if (!hasPlaybackInput(service, selection)) {
            tracePlaybackGate("INVALID_PLAYBACK_INPUT")
            return false
        }
        val stateBeforeAttempt = playbackState
        val requiresCas = servicePolicy.requiresCas
        val protectedLinkage = requiresCas && casLinkageReady
        val previousSelection =
            PlaybackStartTransitions.previousSelectionForSamePlayback(
                stateBeforeAttempt,
                selection,
                requiresCas,
                protectedLinkage,
            )
        if (previousSelection != null &&
            keepPlaybackAudioConfiguration(stateBeforeAttempt, previousSelection, selection)
        ) {
            PlaybackStartTransitions.request(stateBeforeAttempt)?.selection = selection
            tracePlaybackGate("START_SKIPPED state=$stateBeforeAttempt")
            if (stateBeforeAttempt is PlaybackStartState.Started ||
                stateBeforeAttempt is PlaybackStartState.WaitingFirstOutput
            ) {
                PlaybackStartTransitions.pipelineGeneration(stateBeforeAttempt)?.let {
                    tunerController.refreshCaptionInputs(selection, it)
                }
            }
            return stateBeforeAttempt is PlaybackStartState.Started
        }
        tracePlaybackGate(
            "START_ATTEMPT videoPid=${selection.video?.elementaryPid} videoType=${selection.video?.streamType} " +
                "audioPid=${selection.audio?.elementaryPid} audioType=${selection.audio?.streamType} " +
                "requiresCas=${servicePolicy.requiresCas}",
        )
        cancelPlaybackRetry()
        val request = PlaybackStartRequest(selection, requiresCas, protectedLinkage)
        playbackState = PlaybackStartState.Starting(request)
        val result = tunerController.startPlayback(request.selection, request.requiresCas, currentGeneration)
        val next =
            if (result == null) {
                PlaybackStartState.Failed(request, pipelineGeneration = null)
            } else {
                PlaybackStartTransitions.afterRestartResult(
                    playbackState,
                    request,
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

    private fun keepPlaybackAudioConfiguration(
        state: PlaybackStartState,
        previous: TunerController.AvStreamSelection,
        selection: TunerController.AvStreamSelection,
    ): Boolean {
        val active = state is PlaybackStartState.Started || state is PlaybackStartState.WaitingFirstOutput
        val previousAsc = previous.audio?.codecFacts?.audioConfigHex
        val nextAsc = selection.audio?.codecFacts?.audioConfigHex
        val ascChanged = !previousAsc.equals(nextAsc, ignoreCase = true)
        val channelConfigurationChanged = previous.audioChannelConfiguration != selection.audioChannelConfiguration
        return if (active && (ascChanged || channelConfigurationChanged)) {
            tunerController.refreshAudioConfig(selection)
        } else {
            CodecFormatPolicy.sameAudioConfiguration(previous, selection)
        }
    }

    private fun hasPlaybackInput(
        service: AribService,
        selection: TunerController.AvStreamSelection,
    ): Boolean =
        if (PlaybackPolicy.isAudioOnlyService(service.serviceType)) {
            selection.audio != null
        } else {
            selection.video != null
        }

    override fun onAppPrivateCommand(
        action: String,
        data: Bundle?,
    ) {
        enqueueSessionAction {
            if (action != ACTION_SET_DUAL_MONO_PRESENTATION) return@enqueueSessionAction
            val presentation =
                when (data?.getString(EXTRA_DUAL_MONO_PRESENTATION)) {
                    DUAL_MONO_MAIN -> PlaybackPipeline.DualMonoPresentation.MAIN
                    DUAL_MONO_SUB -> PlaybackPipeline.DualMonoPresentation.SUB
                    DUAL_MONO_MAIN_SUB -> PlaybackPipeline.DualMonoPresentation.MAIN_SUB
                    else -> return@enqueueSessionAction
                }
            val service = latestService ?: return@enqueueSessionAction
            val currentEvent = currentProgramEvent(service.serviceKey)
            val audioComponents = audioComponentsByTag(currentEvent)
            if (!currentServicePolicy().registrationReady) {
                refreshPublishedTracks()
                return@enqueueSessionAction
            }
            val output =
                tunerController.updateAudioPresentation(service.serviceKey, service.streams) { tag ->
                    tag?.let(audioComponents::get)
                }
            val track =
                output?.takeIf { it.selectable }?.let { current ->
                    service.streams.firstOrNull {
                        it.elementaryPid == current.pid && TunerSelectionPolicy.isSupportedAudioStream(it)
                    }
                }
            val applied =
                track?.let {
                    tunerController.setDualMonoPresentation(presentation, TunerSelectionPolicy.trackIdForAudio(it))
                }
            if (applied == true) {
                dualMonoPresentation = presentation
            }
            // 適用時と同じ番組の記述子で、拒否後の既定モードへの復帰も含めて実出力を公開する。
            updateTracks(service, currentEvent, audioComponents)
        }
    }

    override fun onSelectTrack(
        type: Int,
        trackId: String?,
    ): Boolean =
        !releaseOnce.get() &&
            runCatching {
                runOnSessionExecutorBlocking {
                    !releaseOnce.get() && onSelectTrackOnSessionExecutor(type, trackId)
                }
            }.getOrDefault(false)

    // 同じ入力に対する分岐・項目写像を保持し、処理分割による状態の受け渡しを増やさない。
    // 同じ入力と資源寿命を扱う手順を一続きに確認できる形に保つ。
    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("CyclomaticComplexMethod", "LongMethod", "MaxLineLength", "ReturnCount", "NestedBlockDepth")
    private fun onSelectTrackOnSessionExecutor(
        type: Int,
        trackId: String?,
    ): Boolean {
        val service = latestService
        if (type == TvTrackInfo.TYPE_SUBTITLE && trackId == null) {
            if (currentService == null) return false
            selectedSubtitleIntent = null
            subtitleExplicitlyDisabled = true
            captionController.selectTrack(null)
            notifySubtitleSelection(null)
            service?.let(::maybeStartPlayback)
            return true
        }
        if (service == null) return false
        if ((type == TvTrackInfo.TYPE_AUDIO || trackId != null) && !currentServicePolicy().registrationReady) {
            refreshPublishedTracks()
            return false
        }
        val currentEvent = currentProgramEvent(service.serviceKey)
        val audioComponents = audioComponentsByTag(currentEvent)
        val defaultComponentGroupTags = defaultComponentGroupTags(currentEvent)
        val output =
            if (type == TvTrackInfo.TYPE_AUDIO) {
                tunerController.updateAudioPresentation(service.serviceKey, service.streams) { tag ->
                    tag?.let(audioComponents::get)
                }
            } else {
                currentAudioOutput(service, audioComponents)
            }
        val tracks = displayTracksFor(service, defaultComponentGroupTags, output)
        return when (type) {
            TvTrackInfo.TYPE_AUDIO -> {
                val requested =
                    trackId?.let { wanted ->
                        tracks.firstOrNull { it.type == TvTrackInfo.TYPE_AUDIO && it.id == wanted }
                    } ?: run {
                        updateTracks(service, currentEvent, audioComponents, output)
                        return false
                    }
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
                    return requested.audioPresentation == null
                }
                val waitingForVideo = playbackState is PlaybackStartState.WaitingFirstOutput
                if (playbackState !is PlaybackStartState.Started && !waitingForVideo) {
                    updateTracks(service, currentEvent, audioComponents, output)
                    return false
                }
                val currentAudioTrack =
                    if (waitingForVideo) {
                        output?.selectable == true && output.pid == requested.pid &&
                            publishedTracks.any { it.type == TvTrackInfo.TYPE_AUDIO && it.id == requested.id }
                    } else {
                        physicalTrackId == preferredAudioTrackId
                    }
                if (currentAudioTrack && requested.audioPresentation != null) {
                    val applied = tunerController.setDualMonoPresentation(presentation, physicalTrackId)
                    // 選択意図と実音声経路は別物。経路不在時は通常の音声再取得へ進む。
                    if (applied != null) {
                        if (applied) {
                            dualMonoPresentation = presentation
                            audioFallbackDisabled = false
                        }
                        updateTracks(service, currentEvent, audioComponents)
                        return applied && notifiedAudioTrackId == requested.id
                    }
                }
                if (waitingForVideo) {
                    updateTracks(service, currentEvent, audioComponents)
                    return false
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
                val currentAudioComponent = initialSelection.audio?.componentTag?.let(audioComponents::get)
                val selection =
                    initialSelection.copy(
                        audioChannelConfiguration = currentAudioComponent?.channelConfiguration,
                        audioDualMono = currentAudioComponent?.dualMono,
                    )
                if (!hasPlaybackInput(service, selection)) {
                    preferredAudioTrackId = previousAudioTrackId
                    audioFallbackDisabled = previousAudioFallbackDisabled
                    dualMonoPresentation = previousDualMonoPresentation
                    updateTracks(service, currentEvent, audioComponents)
                    return false
                }
                val requiresCas = currentServicePolicy().requiresCas
                val request = PlaybackStartRequest(selection, requiresCas, requiresCas && currentCasLinkageReady())
                val switched =
                    tunerController.switchAudioTrack(
                        request.selection,
                        requirePresentation = requested.audioPresentation != null,
                    )
                if (switched != null && switched.generation >= 0L) {
                    val next =
                        PlaybackStartTransitions.afterRestartResult(
                            playbackState,
                            request,
                            switched.generation,
                            switched.firstFramePending,
                            switched.firstFramePending || switched.switchedAudio,
                        )
                    commitPlaybackStartResult(next, ::updatePlaybackStartState) { notifyVideoUnavailable(it) }
                }
                if (switched?.switchedAudio == true) {
                    if (switched.generation < 0L) {
                        (playbackState as? PlaybackStartState.Started)?.let { current ->
                            updatePlaybackStartState(current.copy(request = request))
                        }
                    }
                    updateTracks(service, currentEvent, audioComponents)
                    requested.audioPresentation == null || notifiedAudioTrackId == requested.id
                } else {
                    if (switched?.previousInputClosed == true) {
                        preferredAudioTrackId = null
                        updateTracks(service, currentEvent, audioComponents)
                        publishAudioSelection(null)
                    } else {
                        preferredAudioTrackId = previousAudioTrackId
                        audioFallbackDisabled = previousAudioFallbackDisabled
                        dualMonoPresentation = previousDualMonoPresentation
                        updateTracks(service, currentEvent, audioComponents)
                    }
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
                val subtitle = tracks.firstOrNull { it.type == TvTrackInfo.TYPE_SUBTITLE && it.id == trackId } ?: return false
                selectedSubtitleIntent = subtitle.subtitleIntent()
                subtitleExplicitlyDisabled = false
                captionController.selectTrack(subtitle)
                if (captionEnabled) notifySubtitleSelection(subtitle.id)
                maybeStartPlayback(service)
                true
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

    private fun audioComponentsByTag(event: AribEvent?): Map<Int, AribComponentEntry> =
        buildMap {
            event?.descriptors?.components?.audio.orEmpty().forEach { component ->
                val tag = component.componentTag
                if (tag != null && component.parseStatus == SiParseStatus.OK && tag !in this) put(tag, component)
            }
        }

    private fun currentDefaultComponentGroupTags(serviceKey: ServiceKey): Set<Int>? =
        defaultComponentGroupTags(currentProgramEvent(serviceKey))

    private fun defaultComponentGroupTags(event: AribEvent?): Set<Int>? =
        event
            ?.descriptors
            ?.componentGroups
            ?.asSequence()
            ?.filter { it.componentGroupType == 0 }
            ?.flatMap { it.groups.asSequence() }
            ?.firstOrNull { it.componentGroupId == 0 }
            ?.componentTags
            ?.toSet()
            ?.takeIf { it.isNotEmpty() }

    private fun publishAudioSelection(id: String?) {
        if (notifiedAudioTrackId == id) return
        notifiedAudioTrackId = id
        notifyTrackSelected(TvTrackInfo.TYPE_AUDIO, id)
    }

    private fun updateTracksFromSi(service: AribService) {
        val currentEvent = currentProgramEvent(service.serviceKey)
        val audioComponents = audioComponentsByTag(currentEvent)
        val output =
            tunerController.updateAudioPresentation(service.serviceKey, service.streams) { componentTag ->
                componentTag?.let(audioComponents::get)
            }
        updateTracks(service, currentEvent, audioComponents, output)
    }

    private fun currentAudioOutput(
        service: AribService,
        audioComponents: Map<Int, AribComponentEntry>,
    ): PlaybackPipeline.AudioPresentationOutput? =
        tunerController.audioPresentationOutput(service.serviceKey, service.streams) { componentTag ->
            componentTag?.let(audioComponents::get)
        }

    private fun displayTracksFor(
        service: AribService,
        defaultComponentGroupTags: Set<Int>?,
        output: PlaybackPipeline.AudioPresentationOutput?,
    ): List<TunerController.TisTrack> =
        TunerSelectionPolicy.withDualMonoPresentations(
            tunerController.tracksFor(service.streams, defaultComponentGroupTags),
        ) { track -> output?.selectable == true && track.pid == output.pid }

    private fun updateTracks(service: AribService) {
        val currentEvent = currentProgramEvent(service.serviceKey)
        updateTracks(service, currentEvent, audioComponentsByTag(currentEvent))
    }

    // 同じ入力に対する分岐・項目写像を保持し、処理分割による状態の受け渡しを増やさない。
    // 同じ入力と資源寿命を扱う手順を一続きに確認できる形に保つ。
    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("CyclomaticComplexMethod", "LongMethod", "MaxLineLength")
    private fun updateTracks(
        service: AribService,
        currentEvent: AribEvent?,
        audioComponents: Map<Int, AribComponentEntry>,
        output: PlaybackPipeline.AudioPresentationOutput? = currentAudioOutput(service, audioComponents),
    ) {
        val defaultComponentGroupTags = defaultComponentGroupTags(currentEvent)
        val tracks = displayTracksFor(service, defaultComponentGroupTags, output)
        val audioMetadataByTrackId =
            tracks
                .filter { it.type == TvTrackInfo.TYPE_AUDIO }
                .associate { track ->
                    val component = track.componentTag?.let(audioComponents::get)
                    track.id to
                        AudioTrackMetadataPolicy.project(track.streamType, track.language, component, track.audioPresentation)
                }
        val videoMetadataByTrackId =
            tracks
                .filter { it.type == TvTrackInfo.TYPE_VIDEO }
                .associate { track ->
                    val component =
                        currentEvent?.descriptors?.components?.video?.firstOrNull {
                            track.componentTag != null && it.componentTag == track.componentTag && it.parseStatus == SiParseStatus.OK
                        }
                    val exact = exactVideoFormatForTrack(service, track)
                    track.id to VideoTrackMetadataPolicy.project(component, exact)
                }
        val projectedTracks =
            tracks.map { track ->
                val builder = TvTrackInfo.Builder(track.type, track.id)
                val audioMetadata = audioMetadataByTrackId[track.id]
                val videoMetadata = videoMetadataByTrackId[track.id]
                val language = if (audioMetadata != null) audioMetadata.language else track.language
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
            publishedTracks = projectedTrackSet
            notifyTracksChanged(projectedTracks)
            // 映像の選択通知はトラック集合の更新時に行う。
            // 明示的な選択操作はonSelectTrackで別途通知する。
            tracks.firstOrNull { it.type == TvTrackInfo.TYPE_VIDEO }?.let { notifyTrackSelected(TvTrackInfo.TYPE_VIDEO, it.id) }
        }
        // 同じID・言語でも再開した字幕入力のparserが別なら内部選択を更新する。
        updateSubtitleSelection(tracks, service.streams)
        val applied =
            tracks.firstOrNull { track ->
                output != null && track.type == TvTrackInfo.TYPE_AUDIO && track.pid == output.pid &&
                    track.audioPresentation == output.applied
            }
        if (applied != null) preferredAudioTrackId = TunerSelectionPolicy.physicalAudioTrackId(applied)
        publishAudioSelection(applied?.id)
        updateSuperimposeSelection(service, defaultComponentGroupTags)
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    private fun updateSubtitleSelection(
        tracks: List<TunerController.TisTrack>,
        streams: List<AribElementaryStream>,
    ) {
        if (subtitleExplicitlyDisabled) {
            selectedSubtitleIntent = null
            captionController.selectTrack(null)
            return
        }
        val wanted = selectedSubtitleIntent
        val pending = wanted?.takeIf { it.input.languages.isEmpty() }?.currentStream(streams) != null
        val selected =
            tracks.firstOrNull { it.type == TvTrackInfo.TYPE_SUBTITLE && it.matchesSubtitleIntent(wanted) }
                ?: if (!pending) {
                    tracks.firstOrNull { it.type == TvTrackInfo.TYPE_SUBTITLE }
                } else {
                    null
                }
        // 管理の再取得中は公開選択を解除し、同じ入力での選択意図は保持する。
        if (!pending) selectedSubtitleIntent = selected?.subtitleIntent()
        captionController.selectTrack(selected)
        val effective = selected?.id.takeIf { captionEnabled }
        if (effective != publishedSubtitleTrackId) notifySubtitleSelection(effective)
    }

    private fun notifySubtitleSelection(trackId: String?) {
        publishedSubtitleTrackId = trackId
        notifyTrackSelected(TvTrackInfo.TYPE_SUBTITLE, trackId)
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    private fun updateSuperimposeSelection(
        service: AribService,
        defaultComponentGroupTags: Set<Int>?,
    ) {
        if (PlaybackPolicy.isAudioOnlyService(service.serviceType)) {
            superimposeController.selectTrack(null)
            return
        }
        val track = tunerController.superimposeTrackFor(service.streams, defaultComponentGroupTags)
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
        val previousGeneration = PlaybackStartTransitions.pipelineGeneration(playbackState)
        playbackState = next
        val generationChanged = previousGeneration != PlaybackStartTransitions.pipelineGeneration(next)
        if (generationChanged || next is PlaybackStartState.Failed) {
            // 新世代の通知が遷移より先に処理された場合も、現行出力を一度反映する。
            refreshPublishedTracks()
        }
        if (next is PlaybackStartState.Failed) {
            beginCaptionPresentationGeneration(-1L, false)
        } else {
            beginCaptionPresentationGeneration(
                PlaybackStartTransitions.pipelineGeneration(next) ?: -1L,
                hasVideo = PlaybackStartTransitions.request(next)?.selection?.video != null,
            )
        }
        onCaptionPlaybackClockChanged()
    }

    private fun stopPlaybackAndRefreshTracks() {
        playbackState = PlaybackStartState.Stopped
        tunerController.stopPlayback()
        beginCaptionPresentationGeneration(-1L, false)
        refreshPublishedTracks()
    }

    private fun refreshPublishedTracks() = refreshPublishedTracks(::updateTracks)

    private fun refreshPublishedTracks(publish: (AribService) -> Unit) {
        val service = latestService
        if (service != null && currentServicePolicy().registrationReady) {
            publish(service)
        } else {
            val videoWasPublished = publishedTracks.any { it.type == TvTrackInfo.TYPE_VIDEO }
            if (publishedTracks.isNotEmpty()) {
                publishedTracks = emptySet()
                notifyTracksChanged(emptyList())
            }
            if (videoWasPublished) notifyTrackSelected(TvTrackInfo.TYPE_VIDEO, null)
            if (publishedSubtitleTrackId != null) notifySubtitleSelection(null)
            publishAudioSelection(null)
        }
    }

    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("ReturnCount")
    private fun handleFirstFrameAvailable(generation: Long) {
        val state = playbackState as? PlaybackStartState.WaitingFirstOutput ?: return
        if (state.pipelineGeneration != generation || !tunerController.isCurrentPlaybackGeneration(generation)) return
        playbackState = PlaybackStartState.Started(state.request, state.pipelineGeneration)
        tracePlaybackGate("FIRST_FRAME_AVAILABLE pipelineGeneration=$generation")
        onCaptionPlaybackClockChanged()
        when (val decision = contentAccessDecision()) {
            is ContentAccessDecision.Block -> {
                rememberBlockedContent(decision.rating)
                stopPlaybackForBlockedContent(decision.rating)
                return
            }

            ContentAccessDecision.Allow -> {
                notifyAllowedContent()
                notifyVideoAvailable()
            }

            is ContentAccessDecision.HoldPrevious -> {
                holdPreviousParentalAccessState(decision.reason)
                if (lastParentalAccessState == ParentalAccessState.ALLOWED) notifyVideoAvailable()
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
        refreshPublishedTracks()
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
                stopPlaybackAndRefreshTracks()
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
        if (!tunerController.isCurrentPlaybackGeneration(reason.generation)) {
            refreshPublishedTracks()
        }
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
        // ECM失敗でpipelineが停止済みなら、直後の復旧通知が最新readyを観測しても同じ入力で再開できる。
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
            val request = PlaybackStartTransitions.request(playbackState)
            if (request != null) {
                playbackState =
                    PlaybackStartState.Failed(
                        request,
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
        playbackRetryTask?.let(unblockTimerHandler::removeCallbacks)
        playbackRetryTask = null
    }

    // 同じ再生世代と回復権限の照合を一つの境界で完結する。
    @Suppress("ComplexCondition", "ReturnCount")
    private fun scheduleRecoverablePlaybackRetry(reason: PlaybackPipeline.PlaybackUnavailable): Boolean {
        val failed = playbackState as? PlaybackStartState.Failed ?: return false
        // 映像Surfaceは失敗した再生世代に映像がある場合だけ再試行の前提とする。
        if (!isRecoverablePlaybackFailure(reason.reason) || releaseOnce.get() ||
            frontendSignalUnavailable || (failed.request.selection.video != null && surface?.isValid != true)
        ) {
            return false
        }
        if (failed.pipelineGeneration != reason.generation || playbackRetryTask != null) return false
        val tuneGeneration = currentGeneration
        // 予約を消費してから通常の開始入口へ戻る。過去の復旧回数は開始条件にしない。
        val task =
            object : Runnable {
                override fun run() {
                    enqueueSessionAction {
                        if (playbackRetryTask !== this) return@enqueueSessionAction
                        playbackRetryTask = null
                        val current = playbackState as? PlaybackStartState.Failed ?: return@enqueueSessionAction
                        val waitsForSurface = current.request.selection.video != null && surface?.isValid != true
                        if (releaseOnce.get() || tuneGeneration != currentGeneration ||
                            current != failed || waitsForSurface ||
                            frontendSignalUnavailable
                        ) {
                            return@enqueueSessionAction
                        }
                        playbackState = PlaybackStartState.Idle
                        latestService?.let(::maybeStartPlayback)
                    }
                }
            }
        playbackRetryTask = task
        if (!unblockTimerHandler.postDelayed(task, RECOVERABLE_PLAYBACK_RETRY_DELAY_MS)) {
            playbackRetryTask = null
            android.util.Log.w(com.maleicacid.tvinput.common.LogTags.TIS, "再生再試行timerの投入に失敗しました")
            return false
        }
        return true
    }

    private fun stopPlaybackForBlockedContent(rating: TvContentRating) {
        notifyContentBlocked(rating)
        cancelPlaybackRetry()
        stopPlaybackAndRefreshTracks()
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("MaxLineLength", "ReturnCount")
    private fun contentAccessDecision(): ContentAccessDecision {
        val manager = tvInputManager ?: return ContentAccessDecision.Allow
        if (!manager.isParentalControlsEnabled) return ContentAccessDecision.Allow
        return when (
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
                val ratingSet = result.ratingSet
                clearUnblocksIfCurrentProgramChanged(ratingSet)
                ratingSet
                    .ratingsForBlocking()
                    .firstNotNullOfOrNull { rating ->
                        if (!temporaryUnblocks.contains(rating, System.currentTimeMillis(), android.os.SystemClock.elapsedRealtime()) &&
                            manager.isRatingBlocked(rating)
                        ) {
                            rating
                        } else {
                            null
                        }
                    }?.let { ContentAccessDecision.Block(it) } ?: ContentAccessDecision.Allow
            }

            is CurrentProgramRatingResolver.ResolveResult.ProviderQueryFailed -> {
                android.util.Log.w(
                    com.maleicacid.tvinput.common.LogTags.TIS,
                    "TvProvider current program rating query failure; keeping previous parental access state reason=${result.reason}",
                )
                ContentAccessDecision.HoldPrevious(result.reason)
            }
        }
    }

    private fun notifyAllowedContent(unblockResponse: Boolean = false) {
        val changed = lastParentalAccessState != ParentalAccessState.ALLOWED
        lastParentalAccessState = ParentalAccessState.ALLOWED
        lastBlockedRating = null
        if (changed || unblockResponse) notifyContentAllowed()
    }

    private fun rememberBlockedContent(rating: TvContentRating) {
        lastParentalAccessState = ParentalAccessState.BLOCKED
        lastBlockedRating = rating
    }

    private fun holdPreviousParentalAccessState(reason: String) {
        when (lastParentalAccessState) {
            ParentalAccessState.ALLOWED -> {
                android.util.Log.w(
                    com.maleicacid.tvinput.common.LogTags.TIS,
                    "TvProvider rating query failure中のため、直前の許可状態を維持します reason=$reason",
                )
            }

            ParentalAccessState.BLOCKED -> {
                val blocked = lastBlockedRating
                android.util.Log.w(
                    com.maleicacid.tvinput.common.LogTags.TIS,
                    "TvProvider rating query failure中のため、直前の遮断状態を維持します reason=$reason",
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
                    "TvProvider rating query failure中で直前状態が無いため、許可通知を出さず映像不可にします reason=$reason",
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

    private fun reevaluateParentalControls(unblockResponse: Boolean = false) {
        when (val decision = contentAccessDecision()) {
            is ContentAccessDecision.Block -> {
                rememberBlockedContent(decision.rating)
                stopPlaybackForBlockedContent(decision.rating)
            }

            ContentAccessDecision.Allow -> {
                notifyAllowedContent(unblockResponse)
                latestService?.let { service ->
                    playbackState = PlaybackStartTransitions.allowRetry(playbackState)
                    maybeStartPlayback(service)
                }
            }

            is ContentAccessDecision.HoldPrevious -> {
                holdPreviousParentalAccessState(decision.reason)
            }
        }
    }

    private fun exactVideoFormatForTrack(
        service: AribService,
        track: TunerController.TisTrack,
    ): PlaybackPipeline.VideoFormatInfo? {
        val input = PlaybackStartTransitions.request(playbackState)?.selection
        val stream = service.streams.firstOrNull { it.elementaryPid == track.pid }
        return videoTrackFormat
            ?.takeIf {
                input?.serviceKey == service.serviceKey && stream != null &&
                    CodecFormatPolicy.sameVideoConfiguration(input.video, stream) &&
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
        refreshPublishedTracks()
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
        val records =
            eventModelMapper.toProgramRecords(
                profile = transaction.discoveryProfile,
                events =
                    transaction.events.filter { event ->
                        ProgramVideoMetadataPolicy.eventContainsTime(event, key, now)
                    },
                semanticFactsByServiceKey = transaction.semanticFactsByServiceKey,
                malformedCaDescriptorCountByServiceKey = transaction.malformedCaDescriptorCountByServiceKey,
                ratingProfileByServiceKey = mapOf(key to currentRatingProfile),
            )
        if (records.isEmpty()) return
        rememberVideoMetadata(records, info)
        publishLivePrograms(applyLatestVideoMetadata(records), transaction, onlyService = key)
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    private fun refreshCurrentProgramRatingState() {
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
            }

            is CurrentProgramRatingResolver.ResolveResult.ProviderQueryFailed -> {
                android.util.Log.w(
                    com.maleicacid.tvinput.common.LogTags.TIS,
                    "TvProvider rating query failure中のため unblock 状態を更新しません reason=${result.reason}",
                )
            }
        }
    }

    private fun publishLiveProgramSnapshot() {
        val key = currentService ?: return
        val transaction = latestLiveSnapshot?.programs ?: return
        val ratingProfiles =
            transaction.events
                .map { it.serviceKey }
                .filter {
                    it.originalNetworkId == key.originalNetworkId && it.transportStreamId == key.transportStreamId
                }.associateWith { currentRatingProfile }
        val records =
            eventModelMapper.toProgramRecords(
                profile = transaction.discoveryProfile,
                events = transaction.events,
                semanticFactsByServiceKey = transaction.semanticFactsByServiceKey,
                malformedCaDescriptorCountByServiceKey = transaction.malformedCaDescriptorCountByServiceKey,
                ratingProfileByServiceKey = ratingProfiles,
            )
        publishLivePrograms(applyLatestVideoMetadata(records), transaction)
    }

    private fun rememberVideoMetadata(
        records: List<ProgramRecord>,
        info: PlaybackPipeline.VideoFormatInfo,
    ) {
        records.forEach { record ->
            latestVideoMetadataByProgramKey[ProgramVideoMetadataPolicy.key(record)] = info
        }
    }

    private fun applyLatestVideoMetadata(records: List<ProgramRecord>): List<ProgramRecord> =
        ProgramVideoMetadataPolicy.merge(records, latestVideoMetadataByProgramKey)

    @Suppress("ReturnCount")
    private fun publishLivePrograms(
        records: List<ProgramRecord>,
        snapshot: com.maleicacid.tvinput.aribsi.ProgramPublishSnapshot,
        onlyService: ServiceKey? = null,
    ) {
        if (programProviderDirty.getAndSet(false)) programPublishCoordinator.invalidateProviderState()
        val decision = currentServicePolicy()
        if (onlyService != null && !decision.registrationReady) return
        val excluded =
            currentService.takeIf {
                decision.state == com.maleicacid.tvinput.aribsi.ServicePolicyState.UNSUPPORTED ||
                    decision.state == com.maleicacid.tvinput.aribsi.ServicePolicyState.INVALID
            }
        val allowed =
            onlyService?.let { setOf(it) } ?: excluded?.let { key ->
                (records.map { it.serviceKey } + snapshot.updateWindows.map { it.serviceKey })
                    .filterNot { it == key }
                    .toSet()
            }
        val pfNotBroadcast = snapshot.semanticFactsByServiceKey.filterValues { it.eitPresentFollowing == false }.keys
        val result =
            programPublishCoordinator.publishWithUpdates(
                mode = ChannelScanController.PublishMode.LIVE_TUNE_REFRESH,
                allPrograms = records,
                updateWindows =
                    if (onlyService == null) {
                        snapshot.updateWindows.map(ProgramPublishCoordinator::EpgUpdateWindow)
                    } else {
                        emptyList()
                    },
                allowedServiceKeys = allowed,
                pfNotBroadcast = pfNotBroadcast,
            )
        if (result.failures.isNotEmpty()) {
            android.util.Log.w(com.maleicacid.tvinput.common.LogTags.TIS, "live Programs 更新失敗=${result.failures}")
        }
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

    @Synchronized
    override fun onRelease() {
        if (sessionExecutor.isShutdown) return
        releaseOnce.set(true)
        runCatching {
            runOnSessionExecutorBlocking(cleanup = true) { releaseOnSessionExecutor() }
            sessionExecutor.shutdown()
        }.onFailure { error ->
            // Managerのlive集合とexecutorを保持し、次の既存受付契機でも再試行する。
            android.util.Log.w(com.maleicacid.tvinput.common.LogTags.TIS, "live session解放を再試行まで保持します", error)
        }
    }

    internal fun retryReleaseIfPending() {
        if (releaseOnce.get()) onRelease()
    }

    private fun releaseOnSessionExecutor() {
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
            cleanup.release("tuner/CAS") { tunerController.release() }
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
            decision.state == com.maleicacid.tvinput.aribsi.ServicePolicyState.PENDING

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
            val request = PlaybackStartTransitions.request(current) ?: return
            val result = restart.result
            val next =
                PlaybackStartTransitions.afterRestartResult(
                    current,
                    request,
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
