package com.maleicacid.tvinput.tis

import android.media.tv.TvTrackInfo
import android.os.Handler
import android.os.Looper
import android.util.Log
import com.maleicacid.tvinput.aribsi.NativeAribCaptionRenderer
import com.maleicacid.tvinput.common.CaptionTimestamp
import com.maleicacid.tvinput.common.LogTags
import java.util.PriorityQueue
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong

// PES受付順と表示の失効境界を同じ所有者に保つ。

/** ARIB字幕/文字スーパーのnative generation、表示時刻、RGBA overlayを直列化する。 */
@Suppress("LargeClass", "TooManyFunctions")
class AribCaptionController(
    private val overlayView: CaptionOverlayView,
    private val mediaClock: () -> PlaybackPipeline.MediaClockSnapshot?,
    private val overlayLayerId: String = "caption",
    private val allowNoPts: Boolean = false,
    private val broadcastDeadline: ((AribBroadcastClock.StatementTime, Long?) -> AribBroadcastClock.Deadline?)? = null,
    private val onDiagnostic: (CaptionDiagnostic) -> Unit = { diagnostic ->
        Log.w(LogTags.TIS, "ARIB字幕診断 $diagnostic")
    },
) : AutoCloseable {
    data class CaptionDiagnostic(
        val reason: Reason,
        val playbackGeneration: Long,
        val trackId: String?,
        val count: Int,
    ) {
        enum class Reason {
            NO_AUTHORITATIVE_PTS,
            PRESENTATION_QUEUE_OVERFLOW,
            PRESENTATION_HORIZON_EXCEEDED,
            BROADCAST_TIMED_PES_OVERFLOW,
            OWNER_SUBMISSION_FAILED,
        }
    }

    data class CaptionViewport(
        val overlayWidthPx: Int,
        val overlayHeightPx: Int,
        val contentLeftPx: Int,
        val contentTopPx: Int,
        val contentWidthPx: Int,
        val contentHeightPx: Int,
    )

    private sealed interface Boundary {
        val mediaTimeMillis: Long
        val frameToken: Long

        data class Clear(
            override val mediaTimeMillis: Long,
            override val frameToken: Long,
        ) : Boundary

        data class Display(
            override val mediaTimeMillis: Long,
            override val frameToken: Long,
            val frame: NativeAribCaptionRenderer.RenderedCaptionFrame,
            val viewport: CaptionViewport,
        ) : Boundary
    }

    private val executor =
        LifecycleSerialExecutor(
            "maleicacid-subtitle-$overlayLayerId",
            maxPendingDataTasks = CAPTION_MAX_PENDING_DATA_TASKS,
        )
    private val mainHandler = Handler(Looper.getMainLooper())
    private val released = AtomicBoolean(false)
    private val presentationEpoch = AtomicLong(0L)

    // UI clearと入力失効を分離する。受付番号はlock、失効下限は既存ownerが所有する。
    private val pesAdmissionLock = Any()

    // 適用待ちの選択も重複投入しないよう、同じ受付lockで最後の要求を保持する。
    private var requestedTrack: TunerController.TisTrack? = null
    private var pesAdmissionSequence = 0L
    private var minimumPesSequence = 0L
    private val boundaries =
        PriorityQueue(
            compareBy<Boundary> { it.mediaTimeMillis }
                .thenBy { it.frameToken }
                .thenBy { if (it is Boundary.Display) 0 else 1 },
        )
    private var enabled = false
    private var selectedTrack: TunerController.TisTrack? = null
    private var playbackGeneration: Long = -1L
    private var overlayWidth: Int = 0
    private var overlayHeight: Int = 0
    private var videoWidth: Int = 0
    private var videoHeight: Int = 0
    private var videoDisplayAspectRatio: Double? = null
    private var videoPathExpected = false
    private var viewport: CaptionViewport? = null
    private var renderer: NativeAribCaptionRenderer? = null
    private var scheduledRunnable: Runnable? = null
    private var nextFrameToken: Long = 0L
    private var displayedFrameToken: Long? = null
    private var noPtsRejectedCount: Int = 0
    private var invalidViewportCount: Int = 0
    private var pendingOverflowCount: Int = 0
    private val broadcastTimedPesScheduler =
        BroadcastTimedPesScheduler(
            resolveDeadline = { statementTime, expectedGeneration ->
                broadcastDeadline?.invoke(statementTime, expectedGeneration)
            },
            currentPlaybackGeneration = { playbackGeneration },
            currentTrackId = { selectedTrack?.id },
            dispatch = { action -> enqueue(action) },
            postDelayed = { runnable, delayMillis ->
                mainHandler.postDelayed(runnable, delayMillis)
            },
            removeCallbacks = { runnable -> mainHandler.removeCallbacks(runnable) },
            onDue = { trackId, pesData ->
                decodePesOnExecutor(trackId, pesData, CaptionTimestamp.NoPts, forceImmediate = true)
            },
            onDrop = { recordPendingOverflow(CaptionDiagnostic.Reason.BROADCAST_TIMED_PES_OVERFLOW) },
        )

    init {
        overlayView.setOnOverlaySizeChangedListener(overlayLayerId) { width, height ->
            enqueue { updateOverlaySize(width, height) }
        }
    }

    private fun <T> runBlocking(
        cleanup: Boolean = false,
        action: () -> T,
    ): T =
        try {
            executor.callControl(CAPTION_CONTROL_WAIT_MS, cleanup = cleanup) {
                check(cleanup || !released.get()) { "解放中のownerへ通常controlを実行できません" }
                action()
            }
        } catch (error: ControlResultUnknownException) {
            released.set(true)
            executor.executeCleanupControl {
                runCatching { close() }.onFailure {
                    Log.w(LogTags.TIS, "結果未確定controlの後片付けを再試行まで保持します", it)
                }
            }
            throw error
        }

    private fun enqueue(action: () -> Unit) {
        executor.executeCallback(isReleased = released::get, onFailure = ::handleSubmissionFailure, action = action)
    }

    private fun enqueueControl(action: () -> Unit) {
        executor.executeCallback(
            control = true,
            isReleased = released::get,
            onFailure = ::handleSubmissionFailure,
            action = action,
        )
    }

    private fun enqueuePes(action: () -> Unit) {
        synchronized(pesAdmissionLock) {
            val sequence = pesAdmissionSequence
            enqueue { if (sequence >= minimumPesSequence) action() }
        }
    }

    private fun enqueuePresentationChange(
        control: Boolean = true,
        change: () -> Boolean,
    ) {
        synchronized(pesAdmissionLock) {
            if (released.get()) return
            val sequence =
                try {
                    RuntimeIdentity.nextLong(pesAdmissionSequence, "caption PES admission")
                } catch (error: IllegalStateException) {
                    handleSubmissionFailure(error)
                    return
                }
            pesAdmissionSequence = sequence
            val action = {
                if (change()) {
                    // 古いdata側の世代切替が後から実行されても失効境界を戻さない。
                    minimumPesSequence = maxOf(minimumPesSequence, sequence)
                    restartPresentation()
                }
            }
            if (control) enqueueControl(action) else enqueue(action)
        }
    }

    // 診断失敗より解放失敗を優先して記録し、未完解放は同じownerで再試行するためuseへ変換しない。
    @Suppress("ConvertTryFinallyToUseCall")
    private fun handleSubmissionFailure(error: RuntimeException) {
        if (!released.compareAndSet(false, true)) return
        Log.w(LogTags.TIS, "caption owner投入失敗: 同じownerで解放します", error)
        executor.executeTerminalCleanup {
            runCatching {
                try {
                    onDiagnostic(
                        CaptionDiagnostic(
                            CaptionDiagnostic.Reason.OWNER_SUBMISSION_FAILED,
                            playbackGeneration,
                            selectedTrack?.id,
                            1,
                        ),
                    )
                } finally {
                    close()
                }
            }.onFailure { Log.w(LogTags.TIS, "投入失敗の後片付けを再試行まで保持します", it) }
        }
    }

    fun setEnabled(value: Boolean) =
        enqueuePresentationChange {
            if (enabled == value) return@enqueuePresentationChange false
            enabled = value
            true
        }

    fun selectTrack(track: TunerController.TisTrack?) {
        val subtitle = track?.takeIf { it.type == TvTrackInfo.TYPE_SUBTITLE }
        synchronized(pesAdmissionLock) {
            if (released.get()) return
            val sameParser = subtitle?.captionFactParser === requestedTrack?.captionFactParser
            if (sameParser && subtitle?.id == requestedTrack?.id) return
            requestedTrack = subtitle
            enqueuePresentationChange {
                selectedTrack = subtitle
                true
            }
        }
    }

    fun beginPlaybackGeneration(
        generation: Long,
        hasVideo: Boolean,
    ) = enqueuePresentationChange(control = false) {
        if (playbackGeneration == generation && videoPathExpected == hasVideo) return@enqueuePresentationChange false
        playbackGeneration = generation
        noPtsRejectedCount = 0
        videoPathExpected = hasVideo
        videoWidth = 0
        videoHeight = 0
        videoDisplayAspectRatio = null
        viewport = null
        if (!hasVideo) updateViewport()
        true
    }

    fun updateVideoGeometry(
        generation: Long,
        width: Int,
        height: Int,
        displayAspectRatio: Double? = null,
    ) = enqueue {
        val invalidVideoOutput =
            generation != playbackGeneration || !videoPathExpected || width <= 0 || height <= 0
        if (invalidVideoOutput) return@enqueue
        videoWidth = width
        videoHeight = height
        videoDisplayAspectRatio = displayAspectRatio?.takeIf { it.isFinite() && it > 0.0 }
        updateViewport()
    }

    fun onPlaybackClockChanged() = enqueue { armNextBoundary() }

    fun onBroadcastTimedPesData(
        trackId: String,
        pesData: ByteArray,
        statementTime: AribBroadcastClock.StatementTime,
    ) = enqueuePes {
        if (!allowNoPts || broadcastDeadline == null || selectedTrack?.id != trackId) return@enqueuePes
        broadcastTimedPesScheduler.submit(trackId, pesData, statementTime)
    }

    fun onBroadcastClockChanged() =
        enqueue {
            broadcastTimedPesScheduler.onClockChanged()
        }

    fun onPesData(
        trackId: String,
        pesData: ByteArray,
        timestamp: CaptionTimestamp,
    ) = enqueuePes {
        decodePesOnExecutor(trackId, pesData, timestamp, forceImmediate = false)
    }

    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("ReturnCount")
    private fun decodePesOnExecutor(
        trackId: String,
        pesData: ByteArray,
        timestamp: CaptionTimestamp,
        forceImmediate: Boolean,
    ) {
        val track = selectedTrack ?: return
        if (!shouldDrawCaption(enabled, track.id, trackId)) return
        if (!allowNoPts && timestamp == CaptionTimestamp.NoPts) {
            recordNoPtsRejected(trackId)
            return
        }
        val currentViewport = viewport ?: return
        val currentRenderer = renderer ?: return
        when (
            val decoded =
                runCatching { currentRenderer.decodePes(pesData, timestamp) }
                    .onFailure { error -> Log.w(LogTags.TIS, "ARIB字幕PES処理に失敗しました trackId=$trackId", error) }
                    .getOrNull() ?: return
        ) {
            NativeAribCaptionRenderer.DecodeResult.NoPtsRejected -> {
                recordNoPtsRejected(trackId)
            }

            NativeAribCaptionRenderer.DecodeResult.NoOutput -> {
                // 描画する字幕がない。
            }

            is NativeAribCaptionRenderer.DecodeResult.Rendered -> {
                val frame = if (forceImmediate) decoded.frame.copy(ptsMillis = null) else decoded.frame
                enqueueFrame(frame, currentViewport)
            }
        }
    }

    fun flushForSubtitleContinuityLoss(sourceId: String? = null) =
        enqueuePresentationChange { sourceId == null || shouldDrawCaption(true, selectedTrack?.id, sourceId) }

    private fun recordNoPtsRejected(trackId: String?) {
        noPtsRejectedCount++
        onDiagnostic(
            CaptionDiagnostic(
                reason = CaptionDiagnostic.Reason.NO_AUTHORITATIVE_PTS,
                playbackGeneration = playbackGeneration,
                trackId = trackId,
                count = noPtsRejectedCount,
            ),
        )
    }

    private fun updateOverlaySize(
        width: Int,
        height: Int,
    ) {
        if (width == overlayWidth && height == overlayHeight) return
        overlayWidth = width.coerceAtLeast(0)
        overlayHeight = height.coerceAtLeast(0)
        updateViewport()
    }

    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("ReturnCount")
    private fun updateViewport() {
        val next =
            if (!videoPathExpected && playbackGeneration >= 0L) {
                if (overlayWidth > 0 && overlayHeight > 0) {
                    CaptionViewport(overlayWidth, overlayHeight, 0, 0, overlayWidth, overlayHeight)
                } else {
                    null
                }
            } else {
                calculateViewport(
                    overlayWidth,
                    overlayHeight,
                    videoWidth,
                    videoHeight,
                    playbackGeneration,
                    videoDisplayAspectRatio,
                )
            }
        if (next == viewport) return
        cancelScheduledBoundary()
        displayedFrameToken = null
        postClear()
        viewport = next
        if (next == null) {
            invalidViewportCount++
            // 一時的な未確定viewportでdecoder continuityを破棄しない。
            return
        }
        val existing = renderer
        if (existing != null && !existing.setViewport(next.contentWidthPx, next.contentHeightPx)) {
            viewport = null
            invalidViewportCount++
            return
        }
        ensureRenderer()
        val currentFrame = renderCurrentFrame()
        if (currentFrame != null) {
            enqueueFrame(currentFrame, next)
        } else {
            armNextBoundary()
        }
    }

    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("ReturnCount")
    private fun renderCurrentFrame(): NativeAribCaptionRenderer.RenderedCaptionFrame? {
        if (!enabled || viewport == null) return null
        val clock = mediaClock() ?: return null
        return runCatching { renderer?.renderAt(currentMediaMillis(clock)) }
            .onFailure { error -> Log.w(LogTags.TIS, "字幕の現在画像を再描画できません", error) }
            .getOrNull()
    }

    private fun restartPresentation() {
        cancelScheduledBoundary()
        broadcastTimedPesScheduler.cancelAll()
        boundaries.clear()
        displayedFrameToken = null
        postClear()
        renderer?.flush()
        renderer?.close()
        renderer = null
        ensureRenderer()
    }

    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("ReturnCount")
    private fun ensureRenderer() {
        if (!enabled || renderer != null) return
        val track = selectedTrack ?: return
        val currentViewport = viewport ?: return
        val created =
            NativeAribCaptionRenderer(
                dataComponentId = track.dataComponentId ?: ARIB_PROFILE_A_COMPONENT_ID,
                superimpose = track.captionServiceKind == "superimpose",
                languageId = track.captionLanguageId ?: 1,
                factParser = track.captionFactParser,
            )
        if (!created.setViewport(currentViewport.contentWidthPx, currentViewport.contentHeightPx)) {
            created.close()
            invalidViewportCount++
            return
        }
        renderer = created
    }

    @Suppress("ReturnCount")
    private fun enqueueFrame(
        frame: NativeAribCaptionRenderer.RenderedCaptionFrame,
        currentViewport: CaptionViewport,
    ) {
        val pts = frame.ptsMillis
        if (pts == null) {
            if (!allowNoPts) {
                recordNoPtsRejected(selectedTrack?.id)
                return
            }
            displayImmediate(frame, currentViewport)
            return
        }
        val nowMediaMillis = mediaClock()?.let(::currentMediaMillis)
        nowMediaMillis?.let(::discardFramesOutsideHorizon)
        val timing =
            captionTimingWithinHorizon(
                pts = pts,
                durationMillis = frame.durationMillis,
                nowMediaMillis = nowMediaMillis,
            )
        if (timing == null) {
            recordPendingOverflow(CaptionDiagnostic.Reason.PRESENTATION_HORIZON_EXCEEDED)
            return
        }
        val clearAt = timing.clearAt
        val replacedTokens =
            boundaries
                .filterIsInstance<Boundary.Display>()
                .filter { it.mediaTimeMillis == pts }
                .mapTo(linkedSetOf()) { it.frameToken }
        val replaced = boundaries.filter { it.frameToken in replacedTokens }
        val remainingCount = boundaries.size - replaced.size
        val incomingCount = if (clearAt == null) 1 else 2
        val queuedBytes =
            boundaries
                .asSequence()
                .filterIsInstance<Boundary.Display>()
                .filterNot { it in replaced }
                .sumOf { boundary -> boundary.frame.images.sumOf { image -> image.rgba8888.size.toLong() } }
        val incomingBytes = frame.images.sumOf { image -> image.rgba8888.size.toLong() }
        if (
            incomingBytes > CAPTION_MAX_PENDING_BYTES ||
            remainingCount > CAPTION_MAX_BOUNDARIES - incomingCount ||
            queuedBytes > CAPTION_MAX_PENDING_BYTES - incomingBytes
        ) {
            recordPendingOverflow(CaptionDiagnostic.Reason.PRESENTATION_QUEUE_OVERFLOW)
            return
        }
        val token = allocateFrameToken()
        boundaries.removeAll(replaced.toSet())
        boundaries += Boundary.Display(pts, token, frame, currentViewport)
        clearAt?.let { boundaries += Boundary.Clear(it, token) }
        armNextBoundary()
    }

    private data class CaptionTiming(
        val clearAt: Long?,
    )

    private fun captionTimingWithinHorizon(
        pts: Long,
        durationMillis: Long?,
        nowMediaMillis: Long?,
    ): CaptionTiming? {
        val clearAt = durationMillis?.let { duration -> pts.checkedAdd(duration) }
        val clearBoundaryInvalid = durationMillis != null && clearAt == null
        val outsideHorizon =
            nowMediaMillis?.let { now ->
                listOfNotNull(pts, clearAt).any { boundary ->
                    val delta = runCatching { Math.subtractExact(boundary, now) }.getOrNull()
                    delta == null || delta > CAPTION_MAX_FUTURE_HORIZON_MS
                }
            } ?: false
        return if (clearBoundaryInvalid || outsideHorizon) null else CaptionTiming(clearAt)
    }

    private fun discardFramesOutsideHorizon(nowMediaMillis: Long) {
        val expiredTokens =
            boundaries
                .filterIsInstance<Boundary.Display>()
                .filter { boundary ->
                    captionTimingWithinHorizon(
                        pts = boundary.mediaTimeMillis,
                        durationMillis = boundary.frame.durationMillis,
                        nowMediaMillis = nowMediaMillis,
                    ) == null
                }.mapTo(linkedSetOf()) { it.frameToken }
        boundaries.removeAll { it.frameToken in expiredTokens }
        repeat(expiredTokens.size) { recordPendingOverflow(CaptionDiagnostic.Reason.PRESENTATION_HORIZON_EXCEEDED) }
    }

    private fun allocateFrameToken(): Long {
        val live =
            boundaries
                .mapTo(linkedSetOf()) { it.frameToken }
                .apply { displayedFrameToken?.let(::add) }
        val next =
            RuntimeIdentity.nextReusablePositiveLong(
                current = nextFrameToken,
                live = live,
                label = "字幕frame token",
            )
        nextFrameToken = next
        return next
    }

    private fun nextPresentationEpoch(): Long {
        while (true) {
            val current = presentationEpoch.get()
            check(current != EXHAUSTED_PRESENTATION_EPOCH) { "字幕presentation epochは既に枯渇しています" }
            val next =
                try {
                    RuntimeIdentity.nextLong(current, "字幕presentation epoch")
                } catch (error: IllegalStateException) {
                    presentationEpoch.compareAndSet(current, EXHAUSTED_PRESENTATION_EPOCH)
                    throw error
                }
            if (presentationEpoch.compareAndSet(current, next)) return next
        }
    }

    private fun recordPendingOverflow(reason: CaptionDiagnostic.Reason) {
        pendingOverflowCount++
        onDiagnostic(
            CaptionDiagnostic(
                reason = reason,
                playbackGeneration = playbackGeneration,
                trackId = selectedTrack?.id,
                count = pendingOverflowCount,
            ),
        )
    }

    private fun displayImmediate(
        frame: NativeAribCaptionRenderer.RenderedCaptionFrame,
        currentViewport: CaptionViewport,
    ) {
        cancelScheduledBoundary()
        boundaries.clear()
        val token = allocateFrameToken()
        displayedFrameToken = token
        postFrame(frame, currentViewport)
        frame.durationMillis?.let { duration ->
            val epochAtArm = presentationEpoch.get()
            val runnable =
                Runnable {
                    enqueue {
                        if (epochAtArm != presentationEpoch.get() || displayedFrameToken != token) return@enqueue
                        scheduledRunnable = null
                        displayedFrameToken = null
                        postClear()
                    }
                }
            scheduledRunnable = runnable
            mainHandler.postDelayed(runnable, duration.coerceAtLeast(0L))
        }
    }

    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("ReturnCount")
    private fun armNextBoundary() {
        cancelScheduledBoundary()
        while (true) {
            if (boundaries.isEmpty()) return
            val snapshot = mediaClock() ?: return
            val nowMediaMillis = currentMediaMillis(snapshot)
            discardFramesOutsideHorizon(nowMediaMillis)
            val boundary = boundaries.peek() ?: return
            val remainingMediaMillis = boundary.mediaTimeMillis - nowMediaMillis
            if (remainingMediaMillis <= 0L) {
                boundaries.poll()
                applyBoundary(boundary)
                continue
            }
            if (snapshot.clockRate <= 0.0f) return
            val delayMillis =
                kotlin.math
                    .ceil(remainingMediaMillis / snapshot.clockRate.toDouble())
                    .toLong()
                    .coerceAtLeast(1L)
            val epochAtArm = presentationEpoch.get()
            val runnable =
                Runnable {
                    enqueue {
                        if (epochAtArm != presentationEpoch.get()) return@enqueue
                        scheduledRunnable = null
                        armNextBoundary()
                    }
                }
            scheduledRunnable = runnable
            mainHandler.postDelayed(runnable, delayMillis)
            return
        }
    }

    private fun applyBoundary(boundary: Boundary) {
        when (boundary) {
            is Boundary.Clear -> {
                if (displayedFrameToken == boundary.frameToken) {
                    displayedFrameToken = null
                    postClear()
                }
            }

            is Boundary.Display -> {
                val currentViewport = viewport ?: return
                if (boundary.viewport != currentViewport) {
                    renderCurrentFrame()?.let { enqueueFrame(it, currentViewport) }
                    return
                }
                displayedFrameToken = boundary.frameToken
                postFrame(boundary.frame, currentViewport)
            }
        }
    }

    private fun postFrame(
        frame: NativeAribCaptionRenderer.RenderedCaptionFrame,
        frameViewport: CaptionViewport,
    ) {
        val epoch = presentationEpoch.get()
        if (epoch == EXHAUSTED_PRESENTATION_EPOCH) return
        mainHandler.post {
            if (presentationEpoch.get() != epoch) return@post
            if (frame.images.isEmpty()) {
                overlayView.clearCaptionLayer(overlayLayerId)
            } else if (!overlayView.showCaptionFrame(
                    overlayLayerId,
                    frame.images,
                    frameViewport.contentLeftPx,
                    frameViewport.contentTopPx,
                )
            ) {
                overlayView.clearCaptionLayer(overlayLayerId)
            }
        }
    }

    private fun cancelScheduledBoundary() {
        scheduledRunnable?.let(mainHandler::removeCallbacks)
        scheduledRunnable = null
    }

    private fun postClear() {
        val epoch = nextPresentationEpoch()
        mainHandler.post { if (presentationEpoch.get() == epoch) overlayView.clearCaptionLayer(overlayLayerId) }
    }

    override fun close() {
        if (executor.isShutdown) return
        released.set(true)
        runBlocking(cleanup = true) {
            completeTerminalCleanup(
                presentationEpoch,
                cleanup = {
                    SectionFilterPolicy.completeCleanup(
                        { renderer?.flush() },
                        {
                            renderer?.close()
                            renderer = null
                        },
                    )
                },
                clear = {
                    SectionFilterPolicy.completeCleanup(
                        { cancelScheduledBoundary() },
                        { broadcastTimedPesScheduler.cancelAll() },
                        { boundaries.clear() },
                        {
                            check(mainHandler.post { overlayView.clearCaptionLayer(overlayLayerId) }) {
                                "字幕表示消去を配送できません"
                            }
                        },
                    )
                },
                shutdown = { executor.shutdownNow() },
            )
        }
    }

    companion object {
        /** terminal fenceは世代を発行せず、解放成功後だけ同じownerを停止する。 */
        internal fun completeTerminalCleanup(
            presentationEpoch: AtomicLong,
            cleanup: () -> Unit,
            clear: () -> Unit,
            shutdown: () -> Unit,
        ) {
            presentationEpoch.set(EXHAUSTED_PRESENTATION_EPOCH)
            SectionFilterPolicy.completeCleanup(clear, cleanup)
            shutdown()
        }

        private const val EXHAUSTED_PRESENTATION_EPOCH = -1L
        private const val ARIB_PROFILE_A_COMPONENT_ID = 0x0008
        private const val CAPTION_CONTROL_WAIT_MS = 2_000L
        private const val CAPTION_MAX_PENDING_DATA_TASKS = 64
        private const val CAPTION_MAX_BOUNDARIES = 64
        private const val CAPTION_MAX_PENDING_BYTES = 8L * 1024L * 1024L
        private const val CAPTION_MAX_FUTURE_HORIZON_MS = 60_000L

        internal fun shouldDrawCaption(
            enabled: Boolean,
            selectedTrackId: String?,
            incomingTrackId: String,
        ): Boolean = enabled && selectedTrackId?.substringBeforeLast(":lang") == incomingTrackId

        // 独立した既存入力を明示し、引数数だけを理由に別の状態保持型を導入しない。
        @Suppress("LongParameterList")
        fun calculateViewport(
            overlayWidth: Int,
            overlayHeight: Int,
            videoWidth: Int,
            videoHeight: Int,
            generation: Long,
            displayAspectRatio: Double? = null,
        ): CaptionViewport? {
            val invalidViewportInput =
                overlayWidth <= 0 || overlayHeight <= 0 || videoWidth <= 0 || videoHeight <= 0 || generation < 0L
            if (invalidViewportInput) return null
            val overlayAspect = overlayWidth.toDouble() / overlayHeight.toDouble()
            val videoAspect =
                displayAspectRatio?.takeIf { it.isFinite() && it > 0.0 }
                    ?: (videoWidth.toDouble() / videoHeight.toDouble())
            return if (overlayAspect > videoAspect) {
                val contentWidth = (overlayHeight * videoAspect).toInt().coerceAtLeast(1)
                CaptionViewport(
                    overlayWidth,
                    overlayHeight,
                    (overlayWidth - contentWidth) / 2,
                    0,
                    contentWidth,
                    overlayHeight,
                )
            } else {
                val contentHeight = (overlayWidth / videoAspect).toInt().coerceAtLeast(1)
                CaptionViewport(
                    overlayWidth,
                    overlayHeight,
                    0,
                    (overlayHeight - contentHeight) / 2,
                    overlayWidth,
                    contentHeight,
                )
            }
        }

        // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
        @Suppress("MagicNumber")
        fun currentMediaMillis(snapshot: PlaybackPipeline.MediaClockSnapshot): Long {
            val elapsedNanos = (System.nanoTime() - snapshot.nanoTime).coerceAtLeast(0L)
            return snapshot.mediaTimeUs / 1_000L +
                ((elapsedNanos / 1_000_000.0) * snapshot.clockRate.toDouble()).toLong()
        }

        private fun Long.checkedAdd(other: Long): Long? = runCatching { Math.addExact(this, other) }.getOrNull()
    }
}
