package com.maleicacid.tvinput.tis

import android.content.Context
import android.util.Log
import com.maleicacid.tvinput.aribsi.AribSiEngine
import com.maleicacid.tvinput.common.LogTags
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.db.ChannelRecord
import java.util.concurrent.Callable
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
    private const val PARALLEL_EPG_WORKERS = 2

    interface Listener {
        fun onScanStateChanged(state: ScanState)
    }

    data class BackgroundMaintenanceStartDecision(
        val allowed: Boolean,
        val reason: String?,
    )

    private val executor: ExecutorService =
        Executors.newSingleThreadExecutor { runnable ->
            Thread(runnable, "maleicacid-channel-scan-manager").apply { isDaemon = true }
        }

    private val epgExecutor: ExecutorService =
        Executors.newFixedThreadPool(PARALLEL_EPG_WORKERS) { runnable ->
            Thread(runnable, "maleicacid-epg-collector").apply { isDaemon = true }
        }

    // Manager executorからのみアクセスする。実機のFrontend構成は保持しない。
    private val serialNextEpgRefresh = mutableSetOf<ScanPurpose>()

    internal fun finishBootTargets(
        context: Context,
        targets: Set<ServiceKey>,
        result: ChannelScanController.ScanResult,
    ): Boolean {
        val outcome = result.terminal.outcome
        val reason =
            when {
                outcome == ChannelScanController.ScanTerminalOutcome.CANCELLED -> "BOOT_EPG_CANCELLED"
                outcome == ChannelScanController.ScanTerminalOutcome.RESOURCE_LOST -> TUNER_RESOURCE_LOST
                outcome == ChannelScanController.ScanTerminalOutcome.INTERNAL_FAILURE -> "BOOT_EPG_COLLECTION_FAILED"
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
        val cancelRequested = AtomicBoolean(false)
        val publicationLock = Any()

        fun requestCancel(): Boolean =
            synchronized(cancelRequested) {
                when (val owner = controller) {
                    is ChannelScanController -> {
                        owner.requestCancelScan()
                    }

                    is EpgScan -> {
                        owner.cancel()
                    }

                    else -> {
                        cancelRequested.set(true)
                        true
                    }
                }
            }

        @Volatile var controller: AutoCloseable? = null

        @Volatile var engine: AutoCloseable? = null
    }

    private class EpgScan(
        private val owner: ActiveScanTask,
        private val inputId: String,
        private val targets: ChannelScanController.EpgTargets,
        workerCount: Int,
    ) : AutoCloseable {
        private val workers = List(workerCount) { ActiveScanTask(owner.generation, owner.purpose, owner.context) }
        private var finished = false

        fun cancel(): Boolean =
            synchronized(owner.cancelRequested) {
                if (finished) return@synchronized false
                owner.cancelRequested.set(true)
                workers.forEach { it.requestCancel() }
                true
            }

        fun run(): ChannelScanController.ScanResult {
            val results = epgExecutor.invokeAll(workers.map { worker -> Callable { collect(worker) } }).map { it.get() }
            return synchronized(owner.cancelRequested) {
                finished = true
                val terminal =
                    when {
                        owner.cancelRequested.get() -> {
                            ChannelScanController.ScanTerminal(ChannelScanController.ScanTerminalOutcome.CANCELLED)
                        }

                        else -> {
                            val completed = ChannelScanController.ScanTerminalOutcome.COMPLETED
                            val resourceLost = ChannelScanController.ScanTerminalOutcome.RESOURCE_LOST
                            val unavailable = ChannelScanController.ScanTerminalOutcome.TUNE_REJECTED
                            results.firstOrNull { it.terminal.outcome == resourceLost }?.terminal
                                ?: results.firstOrNull { it.terminal.outcome == unavailable }?.terminal
                                ?: results.firstOrNull { it.terminal.outcome != completed }?.terminal
                                ?: ChannelScanController.ScanTerminal(completed)
                        }
                    }
                ChannelScanController.ScanResult(
                    scanned = results.sumOf { it.scanned },
                    published = results.sumOf { it.published },
                    diagnostics = results.flatMap { it.diagnostics },
                    successfulCandidates = results.sumOf { it.successfulCandidates },
                    terminal = terminal,
                    committedServiceKeys =
                        results.flatMapTo(linkedSetOf()) { it.committedServiceKeys } +
                            targets.coveredOtherServices,
                    servicesWithoutRequestedEit = results.flatMapTo(linkedSetOf()) { it.servicesWithoutRequestedEit },
                )
            }
        }

        @Suppress("TooGenericExceptionCaught")
        private fun collect(worker: ActiveScanTask): ChannelScanController.ScanResult =
            try {
                if (worker.cancelRequested.get()) {
                    ChannelScanController.ScanResult(0, 0, emptyList())
                } else {
                    val engine = AribSiEngine(worker.context)
                    worker.engine = engine
                    val controller =
                        ChannelScanController(
                            worker.context,
                            inputId,
                            engine,
                            worker.purpose,
                            worker.cancelRequested,
                            worker.publicationLock,
                        )
                    worker.controller = controller
                    controller.startBootEpgSync(targets)
                }
            } catch (error: Exception) {
                Log.w(LogTags.TIS, "EPG収集中に失敗しました inputId=$inputId generation=${owner.generation}", error)
                ChannelScanController.ScanResult(
                    0,
                    0,
                    emptyList(),
                    terminal =
                        ChannelScanController.ScanTerminal(
                            ChannelScanController.ScanTerminalOutcome.INTERNAL_FAILURE,
                            error.message.orEmpty(),
                        ),
                )
            } finally {
                runCatching { closeController(worker) }.onFailure { error ->
                    Log.w(LogTags.TIS, "EPG収集の解放を再試行します generation=${owner.generation}", error)
                }
            }

        override fun close() {
            SectionFilterPolicy.completeCleanup(*workers.map { worker -> { closeController(worker) } }.toTypedArray())
        }
    }

    // 呼出しごとの受付結果。taskなし・failureなしは既存scanによる拒否であり、状態として保持しない。
    private data class ScanAdmission(
        val task: ActiveScanTask?,
        val failure: ScanState.Failed? = null,
    )

    private val listeners = CopyOnWriteArrayList<Listener>()
    private val activeLiveSessions = CopyOnWriteArraySet<MaleicacidLiveSession>()
    private val activePlaybackPipelines = AtomicInteger(0)
    private val sessionCreationsInProgress = AtomicInteger(0)
    private val nextGeneration = AtomicInteger(0)
    private val activeTask = AtomicReference<ActiveScanTask?>(null)

    @Volatile private var state: ScanState = ScanState.Idle

    fun currentState(): ScanState = state

    fun addListener(listener: Listener) {
        listeners += listener
        listener.onScanStateChanged(state)
    }

    fun removeListener(listener: Listener) {
        listeners -= listener
    }

    fun registerLiveSession(session: MaleicacidLiveSession) {
        activeLiveSessions += session
    }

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
        executor.execute {
            activeLiveSessions.forEach { it.retryReleaseIfPending() }
            activeTask.get()?.takeIf { it.closing }?.let { finishScanIfCurrent(it.generation) }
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
        retryPendingRelease()
        sessionCreationsInProgress.updateAndGet { Math.addExact(it, 1) }
        preemptBackgroundMaintenanceForLiveSessionCreation()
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

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    // setup terminalのtyped分岐は同一scan ownerで完結させ、状態写像だけを別ownerへ分散しない。
    @Suppress("LongMethod", "MaxLineLength", "ReturnCount", "CyclomaticComplexMethod")
    fun startIfIdle(
        context: Context,
        inputId: String,
        onRejected: (ScanState.Failed?) -> Unit = {},
    ): Int? {
        retryPendingRelease()
        val appContext = context.applicationContext
        val admission = beginScan(ScanPurpose.SETUP_SCAN, appContext)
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
                        val createdEngine = AribSiEngine(appContext)
                        task.engine = createdEngine
                        val createdController =
                            ChannelScanController(
                                appContext,
                                inputId,
                                createdEngine,
                                task.purpose,
                                task.cancelRequested,
                                task.publicationLock,
                            )
                        task.controller = createdController
                        if (!isCurrentGeneration(generation)) return@runCatching null
                        if (isCancelledGeneration(generation)) createdController.cancelScan()
                        createdController.startInitialScan()
                    }
                result
                    .onSuccess { scanResult ->
                        if (scanResult != null) {
                            when {
                                scanResult.terminal.outcome == ChannelScanController.ScanTerminalOutcome.CANCELLED -> {
                                    setTerminalStateIfCurrent(generation, ScanState.Cancelled(generation, ScanPurpose.SETUP_SCAN))
                                }

                                scanResult.terminal.outcome == ChannelScanController.ScanTerminalOutcome.RESOURCE_LOST -> {
                                    setTerminalStateIfCurrent(
                                        generation,
                                        ScanState.Failed(
                                            TUNER_RESOURCE_LOST,
                                            generation,
                                            ScanPurpose.SETUP_SCAN,
                                        ),
                                    )
                                }

                                scanResult.terminal.outcome == ChannelScanController.ScanTerminalOutcome.TUNE_REJECTED ||
                                    scanResult.terminal.outcome == ChannelScanController.ScanTerminalOutcome.INTERNAL_FAILURE -> {
                                    Log.w(
                                        LogTags.TIS,
                                        "setup scan failed generation=$generation outcome=${scanResult.terminal.outcome} " +
                                            "detail=${scanResult.terminal.detail} scanned=${scanResult.scanned} " +
                                            "diagnostics=${scanResult.diagnostics}",
                                    )
                                    setTerminalStateIfCurrent(
                                        generation,
                                        ScanState.Failed(scanResult.terminal.detail, generation, ScanPurpose.SETUP_SCAN),
                                    )
                                }

                                else -> {
                                    setTerminalStateIfCurrent(
                                        generation,
                                        ScanState.Completed(
                                            scanResult,
                                            generation,
                                            ScanPurpose.SETUP_SCAN,
                                        ),
                                    )
                                }
                            }
                        }
                    }.onFailure { e ->
                        Log.w(LogTags.TIS, "チャンネル scan に失敗しました inputId=$inputId", e)
                        if (isCancelledGeneration(generation)) {
                            setTerminalStateIfCurrent(generation, ScanState.Cancelled(generation, ScanPurpose.SETUP_SCAN))
                        } else {
                            setTerminalStateIfCurrent(
                                generation,
                                ScanState.Failed(e.message ?: "不明な例外", generation, ScanPurpose.SETUP_SCAN),
                            )
                        }
                    }
                finishScanIfCurrent(generation)
                drainPendingBootEpgSyncIfIdle(appContext, "SCAN_FINISHED")
            }
        executor.execute(scanAction)
        return generation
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

        val admission = beginScan(purpose, appContext)
        val task = admission.task
        if (task == null) {
            deferBootRefresh(admission.failure?.message ?: "SCAN_RUNNING")
            return null
        }
        val generation = task.generation
        executor.execute {
            var shouldScheduleBackgroundMaintenance = false
            var needsReschedule = !periodic
            val result =
                runCatching {
                    val targets = ChannelScanController.EpgTargets(targetSnapshot)
                    val serial = serialNextEpgRefresh.remove(purpose)
                    val maxWorkers = if (serial) 1 else PARALLEL_EPG_WORKERS
                    val workerCount = minOf(maxWorkers, targets.candidateCount)
                    val scan = EpgScan(task, inputId, targets, workerCount)
                    task.controller = scan
                    if (task.cancelRequested.get()) scan.cancel()
                    val scanResult = scan.run()
                    val outcome = scanResult.terminal.outcome
                    if (workerCount > 1 &&
                        (
                            outcome == ChannelScanController.ScanTerminalOutcome.RESOURCE_LOST ||
                                outcome == ChannelScanController.ScanTerminalOutcome.TUNE_REJECTED
                        )
                    ) {
                        serialNextEpgRefresh.add(purpose)
                    }
                    scanResult
                }
            result
                .onSuccess { scanResult ->
                    val terminalCancel =
                        scanResult.terminal.outcome == ChannelScanController.ScanTerminalOutcome.CANCELLED
                    val terminalResourceLost =
                        scanResult.terminal.outcome == ChannelScanController.ScanTerminalOutcome.RESOURCE_LOST
                    if (!periodic) {
                        shouldScheduleBackgroundMaintenance = finishBootTargets(appContext, requiredServiceKeys, scanResult)
                        needsReschedule = !shouldScheduleBackgroundMaintenance
                    }
                    if (terminalCancel) {
                        setTerminalStateIfCurrent(generation, ScanState.Cancelled(generation, purpose))
                    } else if (terminalResourceLost) {
                        setTerminalStateIfCurrent(
                            generation,
                            ScanState.Failed(TUNER_RESOURCE_LOST, generation, purpose),
                        )
                    } else if (scanResult.terminal.outcome != ChannelScanController.ScanTerminalOutcome.COMPLETED) {
                        setTerminalStateIfCurrent(generation, ScanState.Failed(scanResult.terminal.detail, generation, purpose))
                    } else {
                        setTerminalStateIfCurrent(generation, ScanState.Completed(scanResult, generation, purpose))
                    }
                }.onFailure { e ->
                    if (!periodic) DirectBootGuard.markTunerUnavailable(appContext)
                    Log.w(LogTags.TIS, "EPG同期に失敗しました inputId=$inputId", e)
                    if (isCancelledGeneration(generation)) {
                        setTerminalStateIfCurrent(generation, ScanState.Cancelled(generation, purpose))
                    } else {
                        setTerminalStateIfCurrent(generation, ScanState.Failed(e.message ?: "不明な例外", generation, purpose))
                    }
                }
            if (!finishScanIfCurrent(generation)) {
                needsReschedule = true
                shouldScheduleBackgroundMaintenance = false
                deferBootRefresh("SCAN_RELEASE_PENDING")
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
            setTerminalStateIfCurrent(generation, ScanState.Idle)
            finishScanIfCurrent(generation)
            markBackgroundMaintenanceSkipped("LIVE_SESSION_STARTING_OR_ACTIVE", source)
            return false
        }
        executor.execute {
            if (activeLiveSessions.isNotEmpty() || sessionCreationsInProgress.get() > 0 || activePlaybackPipelines.get() > 0) {
                setTerminalStateIfCurrent(generation, ScanState.Idle)
                finishScanIfCurrent(generation)
                markBackgroundMaintenanceSkipped("LIVE_SESSION_STARTING_OR_ACTIVE", source)
                return@execute
            }
            val result =
                runCatching {
                    val createdEngine = AribSiEngine(appContext)
                    task.engine = createdEngine
                    val createdController =
                        ChannelScanController(
                            appContext,
                            inputId,
                            createdEngine,
                            task.purpose,
                            task.cancelRequested,
                            task.publicationLock,
                        )
                    task.controller = createdController
                    if (!isCurrentGeneration(generation)) return@runCatching null
                    if (isCancelledGeneration(generation)) createdController.cancelScan()
                    createdController.startBackgroundChannelMaintenance()
                }
            result
                .onSuccess { scanResult ->
                    if (scanResult != null) {
                        if (
                            scanResult.terminal.outcome == ChannelScanController.ScanTerminalOutcome.CANCELLED
                        ) {
                            setTerminalStateIfCurrent(generation, ScanState.Cancelled(generation, ScanPurpose.BACKGROUND_MAINTENANCE))
                        } else if (scanResult.terminal.outcome == ChannelScanController.ScanTerminalOutcome.RESOURCE_LOST) {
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
                    if (isCancelledGeneration(generation)) {
                        setTerminalStateIfCurrent(generation, ScanState.Cancelled(generation, ScanPurpose.BACKGROUND_MAINTENANCE))
                    } else {
                        setTerminalStateIfCurrent(
                            generation,
                            ScanState.Failed(e.message ?: "不明な例外", generation, ScanPurpose.BACKGROUND_MAINTENANCE),
                        )
                    }
                }
            finishScanIfCurrent(generation)
            drainPendingBootEpgSyncIfIdle(appContext, "BACKGROUND_MAINTENANCE_FINISHED")
        }
        return true
    }

    fun cancel() {
        val task = activeTask.get() ?: return
        if (!task.requestCancel()) return
        setTerminalStateIfCurrent(
            task.generation,
            ScanState.Cancelled(task.generation, task.purpose),
        )
    }

    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("ReturnCount")
    fun cancelIfCurrent(
        generation: Int,
        purpose: ScanPurpose,
    ): Boolean {
        val task = activeTask.get() ?: return false
        if (task.generation != generation || task.purpose != purpose) return false
        if (!task.requestCancel()) return false
        setTerminalStateIfCurrent(generation, ScanState.Cancelled(generation, purpose))
        return true
    }

    private fun preemptBackgroundMaintenanceForLiveSessionCreation() {
        val task = activeTask.get()?.takeIf { it.purpose == ScanPurpose.BACKGROUND_MAINTENANCE } ?: return
        if (!task.requestCancel()) return
        setTerminalStateIfCurrent(task.generation, ScanState.Cancelled(task.generation, task.purpose))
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

    private fun isCancelledGeneration(generation: Int): Boolean =
        activeTask.get()?.let { it.generation == generation && it.cancelRequested.get() } == true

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
        val released =
            finishScanRelease(task, activeTask) { error ->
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
        if (released && task.purpose == ScanPurpose.PERIODIC_EPG_REFRESH) {
            drainPendingBootEpgSyncIfIdle(task.context, "PERIODIC_EPG_SCAN_RELEASED")
        }
        return released
    }

    // 境界呼出しの失敗を漏らさず扱い、既存の診断・解放・失敗伝播へ渡す。
    @Suppress("TooGenericExceptionCaught")
    internal fun finishScanRelease(
        task: ActiveScanTask,
        owner: AtomicReference<ActiveScanTask?>,
        reportFailure: (Exception) -> Unit,
    ): Boolean {
        task.closing = true
        return try {
            closeController(task)
            owner.compareAndSet(task, null)
            true
        } catch (error: Exception) {
            // semantic終端理由は維持する。未解放資源はtask.closingと所有参照で表す。
            reportFailure(error)
            false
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

    private fun drainPendingBootEpgSyncIfIdle(
        context: Context,
        source: String,
    ) {
        if (isScanRunning()) return
        Log.i(LogTags.TIS, "pending boot EPG 同期ジョブを再登録します source=$source")
        BootEpgSyncScheduler.scheduleIfEligible(context.applicationContext, source)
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
                task.controller?.close()
                task.controller = null
            },
            {
                task.engine?.close()
                task.engine = null
            },
        )
    }

    private fun setState(newState: ScanState) {
        state = newState
        listeners.forEach { listener -> runCatching { listener.onScanStateChanged(newState) } }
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
