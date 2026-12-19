package com.maleicacid.tvinput.tis

import android.content.Context
import android.os.Handler
import android.os.Looper
import android.util.Log
import com.maleicacid.tvinput.aribsi.AribSiEngine
import com.maleicacid.tvinput.common.LogTags
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.db.ChannelRecord
import com.maleicacid.tvinput.tis.ChannelScanController.ScanTerminalOutcome
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CopyOnWriteArraySet
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference

// 同じ状態・境界を扱う操作群を一つの所有者に保つ。
@Suppress("TooManyFunctions", "LargeClass")
object ChannelScanManager {
    private const val TUNER_RESOURCE_LOST = "TUNER_RESOURCE_LOST"
    private const val SCAN_GENERATION_EXHAUSTED = "SCAN_GENERATION_EXHAUSTED"
    private const val EXHAUSTED_SCAN_GENERATION = -1

    interface Listener {
        fun onScanStateChanged(snapshot: Snapshot)
    }

    enum class ReleaseStatus { NONE, PENDING, BLOCKED }

    data class Snapshot(
        val state: ScanState,
        val releaseStatus: ReleaseStatus,
    ) {
        internal fun canStartFrom(expectedState: ScanState = state): Boolean =
            state === expectedState && state !is ScanState.Running && releaseStatus != ReleaseStatus.BLOCKED
    }

    data class BackgroundMaintenanceStartDecision(
        val allowed: Boolean,
        val reason: String?,
    )

    data class BootEpgSyncStartDecision(
        val allowed: Boolean,
        val reason: String?,
    )

    data class LiveSessionPreemptDecision(
        val shouldCancel: Boolean,
        val deferBootEpgSync: Boolean,
        val diagnosticReason: String?,
    )

    private val executor: ExecutorService =
        Executors.newSingleThreadExecutor { runnable ->
            Thread(runnable, "maleicacid-channel-scan-manager").apply { isDaemon = true }
        }

    internal fun finishBootTargets(
        context: Context,
        targets: Set<ServiceKey>,
        result: ChannelScanController.ScanResult,
    ): Boolean {
        val outcome = result.terminal.outcome
        val reason =
            when {
                outcome == ScanTerminalOutcome.CANCELLED -> "BOOT_EPG_CANCELLED"
                outcome == ScanTerminalOutcome.RESOURCE_LOST -> TUNER_RESOURCE_LOST
                !result.coversEpgTargets(targets) -> "BOOT_EPG_INCOMPLETE_TARGET_SET"
                else -> null
            }
        if (reason == null) DirectBootGuard.clearPending(context) else DirectBootGuard.deferPending(context, reason)
        return reason == null
    }

    internal fun prepareEpgRefresh(work: () -> Unit) = executor.execute(work)

    internal class ActiveScanTask(
        val generation: Int,
        val purpose: ScanPurpose,
        val context: Context,
    ) {
        @Volatile var closing = false

        @Volatile var tunerReleaseBlocked = false
        val setupRequest = if (purpose == ScanPurpose.SETUP_SCAN) SetupScanRequest(generation) else null
        val cancelRequested = AtomicBoolean(false)
        val publicationLock = Any()

        fun requestCancel(): Boolean =
            synchronized(cancelRequested) {
                val scan = controller as? ChannelScanController
                if (scan != null) {
                    scan.requestCancelScan()
                } else {
                    cancelRequested.set(true)
                    true
                }
            }

        @Volatile var controller: AutoCloseable? = null

        @Volatile var engine: AutoCloseable? = null
    }

    // 呼出しごとの受付結果。taskなし・failureなしの拒否は走査状態として保持しない。
    private data class ScanAdmission(
        val task: ActiveScanTask?,
        val failure: ScanState.Failed? = null,
    )

    private val listeners = CopyOnWriteArrayList<Listener>()
    private val activeLiveSessions = CopyOnWriteArraySet<MaleicacidLiveSession>()
    private val latestLiveSectionFilterReturnNanos = AtomicReference<Long?>(null)
    private val activePlaybackPipelines = AtomicInteger(0)
    private val sessionCreationsInProgress = AtomicInteger(0)
    private val nextGeneration = AtomicInteger(0)
    private val activeTask = AtomicReference<ActiveScanTask?>(null)

    @Volatile private var state: ScanState = ScanState.Idle()

    fun currentState(): ScanState = state

    @Synchronized
    internal fun currentSnapshot(): Snapshot {
        val task = activeTask.get()
        val release =
            when {
                task?.tunerReleaseBlocked == true -> ReleaseStatus.BLOCKED
                task != null && state !is ScanState.Running -> ReleaseStatus.PENDING
                else -> ReleaseStatus.NONE
            }
        return Snapshot(state, release)
    }

    fun addListener(listener: Listener) {
        listeners += listener
        listener.onScanStateChanged(currentSnapshot())
    }

    fun removeListener(listener: Listener) {
        listeners -= listener
    }

    fun registerLiveSession(session: MaleicacidLiveSession) {
        activeLiveSessions += session
    }

    internal fun otherLiveSessions(session: MaleicacidLiveSession): List<MaleicacidLiveSession> =
        activeLiveSessions.filterNot { it === session }

    internal fun recordLiveSectionFilterReturn(returnedAtNanos: Long) {
        latestLiveSectionFilterReturnNanos.updateAndGet { previous ->
            if (previous == null || returnedAtNanos - previous > 0) returnedAtNanos else previous
        }
    }

    internal fun liveSectionFilterReturnedSince(attemptStartedAtNanos: Long): Boolean =
        latestLiveSectionFilterReturnNanos.get()?.let { it - attemptStartedAtNanos >= 0 } == true

    fun unregisterLiveSession(
        context: Context,
        session: MaleicacidLiveSession,
    ) {
        if (activeLiveSessions.remove(session) && activeLiveSessions.isEmpty()) {
            drainPendingBootEpgSyncIfIdle(context, "LIVE_SESSION_RELEASED")
        }
    }

    /** 新しいschedulerを設けず、既存のscan/live受付時に未完了の所有だけを再試行する。 */
    private fun retryPendingRelease() {
        val scanOwner = activeTask.get()
        executor.execute {
            activeLiveSessions.forEach { it.retryReleaseIfPending() }
            scanOwner
                ?.takeIf { it.closing && (!it.tunerReleaseBlocked || it.engine != null) }
                ?.let { finishScanIfCurrent(it.generation) }
        }
    }

    internal fun registerPlaybackPipeline() {
        activePlaybackPipelines.updateAndGet { Math.addExact(it, 1) }
    }

    internal fun unregisterPlaybackPipeline(context: Context?) {
        val remaining =
            activePlaybackPipelines.updateAndGet {
                check(it > 0) { "再生中pipelineの計数が不正です" }
                it - 1
            }
        if (remaining == 0 && context != null) drainPendingBootEpgSyncIfIdle(context, "PLAYBACK_PIPELINE_STOPPED")
    }

    fun beginLiveSessionCreation() {
        sessionCreationsInProgress.updateAndGet { Math.addExact(it, 1) }
        retryPendingRelease()
        preemptBootOrBackgroundScanForLiveSessionCreation()
    }

    fun finishLiveSessionCreation(context: Context) {
        while (true) {
            val current = sessionCreationsInProgress.get()
            if (current <= 0) return
            if (sessionCreationsInProgress.compareAndSet(current, current - 1)) {
                if (current - 1 == 0) drainPendingBootEpgSyncIfIdle(context, "LIVE_SESSION_CREATION_FINISHED")
                return
            }
        }
    }

    @Suppress("MaxLineLength")
    internal fun startIfIdle(
        context: Context,
        inputId: String,
        expectedState: ScanState? = null,
        onRejected: (ScanState.Failed?) -> Unit = {},
    ): SetupScanRequest? {
        val appContext = context.applicationContext
        val admission =
            synchronized(this) {
                val snapshot = currentSnapshot()
                if (!snapshot.canStartFrom(expectedState ?: snapshot.state)) {
                    ScanAdmission(null)
                } else {
                    retryPendingRelease()
                    beginScan(ScanPurpose.SETUP_SCAN, appContext)
                }
            }
        val task =
            admission.task ?: run {
                onRejected(admission.failure)
                return null
            }
        val generation = task.generation
        val scanAction =
            Runnable {
                val result =
                    runCatching {
                        prepareController(task, inputId)?.startInitialScan { progress -> updateSetupProgress(task, progress) }
                    }
                result
                    .onSuccess { scanResult ->
                        if (scanResult != null) {
                            setTerminalStateIfCurrent(generation, setupScanState(generation, scanResult))
                        }
                    }.onFailure { e ->
                        Log.w(LogTags.TIS, "チャンネル scan に失敗しました inputId=$inputId", e)
                        endScanWithoutResult(task, e)
                    }
                finishScanIfCurrent(generation)
            }
        executor.execute(scanAction)
        return task.setupRequest
    }

    internal fun setupScanState(
        generation: Int,
        result: ChannelScanController.ScanResult,
    ): ScanState {
        val purpose = ScanPurpose.SETUP_SCAN
        val terminal = result.terminal
        val rollback = terminal.rollbackFailure
        val normalCompletion =
            when (terminal.outcome) {
                ScanTerminalOutcome.COMPLETED -> ScanState.Completed(result, generation, purpose)
                ScanTerminalOutcome.CANCELLED -> ScanState.Cancelled(generation, purpose)
                else -> null
            }
        if (rollback == null && normalCompletion != null) return normalCompletion

        val reason =
            when (terminal.outcome) {
                ScanTerminalOutcome.RESOURCE_LOST -> TUNER_RESOURCE_LOST
                ScanTerminalOutcome.CANCELLED -> "設定スキャン中止"
                else -> terminal.detail
            }
        Log.w(
            LogTags.TIS,
            "setup scan failed generation=$generation outcome=${terminal.outcome} detail=$reason " +
                "scanned=${result.scanned} diagnostics=${result.diagnostics} " +
                "publicationFailures=${terminal.publicationFailures} rollbackFailure=$rollback",
        )
        val diagnostics = listOfNotNull(reason.takeIf { rollback != null }, terminal.failureDetail, rollback)
        return ScanState.Failed(
            if (rollback == null) reason else "新規登録の取り消しに失敗しました。",
            generation,
            purpose,
            terminal.publicationFailures,
            diagnostics.filter(String::isNotBlank),
        )
    }

    // 同じ入力に対する分岐・項目写像を保持し、処理分割による状態の受け渡しを増やさない。
    // 同じ入力と資源寿命を扱う手順を一続きに確認できる形に保つ。
    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("CyclomaticComplexMethod", "LongMethod", "MaxLineLength", "ReturnCount")
    fun startEpgRefreshIfIdle(
        context: Context,
        inputId: String,
        targetChannels: List<ChannelRecord>,
        periodic: Boolean,
        onFinished: ((generation: Int, needsReschedule: Boolean) -> Unit)? = null,
    ): Int? {
        retryPendingRelease()
        val purpose = if (periodic) ScanPurpose.PERIODIC_EPG_REFRESH else ScanPurpose.BOOT_EPG_SYNC
        val targetSnapshot = targetChannels.toList()
        val requiredServiceKeys = targetSnapshot.map { it.serviceKey }.toSet()
        val appContext = context.applicationContext

        fun deferBootRefresh(reason: String) {
            if (!periodic) markBootEpgSyncDeferred(appContext, reason)
        }

        fun startDecision(scanRunning: Boolean): BootEpgSyncStartDecision =
            bootEpgSyncStartDecision(
                activeLiveSessions.size,
                scanRunning,
                sessionCreationsInProgress.get() > 0,
                activePlaybackPipelines.get() > 0,
                periodic = periodic,
            )

        val precheck = startDecision(isScanRunning())
        if (!precheck.allowed) {
            deferBootRefresh(precheck.reason ?: "UNKNOWN")
            return null
        }
        val admission = beginScan(purpose, appContext)
        val task = admission.task
        if (task == null) {
            deferBootRefresh(admission.failure?.message ?: "SCAN_RUNNING")
            return null
        }
        val generation = task.generation
        if (!startDecision(scanRunning = false).allowed) {
            endScanWithoutResult(task)
            finishScanIfCurrent(generation)
            deferBootRefresh("LIVE_SESSION_STARTING_OR_ACTIVE")
            return null
        }
        executor.execute {
            if (!startDecision(scanRunning = false).allowed) {
                endScanWithoutResult(task)
                finishScanIfCurrent(generation)
                deferBootRefresh("LIVE_SESSION_STARTING_OR_ACTIVE")
                onFinished?.invoke(generation, true)
                return@execute
            }
            var shouldScheduleBackgroundMaintenance = false
            var needsReschedule = !periodic
            val result =
                runCatching {
                    prepareController(task, inputId)?.startBootEpgSync(targetSnapshot)
                }
            result
                .onSuccess { scanResult ->
                    if (scanResult == null) {
                        deferBootRefresh("BOOT_EPG_CANCELLED")
                    } else {
                        val terminalCancel =
                            scanResult.terminal.outcome == ScanTerminalOutcome.CANCELLED
                        val terminalResourceLost =
                            scanResult.terminal.outcome == ScanTerminalOutcome.RESOURCE_LOST
                        if (!periodic && finishBootTargets(appContext, requiredServiceKeys, scanResult)) {
                            shouldScheduleBackgroundMaintenance = true
                            needsReschedule = false
                        }
                        if (terminalCancel) {
                            setTerminalStateIfCurrent(generation, ScanState.Cancelled(generation, purpose))
                        } else if (terminalResourceLost) {
                            setTerminalStateIfCurrent(
                                generation,
                                ScanState.Failed(TUNER_RESOURCE_LOST, generation, purpose),
                            )
                        } else {
                            setTerminalStateIfCurrent(generation, ScanState.Completed(scanResult, generation, purpose))
                        }
                    }
                }.onFailure { e ->
                    if (!periodic) DirectBootGuard.markTunerUnavailable(appContext)
                    Log.w(LogTags.TIS, "EPG同期に失敗しました inputId=$inputId", e)
                    endScanWithoutResult(task, e)
                }
            if (!finishScanIfCurrent(generation)) {
                shouldScheduleBackgroundMaintenance = false
                if (!periodic) DirectBootGuard.markSkipped(appContext, "SCAN_RELEASE_PENDING")
            }
            onFinished?.invoke(generation, needsReschedule)
            if (shouldScheduleBackgroundMaintenance) {
                startBackgroundChannelMaintenanceIfIdle(appContext, inputId, source = "BOOT_EPG_SYNC_COMPLETED")
            }
        }
        return generation
    }

    // 同じ入力に対する分岐・項目写像を保持し、処理分割による状態の受け渡しを増やさない。
    // 同じ入力と資源寿命を扱う手順を一続きに確認できる形に保つ。
    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("CyclomaticComplexMethod", "LongMethod", "MaxLineLength", "ReturnCount")
    fun startBackgroundChannelMaintenanceIfIdle(
        context: Context,
        inputId: String,
        source: String = "MANUAL",
    ): Boolean {
        retryPendingRelease()
        val precheck =
            backgroundMaintenanceStartDecision(
                activeLiveSessions.size,
                isScanRunning(),
                sessionCreationsInProgress.get() > 0,
                activePlaybackPipelines.get() > 0,
            )
        if (!precheck.allowed) {
            markBackgroundMaintenanceSkipped(precheck.reason ?: "UNKNOWN", source)
            return false
        }
        val appContext = context.applicationContext
        val admission = beginScan(ScanPurpose.BACKGROUND_MAINTENANCE, appContext)
        val task = admission.task
        if (task == null) {
            markBackgroundMaintenanceSkipped(
                admission.failure?.message ?: "SCAN_RUNNING",
                source,
            )
            return false
        }
        val generation = task.generation
        if (activeLiveSessions.isNotEmpty() || sessionCreationsInProgress.get() > 0 || activePlaybackPipelines.get() > 0) {
            endScanWithoutResult(task)
            finishScanIfCurrent(generation)
            markBackgroundMaintenanceSkipped("LIVE_SESSION_STARTING_OR_ACTIVE", source)
            return false
        }
        executor.execute {
            if (activeLiveSessions.isNotEmpty() || sessionCreationsInProgress.get() > 0 || activePlaybackPipelines.get() > 0) {
                endScanWithoutResult(task)
                finishScanIfCurrent(generation)
                markBackgroundMaintenanceSkipped("LIVE_SESSION_STARTING_OR_ACTIVE", source)
                return@execute
            }
            val result =
                runCatching {
                    prepareController(task, inputId)?.startBackgroundChannelMaintenance()
                }
            result
                .onSuccess { scanResult ->
                    if (scanResult != null) {
                        if (
                            scanResult.terminal.outcome == ScanTerminalOutcome.CANCELLED
                        ) {
                            setTerminalStateIfCurrent(generation, ScanState.Cancelled(generation, ScanPurpose.BACKGROUND_MAINTENANCE))
                        } else if (scanResult.terminal.outcome == ScanTerminalOutcome.RESOURCE_LOST) {
                            setTerminalStateIfCurrent(
                                generation,
                                ScanState.Failed(TUNER_RESOURCE_LOST, generation, ScanPurpose.BACKGROUND_MAINTENANCE),
                            )
                        } else {
                            setTerminalStateIfCurrent(
                                generation,
                                ScanState.Completed(scanResult, generation, ScanPurpose.BACKGROUND_MAINTENANCE),
                            )
                        }
                    }
                }.onFailure { e ->
                    Log.w(LogTags.TIS, "background channel maintenance に失敗しました inputId=$inputId source=$source", e)
                    endScanWithoutResult(task, e)
                }
            finishScanIfCurrent(generation)
        }
        return true
    }

    // 終端通知と同じ排他区間で受付を確定する。解放待ちの所有は中止対象に含めない。
    @Synchronized
    @Suppress("ReturnCount")
    fun cancelIfCurrent(
        generation: Int,
        purpose: ScanPurpose,
    ): Boolean {
        if (state !is ScanState.Running) return false
        val task = activeTask.get() ?: return false
        if (task.generation != generation || task.purpose != purpose || task.closing) return false
        if (!task.requestCancel()) return false
        setState(ScanState.Cancelled(generation, purpose))
        return true
    }

    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("ReturnCount")
    private fun preemptBootOrBackgroundScanForLiveSessionCreation() {
        val task = activeTask.get()
        val decision = liveSessionPreemptDecision(task != null, task?.purpose)
        if (!decision.shouldCancel) return
        task ?: return
        if (task.cancelRequested.get()) return
        val cancelled = cancelIfCurrent(task.generation, task.purpose)
        if (cancelled && decision.deferBootEpgSync) {
            markBootEpgSyncDeferred(
                task.context,
                decision.diagnosticReason ?: "LIVE_SESSION_PREEMPTED_RUNNING_BOOT_EPG_SYNC",
            )
        }
    }

    internal fun liveSessionPreemptDecision(
        scanRunning: Boolean,
        purpose: ScanPurpose?,
    ): LiveSessionPreemptDecision {
        if (!scanRunning || purpose == null) {
            return LiveSessionPreemptDecision(
                shouldCancel = false,
                deferBootEpgSync = false,
                diagnosticReason = null,
            )
        }
        return when (purpose) {
            ScanPurpose.BOOT_EPG_SYNC -> {
                LiveSessionPreemptDecision(
                    shouldCancel = true,
                    deferBootEpgSync = true,
                    diagnosticReason = "LIVE_SESSION_PREEMPTED_RUNNING_BOOT_EPG_SYNC",
                )
            }

            ScanPurpose.PERIODIC_EPG_REFRESH -> {
                LiveSessionPreemptDecision(
                    shouldCancel = true,
                    deferBootEpgSync = false,
                    diagnosticReason = "LIVE_SESSION_PREEMPTED_PERIODIC_EPG_REFRESH",
                )
            }

            ScanPurpose.BACKGROUND_MAINTENANCE -> {
                LiveSessionPreemptDecision(
                    shouldCancel = true,
                    deferBootEpgSync = false,
                    diagnosticReason = "LIVE_SESSION_PREEMPTED_RUNNING_BACKGROUND_MAINTENANCE",
                )
            }

            ScanPurpose.SETUP_SCAN -> {
                LiveSessionPreemptDecision(shouldCancel = false, deferBootEpgSync = false, diagnosticReason = null)
            }
        }
    }

    private fun allocateScanGeneration(): Int? {
        while (true) {
            val current = nextGeneration.get()
            val next =
                runCatching { RuntimeIdentity.nextInt(current, "channel scan世代") }
                    .getOrNull()
                    ?: return null
            if (nextGeneration.compareAndSet(current, next)) return next
        }
    }

    @Synchronized
    @Suppress("ReturnCount")
    private fun beginScan(
        purpose: ScanPurpose,
        context: Context,
    ): ScanAdmission {
        if (activeTask.get() != null) return ScanAdmission(null)
        val generation = allocateScanGeneration()
        if (generation == null) {
            val failure = ScanState.Failed(SCAN_GENERATION_EXHAUSTED, EXHAUSTED_SCAN_GENERATION, purpose)
            setState(failure)
            return ScanAdmission(null, failure)
        }
        val task = ActiveScanTask(generation, purpose, context.applicationContext)
        if (!activeTask.compareAndSet(null, task)) return ScanAdmission(null)
        setState(ScanState.Running(System.currentTimeMillis(), generation, purpose))
        return ScanAdmission(task)
    }

    private fun isScanRunning(): Boolean = activeTask.get() != null

    private fun isCurrentGeneration(generation: Int): Boolean = activeTask.get()?.generation == generation

    // 確保した順に所有を記録し、中止後は次の資源を開かず共通の終了処理へ戻す。
    private fun prepareController(
        task: ActiveScanTask,
        inputId: String,
    ): ChannelScanController? {
        if (task.cancelRequested.get()) return null
        val engine = AribSiEngine(task.context)
        task.engine = engine
        val controller =
            if (task.cancelRequested.get()) {
                null
            } else {
                ChannelScanController(
                    task.context,
                    inputId,
                    engine,
                    task.purpose,
                    task.cancelRequested,
                    task.publicationLock,
                )
            }
        task.controller = controller
        return controller?.takeIf { activeTask.get() === task && !task.cancelRequested.get() }
    }

    // 中止済みならcancelIfCurrentが確定した状態を保つ。走査結果に含まれる登録取り消し失敗は別途通知する。
    @Synchronized
    private fun endScanWithoutResult(
        task: ActiveScanTask,
        failure: Throwable? = null,
    ) {
        if (activeTask.get() !== task || task.cancelRequested.get()) return
        val terminal =
            failure?.let {
                val detail = it.message?.takeUnless(String::isBlank) ?: it.javaClass.name
                ScanState.Failed(
                    "走査に失敗しました。",
                    task.generation,
                    task.purpose,
                    failureDiagnostics = listOf(detail),
                )
            }
        setState(terminal ?: ScanState.Idle(task.generation))
    }

    // 中止と進捗を同じ排他区間で判定し、終端を過去の進捗で上書きしない。
    @Synchronized
    private fun updateSetupProgress(
        task: ActiveScanTask,
        progress: SetupScanProgress,
    ) {
        val running = state as? ScanState.Running ?: return
        if (running.generation == task.generation && !task.cancelRequested.get()) {
            setState(running.copy(progress = progress))
        }
    }

    @Synchronized
    private fun setTerminalStateIfCurrent(
        generation: Int,
        terminalState: ScanState,
    ) {
        if (isCurrentGeneration(generation)) {
            setState(terminalState)
        }
    }

    private fun finishScanIfCurrent(generation: Int): Boolean {
        val task = activeTask.get()?.takeIf { it.generation == generation } ?: return true
        return finishScanRelease(task, activeTask) { error ->
            if (error is TunerOneShotCloseFailure && !task.tunerReleaseBlocked) {
                // 走査の終端理由と未解放の所有を維持し、次の走査を開始できないことだけを通知する。
                val terminal =
                    synchronized(this) {
                        task.tunerReleaseBlocked = true
                        notifyListeners()
                        state
                    }
                if (terminal is ScanState.Completed && terminal.publishedSetupFor(generation)) {
                    showSetupReleaseWarning(task.context)
                }
            }
            Log.w(
                LogTags.TIS,
                if (error is TunerOneShotCloseFailure) {
                    "scan Tuner解放のone-shot失敗 generation=$generation（同じSDKへの再試行は不可）"
                } else {
                    "scan解放の所有を再試行まで保持します generation=$generation"
                },
                error,
            )
        }
    }

    // 境界呼出しの失敗を漏らさず扱い、既存の診断・解放・失敗伝播へ渡す。
    @Suppress("TooGenericExceptionCaught")
    internal fun finishScanRelease(
        task: ActiveScanTask,
        owner: AtomicReference<ActiveScanTask?>,
        reportFailure: (Exception) -> Unit,
    ): Boolean {
        task.closing = true
        val released =
            try {
                closeController(task)
                !task.tunerReleaseBlocked
            } catch (error: Exception) {
                // semantic終端理由は維持する。未解放資源はtask.closingと所有参照で表す。
                reportFailure(error)
                false
            }
        val scanSlotFreed =
            synchronized(this) {
                val cleared = released && owner.compareAndSet(task, null) && owner === activeTask
                if (cleared) notifyListeners()
                cleared
            }
        if (scanSlotFreed) {
            drainPendingBootEpgSyncIfIdle(task.context, "SCAN_RELEASED")
        }
        return released
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    internal fun bootEpgSyncStartDecision(
        activeLiveSessionCount: Int,
        scanRunning: Boolean,
        sessionCreationInProgress: Boolean = false,
        playbackPipelineRunning: Boolean = false,
        periodic: Boolean = false,
    ): BootEpgSyncStartDecision {
        val liveBlocked = sessionCreationInProgress || (!periodic && activeLiveSessionCount > 0)
        return when {
            liveBlocked -> BootEpgSyncStartDecision(false, "LIVE_SESSION_STARTING_OR_ACTIVE")
            !periodic && playbackPipelineRunning -> BootEpgSyncStartDecision(false, "PLAYBACK_PIPELINE_RUNNING")
            scanRunning -> BootEpgSyncStartDecision(false, "SCAN_RUNNING")
            else -> BootEpgSyncStartDecision(true, null)
        }
    }

    private fun markBootEpgSyncDeferred(
        context: Context,
        reason: String,
    ) {
        DirectBootGuard.deferPending(context.applicationContext, reason)
        Log.i(
            LogTags.TIS,
            "boot EPG 同期を開始しません reason=$reason activeLiveSessions=" +
                "${activeLiveSessions.size} sessionCreationsInProgress=" +
                "${sessionCreationsInProgress.get()} scanRunning=${isScanRunning()}",
        )
    }

    // 再登録用のシステムサービスが失敗しても、解放や実行中のジョブ完了を妨げない。
    @Suppress("TooGenericExceptionCaught")
    private fun drainPendingBootEpgSyncIfIdle(
        context: Context,
        source: String,
    ) {
        val backgroundWorkBlocked =
            activeLiveSessions.isNotEmpty() ||
                sessionCreationsInProgress.get() > 0 ||
                activePlaybackPipelines.get() > 0 ||
                isScanRunning()
        if (backgroundWorkBlocked) {
            return
        }
        Log.i(LogTags.TIS, "pending boot EPG 同期ジョブを再登録します source=$source")
        try {
            BootEpgSyncScheduler.scheduleIfEligible(context.applicationContext, source)
        } catch (error: RuntimeException) {
            Log.w(LogTags.TIS, "boot EPG 同期ジョブの再登録に失敗しました source=$source", error)
        }
    }

    private fun markBackgroundMaintenanceSkipped(
        reason: String,
        source: String,
    ) {
        Log.i(
            LogTags.TIS,
            "background channel maintenance を開始しません source=$source reason=$reason " +
                "activeLiveSessions=${activeLiveSessions.size} sessionCreationsInProgress=" +
                "${sessionCreationsInProgress.get()} scanRunning=${isScanRunning()}",
        )
    }

    private fun closeController(task: ActiveScanTask) {
        SectionFilterPolicy.completeCleanup(
            {
                if (!task.tunerReleaseBlocked) {
                    task.controller?.close()
                    task.controller = null
                }
            },
            {
                task.engine?.close()
                task.engine = null
            },
        )
    }

    private fun setState(newState: ScanState) {
        if (newState is ScanState.Completed) {
            activeTask.get()?.setupRequest?.record(newState)
        }
        state = newState
        notifyListeners()
    }

    private val mainHandler by lazy { Handler(Looper.getMainLooper()) }

    // 呼び出し元は所有と走査状態を同期し、画面への配送は同じ排他区間の外で行う。
    private fun notifyListeners() {
        val recipients = listeners.toTypedArray()
        if (recipients.isEmpty()) return
        val snapshot = currentSnapshot()
        mainHandler.post {
            recipients.forEach { listener ->
                if (listener in listeners) runCatching { listener.onScanStateChanged(snapshot) }
            }
        }
    }

    internal fun backgroundMaintenanceStartDecision(
        activeLiveSessionCount: Int,
        scanRunning: Boolean,
        sessionCreationInProgress: Boolean = false,
        playbackPipelineRunning: Boolean = false,
    ): BackgroundMaintenanceStartDecision =
        when {
            activeLiveSessionCount > 0 || sessionCreationInProgress -> {
                BackgroundMaintenanceStartDecision(
                    false,
                    "LIVE_SESSION_STARTING_OR_ACTIVE",
                )
            }

            playbackPipelineRunning -> {
                BackgroundMaintenanceStartDecision(false, "PLAYBACK_PIPELINE_RUNNING")
            }

            scanRunning -> {
                BackgroundMaintenanceStartDecision(false, "SCAN_RUNNING")
            }

            else -> {
                BackgroundMaintenanceStartDecision(true, null)
            }
        }
}
