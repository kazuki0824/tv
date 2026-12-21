package com.maleicacid.tvinput.tis

import android.content.Context
import android.media.tv.TvInputService
import android.media.tv.tuner.Tuner
import android.media.tv.tuner.frontend.OnTuneEventListener
import android.util.Log
import com.maleicacid.tvinput.aribsi.AribRatingMapper
import com.maleicacid.tvinput.aribsi.AribService
import com.maleicacid.tvinput.aribsi.AribSiEngine
import com.maleicacid.tvinput.aribsi.BroadcastSystem
import com.maleicacid.tvinput.aribsi.EitInstanceState
import com.maleicacid.tvinput.aribsi.EpgSectionPolicy
import com.maleicacid.tvinput.aribsi.EventModelMapper
import com.maleicacid.tvinput.aribsi.SectionIngestController
import com.maleicacid.tvinput.aribsi.SectionTransportLossSnapshot
import com.maleicacid.tvinput.aribsi.ServiceListBuilder
import com.maleicacid.tvinput.aribsi.ServicePolicyEvaluator
import com.maleicacid.tvinput.aribsi.ServiceRegistrationSnapshot
import com.maleicacid.tvinput.aribsi.SiDiscoveryProfile
import com.maleicacid.tvinput.aribsi.SmdSemanticFacts
import com.maleicacid.tvinput.aribsi.TransportKey
import com.maleicacid.tvinput.aribsi.WellKnownSectionPid
import com.maleicacid.tvinput.common.LogTags
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.common.TsPid
import com.maleicacid.tvinput.db.ChannelRecord
import com.maleicacid.tvinput.db.ProgramRecord
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong

// 走査状態と公開処理の所有を一か所に保ち、関数数だけを理由に別の所有者へ分散しない。
@Suppress("LargeClass", "TooManyFunctions")
class ChannelScanController(
    context: Context,
    inputId: String,
    private val engine: AribSiEngine,
    scanPurpose: ScanPurpose,
    cancelRequested: AtomicBoolean = AtomicBoolean(false),
    publicationLock: Any = Any(),
) : AutoCloseable {
    data class ScanDiagnostic(
        val candidate: ScanCandidate,
        val message: String,
    )

    enum class ScanTerminalOutcome {
        COMPLETED,
        CANCELLED,
        RESOURCE_LOST,
        TUNE_REJECTED,
        INTERNAL_FAILURE,
    }

    data class ScanTerminal(
        val outcome: ScanTerminalOutcome,
        val detail: String = "",
        val publicationFailures: List<TvProviderWriter.Diagnostic> = emptyList(),
        val rollbackFailure: String? = null,
        val failureDetail: String? = null,
    )

    data class ScanResult(
        val scanned: Int,
        val published: Int,
        val diagnostics: List<ScanDiagnostic>,
        val successfulCandidates: Int = 0,
        val terminal: ScanTerminal = ScanTerminal(ScanTerminalOutcome.COMPLETED),
        val committedServiceKeys: Set<ServiceKey> = emptySet(),
        val servicesWithoutRequestedEit: Set<ServiceKey> = emptySet(),
    ) {
        fun coversEpgTargets(targets: Set<ServiceKey>): Boolean =
            targets.isNotEmpty() && targets.all { it in committedServiceKeys || it in servicesWithoutRequestedEit }
    }

    enum class SiCollectionOutcome {
        COMPLETE,
        STABLE_PARTIAL,
        TIMEOUT_PARTIAL,
        INCOMPLETE_NO_REGISTRATION_READY_SERVICE,
        SIGNAL_UNAVAILABLE,
        CANCELLED,
        RESOURCE_LOST,
    }

    data class SiCollectionResult(
        val outcome: SiCollectionOutcome,
        val diagnostic: ScanDiagnostic?,
        val clearLivePlaybackStaticallyEligibleServices: Int,
        val registrationReadyServices: Int = clearLivePlaybackStaticallyEligibleServices,
        val finalRegistrationSnapshot: ServiceRegistrationSnapshot? = null,
    ) {
        val mayPublishChannels: Boolean
            get() =
                outcome != SiCollectionOutcome.CANCELLED &&
                    outcome != SiCollectionOutcome.RESOURCE_LOST &&
                    outcome != SiCollectionOutcome.SIGNAL_UNAVAILABLE &&
                    outcome != SiCollectionOutcome.INCOMPLETE_NO_REGISTRATION_READY_SERVICE &&
                    registrationReadyServices > 0
    }

    data class SiCollectionPolicy(
        val minWaitMs: Long = 2_000L,
        val maxWaitMs: Long = 12_000L,
        val stableWaitMs: Long = 1_200L,
        val pollIntervalMs: Long = 200L,
        val finalSnapshotWaitMs: Long = maxWaitMs,
    )

    enum class PublishMode {
        SETUP_SCAN,
        LIVE_TUNE_REFRESH,
        BOOT_EPG_SYNC,
        BACKGROUND_CHANNEL_MAINTENANCE,
        DIAGNOSTIC_ONLY,
    }

    private data class ServiceCounts(
        val discoveryStage: Int,
        val collectionStatus: SiCollectionRequirements.Status,
        val total: Int,
        val clearLivePlaybackStaticallyEligible: Int,
        val registrationReady: Int,
        val serviceStates: Map<ServiceKey, ScanServiceState>,
        val incompleteReasons: Map<ServiceKey, List<String>>,
    )

    private data class ScanServiceState(
        val registrationReady: Boolean,
        val requiresCas: Boolean,
        val reasons: List<String>,
    )

    private data class PublishSnapshotResult(
        val changed: Int,
        val failures: List<TvProviderWriter.Diagnostic> = emptyList(),
        val hasCommittedProgramTarget: Boolean = false,
        val committedServiceKeys: Set<ServiceKey> = emptySet(),
        val coveredOtherServices: Set<ServiceKey> = emptySet(),
        val insertedChannelIds: Set<Long> = emptySet(),
        val initialBrowsablePendingChannelIds: Set<Long> = emptySet(),
    ) {
        val success: Boolean get() = failures.isEmpty()

        fun completedOnTune(
            targets: Set<ServiceKey>,
            satellite: Boolean,
        ): Set<ServiceKey> {
            val direct = committedServiceKeys.intersect(targets)
            return if (satellite) direct + coveredOtherServices else direct
        }
    }

    private val tunerController =
        TunerController(
            context,
            inputId,
            tunerPriorityHintUseCase(scanPurpose),
            isSetupCancelled = { scanPurpose == ScanPurpose.SETUP_SCAN && cancelRequested.get() },
            isInitialTunerCancelled = cancelRequested::get,
        )
    private val ingestController = SectionIngestController(engine)
    private val tvProviderWriter = TvProviderWriter(context, inputId)
    private val programPublishCoordinator = ProgramPublishCoordinator(tvProviderWriter)
    private val cancelled = cancelRequested
    private var terminalCancelObserved: Boolean = false
    private val scanGenerationFence = ScanGenerationFence(publicationLock, cancelled)
    private val terminalResourceLostObserved: Boolean get() = scanGenerationFence.terminalObserved
    private var skippedUnresolvedTransportCount: Int = 0
    private var currentCandidate: ScanCandidate? = null

    init {
        tunerController.setSectionIngestController(ingestController)
        tunerController.setOnSectionIngestedCallback { pid, snapshot, _ -> refreshDynamicSectionFilters(pid, snapshot) }
        tunerController.setOnTunerResourceLostCallback { lostGeneration ->
            scanGenerationFence.onLost(lostGeneration)
        }
        tunerController.setOnTuneEventCallback { tuneGeneration, event ->
            when (event) {
                OnTuneEventListener.SIGNAL_NO_SIGNAL,
                OnTuneEventListener.SIGNAL_LOST_LOCK,
                -> scanGenerationFence.onSignalUnavailable(tuneGeneration, event)
            }
        }
    }

    // 候補展開から収集・公開まで同じ走査状態を使うため、分岐数と長さによる機械的分割を避ける。
    // 入れ子はBS候補展開と世代のfinallyを表し、各breakは後続候補を止める異なる終端理由を保持する。
    // 走査中の例外を単一の失敗終端へ変換し、完了処理を必ず実行する境界で捕捉する。
    @Suppress(
        "TooGenericExceptionCaught",
        "LongMethod",
        "CyclomaticComplexMethod",
        "NestedBlockDepth",
        "LoopWithTooManyJumpStatements",
        "MaxLineLength",
    )
    fun startInitialScan(
        candidates: List<ScanCandidate> = JapanIsdbScanPlan.defaultInitialScan(),
        onProgress: (SetupScanProgress) -> Unit = {},
    ): ScanResult {
        fun reportProgress(progress: SetupScanProgress) {
            runCatching { onProgress(progress) }
                .onFailure { Log.w(LogTags.TIS, "設定スキャンの進捗通知に失敗しました", it) }
        }

        terminalCancelObserved = cancelled.get()
        resetResourceLostState()
        skippedUnresolvedTransportCount = 0
        val diagnostics = mutableListOf<ScanDiagnostic>()
        var published = 0
        var successfulCandidates = 0
        var scannedCandidates = 0
        var completedChannels = 0
        var terminalFailure: ScanTerminal? = null
        val insertedChannelIds = linkedSetOf<Long>()
        val initialBrowsablePendingChannelIds = linkedSetOf<Long>()
        var bsCandidateSource: BsCandidateSource? = null

        // 選局失敗、公開不可、資源喪失を発生点で返し、finallyによる世代の後始末を共通に保つ。
        @Suppress("ReturnCount")
        fun scanExecutionCandidate(candidate: ScanCandidate): Boolean {
            if (cancelled.get() || terminalResourceLostObserved) return false
            currentCandidate = candidate
            var lossBaseline: SectionTransportLossSnapshot? = null
            // 初期Filter起動と失敗選局も観測する。旧世代cleanupを含む作業区間であり世代専用ではない。
            val metricsWindow = tunerController.beginSectionWindow()
            var metricsGeneration: Long? = null
            try {
                // setup登録にEIT scheduleは不要。EIT入力burstでSDT/PAT/PMTを落とさない。
                val tune =
                    tunerController.tuneForScan(candidate, eitPfActualOnly = true) {
                        engine.reset(discoveryProfile(candidate.kind))
                        lossBaseline = ingestController.transportLossSnapshot()
                    }
                metricsGeneration = tune.generation
                if (!tune.success) {
                    if (cancelled.get()) return false
                    val message = "選局に失敗しました result=${tune.resultCode} ${tune.message}"
                    diagnostics += ScanDiagnostic(candidate, message)
                    Log.w(LogTags.TIS, "scan tune rejected candidate=$candidate $message")
                    terminalFailure = setupTuneFailure("選局に失敗しました", tune.resultCode, tune.message)
                    return false
                }
                val candidateLossBaseline = checkNotNull(lossBaseline) { "成功選局でSection解析境界を通過していません" }
                activateScanGeneration(tune.generation)
                try {
                    val collection =
                        collectSiForCandidate(
                            candidate,
                            SiCollectionRequirements(PublishMode.SETUP_SCAN, discoveryProfile(candidate.kind)),
                            tune.generation,
                            candidateLossBaseline,
                            setupScanCollectionPolicy(candidate.kind),
                        )
                    collection.diagnostic?.let { diagnostics += it }
                    if (!collection.mayPublishChannels) {
                        Log.w(
                            LogTags.TIS,
                            "SI discovery 未完了のため TvProvider channel 登録を省略します candidate=$candidate " +
                                "outcome=${collection.outcome} registrationReady=${collection.registrationReadyServices} " +
                                "clearLivePlaybackStaticallyEligible=${collection.clearLivePlaybackStaticallyEligibleServices} " +
                                "diagnostic=${collection.diagnostic?.message}",
                        )
                        return collection.outcome != SiCollectionOutcome.RESOURCE_LOST
                    }
                    val publishResult =
                        publishScanSnapshotIfCurrent(
                            tune.generation,
                            PublishMode.SETUP_SCAN,
                            registrationSnapshot = collection.finalRegistrationSnapshot,
                            onChannelInserted = { insertedChannelIds += it },
                        )
                    if (publishResult == null) {
                        diagnostics += resourceLostDiagnostic(candidate, tune.generation)
                        return false
                    }
                    insertedChannelIds += publishResult.insertedChannelIds
                    initialBrowsablePendingChannelIds += publishResult.initialBrowsablePendingChannelIds
                    val publicationFailure = setupPublicationFailureTerminal(publishResult.failures)
                    if (publicationFailure != null) {
                        diagnostics += ScanDiagnostic(candidate, publicationFailure.detail)
                        terminalFailure = publicationFailure
                        return false
                    }
                    if (
                        collection.outcome == SiCollectionOutcome.COMPLETE &&
                        collection.registrationReadyServices > 0
                    ) {
                        successfulCandidates++
                    }
                    published += publishResult.changed
                    return true
                } finally {
                    clearActiveScanGeneration(tune.generation)
                }
            } finally {
                Log.d(
                    LogTags.TIS,
                    "SECTION_EXECUTOR_METRICS candidate=$candidate returnedGeneration=$metricsGeneration " +
                        tunerController.finishSectionMetricsWindow(metricsWindow),
                )
            }
        }

        try {
            scanLoop@ for (candidate in candidates) {
                if (cancelled.get() || terminalResourceLostObserved) break
                // BSの探索と同一周波数の全TSを合わせて一つの物理チャンネルとして数える。
                reportProgress(SetupScanProgress(completedChannels, candidates.size, candidate))
                if (cancelled.get() || terminalResourceLostObserved) break
                val executionCandidates =
                    if (
                        candidate.kind == ScanCandidateKind.ISDB_S_BS &&
                        candidate.streamSelector == com.maleicacid.tvinput.common.StreamSelector.NONE
                    ) {
                        if (bsCandidateSource == null) {
                            val selection = tunerController.prepareBsCandidateSource() ?: break@scanLoop
                            if (cancelled.get() || terminalResourceLostObserved) break@scanLoop
                            if (!selection.success) {
                                val message =
                                    "BS frontend選択に失敗しました result=${selection.resultCode} message=${selection.message}"
                                diagnostics += ScanDiagnostic(candidate, message)
                                terminalFailure =
                                    setupTuneFailure("BSフロントエンドの選択に失敗しました", selection.resultCode, selection.message)
                                break@scanLoop
                            }
                            bsCandidateSource = requireNotNull(selection.source)
                        }
                        when (bsCandidateSource) {
                            BsCandidateSource.DYNAMIC_STREAM_ID_LIST -> {
                                val discovery = tunerController.discoverIsdbsStreamIds(candidate)
                                if (cancelled.get()) break@scanLoop
                                discovery.generation?.let { activateScanGeneration(it) }
                                if (discovery.resourceLost || terminalResourceLostObserved) {
                                    discovery.generation?.let { scanGenerationFence.onLost(it) }
                                    diagnostics +=
                                        ScanDiagnostic(
                                            candidate,
                                            "BS探索中のTUNER_RESOURCE_LOSTにより後続選局を停止します",
                                        )
                                    break@scanLoop
                                }
                                discovery.generation?.let { clearActiveScanGeneration(it) }
                                val discovered = discovery.candidatesFor(candidate)
                                if (discovery.success && discovered.isNotEmpty()) {
                                    discovered
                                } else {
                                    val message =
                                        "BS dynamic stream-ID discovery失敗 result=${discovery.resultCode} " +
                                            "message=${discovery.message}"
                                    diagnostics += ScanDiagnostic(candidate, message)
                                    // 同期scan失敗は通常tuneの失敗と同様にsetup全体を拒否する。
                                    // 正常scan後の空報告/timeout (SUCCESS)だけは次のRFを調べられる。
                                    if (!cancelled.get() && discovery.resultCode != Tuner.RESULT_SUCCESS) {
                                        terminalFailure =
                                            setupTuneFailure("BSのTS ID探索に失敗しました", discovery.resultCode, discovery.message)
                                        break@scanLoop
                                    }
                                    emptyList()
                                }
                            }

                            BsCandidateSource.STATIC_TSID_TABLE -> {
                                JapanIsdbScanPlan.staticBsCandidatesFor(candidate)
                            }

                            null -> {
                                error("BS候補sourceが確定していません")
                            }
                        }
                    } else {
                        listOf(candidate)
                    }
                scannedCandidates += executionCandidates.size
                for (executionCandidate in executionCandidates) {
                    if (!scanExecutionCandidate(executionCandidate)) break@scanLoop
                }
                if (terminalResourceLostObserved) break
                completedChannels++
            }
        } catch (error: Exception) {
            val failure = setupScanInternalFailure(error)
            currentCandidate?.let { diagnostics += ScanDiagnostic(it, failure.failureDetail ?: failure.detail) }
            Log.w(LogTags.TIS, failure.detail, error)
            terminalFailure = failure
        } finally {
            currentCandidate = null
        }
        return scanGenerationFence.finishScan {
            terminalCancelObserved = terminalCancelObserved || cancelled.get()
            var terminal =
                initialScanTerminal(
                    cancelled = terminalCancelObserved,
                    resourceLost = terminalResourceLostObserved,
                    terminalFailure = terminalFailure,
                )
            // 反映・取り消しのどちらもProviderを待つ前に選局表示を終了する。受理済みの中止表示は保つ。
            val completed = terminal.outcome == ScanTerminalOutcome.COMPLETED
            val progress = SetupScanProgress(completedChannels, candidates.size, null, rollingBack = !completed)
            if (terminal.outcome != ScanTerminalOutcome.CANCELLED && candidates.isNotEmpty()) {
                reportProgress(progress)
            }
            val finalization =
                tvProviderWriter.finalizeSetupChannels(
                    completed = completed,
                    insertedChannelIds = insertedChannelIds,
                    initialBrowsablePendingChannelIds = initialBrowsablePendingChannelIds,
                    onCommitFailure = { onProgress(progress.copy(rollingBack = true)) },
                )
            finalization.commitFailure?.let { failure ->
                terminal = setupVisibilityCommitFailure(failure)
                Log.w(LogTags.TIS, terminal.detail, failure)
            }
            finalization.rollbackFailure?.let { error ->
                Log.w(LogTags.TIS, "新規登録の取り消しに失敗しました", error)
                terminal =
                    terminal.copy(
                        publicationFailures = terminalFailure?.publicationFailures ?: terminal.publicationFailures,
                        rollbackFailure = error.message?.takeUnless(String::isBlank) ?: error.javaClass.name,
                    )
            }
            ScanResult(
                scannedCandidates,
                published,
                diagnostics,
                successfulCandidates = successfulCandidates,
                terminal = terminal,
            )
        }
    }

    fun startBootEpgSync(targetChannels: List<ChannelRecord>): ScanResult =
        runMaintenanceScan(
            targetChannels = targetChannels,
            mode = PublishMode.BOOT_EPG_SYNC,
            failurePrefix = "登録済みチャンネルのEPG同期",
        )

    fun startBackgroundChannelMaintenance(): ScanResult {
        val channels = tvProviderWriter.existingChannelsResult().getOrThrow()
        return runMaintenanceScan(
            targetChannels = channels,
            mode = PublishMode.BACKGROUND_CHANNEL_MAINTENANCE,
            failurePrefix = "バックグラウンドチャンネル保守",
        )
    }

    // 必須サービス集合、収集結果、公開確定を同じ候補処理で照合するため、状態を別の処理へ分散しない。
    // try/finallyの内側でも資源喪失は全体終了、通常の選局・収集失敗は次候補へ進む区別を保つ。
    // 成功判定の4条件は収集完了・登録可能・公開成功・確定対象ありを全て要求し、省略しない。
    @Suppress(
        "LongMethod",
        "CyclomaticComplexMethod",
        "NestedBlockDepth",
        "LoopWithTooManyJumpStatements",
        "MaxLineLength",
    )
    private fun runMaintenanceScan(
        targetChannels: List<ChannelRecord>,
        mode: PublishMode,
        failurePrefix: String,
    ): ScanResult {
        val allowedServiceKeys = targetChannels.map { it.serviceKey }.toSet()
        val targetsByTune =
            targetChannels
                .mapNotNull { channel ->
                    scanCandidateFromChannel(channel)?.let { it to channel.serviceKey }
                }.groupBy { it.first.tuneKey }
        val coveredOtherServices = mutableSetOf<ServiceKey>()
        var scannedCandidates = 0
        val candidates = targetsByTune.values.map { it.first().first }
        terminalCancelObserved = cancelled.get()
        resetResourceLostState()
        skippedUnresolvedTransportCount = 0
        val diagnostics = mutableListOf<ScanDiagnostic>()
        val committedServiceKeys = linkedSetOf<ServiceKey>()
        val servicesWithoutRequestedEit = linkedSetOf<ServiceKey>()
        var updated = 0
        var successfulCandidates = 0
        for (candidate in candidates) {
            if (cancelled.get() || terminalResourceLostObserved) break
            val requiredServiceKeys = targetsByTune.getValue(candidate.tuneKey).mapTo(linkedSetOf()) { it.second }
            val satellite = candidate.kind.isSatellite()
            if (satellite && coveredOtherServices.containsAll(requiredServiceKeys)) {
                continue
            }
            scannedCandidates++
            currentCandidate = candidate
            var lossBaseline: SectionTransportLossSnapshot? = null
            // 初期Filter起動と失敗選局も観測する。旧世代cleanupを含む作業区間であり世代専用ではない。
            val metricsWindow = tunerController.beginSectionWindow()
            var metricsGeneration: Long? = null
            try {
                val tune =
                    tunerController.tuneForScan(candidate, epgTargets = requiredServiceKeys) {
                        engine.reset(discoveryProfile(candidate.kind))
                        lossBaseline = ingestController.transportLossSnapshot()
                    }
                metricsGeneration = tune.generation
                if (!tune.success) {
                    diagnostics += ScanDiagnostic(candidate, "${failurePrefix}の選局に失敗しました result=${tune.resultCode} ${tune.message}")
                    continue
                }
                val candidateLossBaseline = checkNotNull(lossBaseline) { "成功選局でSection解析境界を通過していません" }
                activateScanGeneration(tune.generation)
                try {
                    val requirements = SiCollectionRequirements(mode, discoveryProfile(candidate.kind), requiredServiceKeys)
                    val collection =
                        collectSiForCandidate(
                            candidate,
                            requirements,
                            tune.generation,
                            candidateLossBaseline,
                        )
                    collection.diagnostic?.let { diagnostics += it }
                    val withoutEit =
                        collection.finalRegistrationSnapshot
                            ?.takeUnless { collection.outcome == SiCollectionOutcome.SIGNAL_UNAVAILABLE }
                            ?.let(requirements::servicesWithoutRequestedEit)
                            .orEmpty()
                    servicesWithoutRequestedEit += withoutEit
                    if (withoutEit.containsAll(requiredServiceKeys)) {
                        if (collection.outcome == SiCollectionOutcome.COMPLETE) successfulCandidates++
                        continue
                    }
                    if (!collection.mayPublishChannels) {
                        Log.w(
                            LogTags.TIS,
                            "$failurePrefix SI discovery 未完了のため Programs publish/delete を省略します " +
                                "candidate=$candidate outcome=${collection.outcome} " +
                                "registrationReady=${collection.registrationReadyServices}",
                        )
                        if (collection.outcome == SiCollectionOutcome.RESOURCE_LOST) break
                        continue
                    }
                    val publishResult =
                        publishScanSnapshotIfCurrent(
                            tune.generation,
                            mode,
                            allowedServiceKeys - servicesWithoutRequestedEit,
                            collection.finalRegistrationSnapshot,
                        )
                    if (publishResult == null) {
                        diagnostics += resourceLostDiagnostic(candidate, tune.generation)
                        break
                    }
                    if (satellite) coveredOtherServices += publishResult.coveredOtherServices
                    committedServiceKeys += publishResult.completedOnTune(requiredServiceKeys, satellite)
                    val candidateSuccessfullyPublished =
                        collection.outcome == SiCollectionOutcome.COMPLETE &&
                            collection.registrationReadyServices > 0 &&
                            publishResult.success &&
                            publishResult.hasCommittedProgramTarget
                    if (candidateSuccessfullyPublished) {
                        successfulCandidates++
                    }
                    updated += publishResult.changed
                } finally {
                    clearActiveScanGeneration(tune.generation)
                }
            } finally {
                Log.d(
                    LogTags.TIS,
                    "SECTION_EXECUTOR_METRICS candidate=$candidate returnedGeneration=$metricsGeneration " +
                        tunerController.finishSectionMetricsWindow(metricsWindow),
                )
            }
        }
        currentCandidate = null
        return scanGenerationFence.finishScan {
            terminalCancelObserved = terminalCancelObserved || cancelled.get()
            ScanResult(
                scannedCandidates,
                updated,
                diagnostics,
                successfulCandidates = successfulCandidates,
                terminal =
                    when {
                        terminalCancelObserved -> ScanTerminal(ScanTerminalOutcome.CANCELLED)
                        terminalResourceLostObserved -> ScanTerminal(ScanTerminalOutcome.RESOURCE_LOST)
                        else -> ScanTerminal(ScanTerminalOutcome.COMPLETED)
                    },
                committedServiceKeys = committedServiceKeys,
                servicesWithoutRequestedEit = servicesWithoutRequestedEit,
            )
        }
    }

    fun cancelScan() {
        requestCancelScan()
    }

    internal fun requestCancelScan(): Boolean =
        scanGenerationFence.cancel().also { accepted ->
            if (accepted) terminalCancelObserved = true
        }

    private fun refreshDynamicSectionFilters(
        pid: TsPid?,
        registrationSnapshot: ServiceRegistrationSnapshot?,
    ) {
        val targets = tunerController.sectionFilterTargets
        if (terminalResourceLostObserved || !shouldRefreshPmtFiltersForSection(pid, targets)) return
        val pmtPids =
            if (targets.isEmpty()) {
                engine.pmtPidsForSectionFilters()
            } else {
                val snapshot = registrationSnapshot ?: engine.tryServiceRegistrationSnapshot() ?: return
                targets.mapNotNullTo(linkedSetOf()) { snapshot.semanticFactsByServiceKey[it]?.pmtPid }
            }
        tunerController.updatePmtFilters(pmtPids, tunerController.currentGeneration())
    }

    // 一つの受信snapshotから登録・公開する経路と早期終了を維持する。長い型・診断項目だけ行長を許容する。
    @Suppress("LongMethod", "ReturnCount", "MaxLineLength")
    private fun publishCurrentServiceSnapshot(
        mode: PublishMode,
        allowedServiceKeys: Set<ServiceKey>? = null,
        registrationSnapshot: ServiceRegistrationSnapshot? = null,
        onChannelInserted: (Long) -> Unit = {},
    ): PublishSnapshotResult {
        if (mode == PublishMode.DIAGNOSTIC_ONLY) return PublishSnapshotResult(0)
        if (mode == PublishMode.LIVE_TUNE_REFRESH || mode == PublishMode.BOOT_EPG_SYNC ||
            mode == PublishMode.BACKGROUND_CHANNEL_MAINTENANCE
        ) {
            return publishProgramsForRegisteredServices(mode, allowedServiceKeys, registrationSnapshot)
        }
        val candidate = currentCandidate ?: return PublishSnapshotResult(0)
        val transaction = registrationSnapshot ?: engine.serviceRegistrationSnapshot()
        val transportRemoteKeys =
            transaction.actualTransportMetadata.associate { transport ->
                TransportKey(transport.originalNetwork, transport.transportStream) to transport.remoteControlKeyId
            }
        val diagnostics =
            transaction.semanticFactsByServiceKey.mapValues { (key, facts) ->
                ServicePolicyEvaluator.evaluate(
                    facts = facts,
                    fallbackKey = key,
                    hasPhysicalTune = candidate.frequencyHz.value > 0L,
                    hasInternalTuneKey =
                        candidate.streamSelector.value != null ||
                            candidate.streamSelector == com.maleicacid.tvinput.common.StreamSelector.NONE,
                    expectedSmdBroadcastSystem = expectedSmdBroadcastSystem(candidate),
                )
            }
        val registrationReadyServices =
            transaction.services.filter { service ->
                diagnostics[service.serviceKey]?.registrationReady == true
            }
        val services = filterServicesForCurrentCandidate(registrationReadyServices, transaction.actualTransports)
        val channels =
            services.mapNotNull { service ->
                val serviceType = service.serviceType ?: return@mapNotNull null
                val remoteKey = transportRemoteKeys[TransportKey(service.serviceKey.originalNetwork, service.serviceKey.transportStream)]
                ChannelRecord(
                    serviceKey = service.serviceKey,
                    displayNumber = ChannelNumberingPolicy.displayNumber(service, remoteKey, candidate),
                    displayName =
                        service.name?.takeIf { it.isNotEmpty() }
                            ?: run {
                                "service-${service.serviceKey.originalNetworkId}-" +
                                    "${service.serviceKey.transportStreamId}-${service.serviceKey.serviceId}"
                            },
                    frequencyHz = candidate.frequencyHz,
                    deliverySystem = candidate.deliverySystem,
                    streamSelector = candidate.streamSelector,
                    physicalChannel = candidate.physicalChannel,
                    backendHint = candidate.backendHint,
                    satelliteBand = candidate.satelliteBand,
                    remoteControlKeyId = remoteKey,
                    serviceType = serviceType,
                    partialReception = transaction.semanticFactsByServiceKey[service.serviceKey]?.partialReception == true,
                    requiresCas = transaction.semanticFactsByServiceKey[service.serviceKey]?.requiresCas == true,
                    casFactsCanonicalJson = transaction.semanticFactsByServiceKey[service.serviceKey]?.casFactsCanonicalJson,
                )
            }
        if (channels.isEmpty()) {
            val incomplete =
                diagnostics
                    .filterValues { !it.registrationReady }
                    .mapValues { (_, decision) -> decision.reasons }
            Log.d(
                LogTags.TIS,
                "registration-ready なサービスがないため channel snapshot 登録を省略します candidate=" +
                    "$candidate stage=${transaction.discoveryStage} incomplete=$incomplete",
            )
            return PublishSnapshotResult(0)
        }
        val channelResult = tvProviderWriter.upsertChannels(channels, onChannelInserted)
        if (channelResult.failures.isNotEmpty()) Log.w(LogTags.TIS, "TvProvider channel 登録失敗=${channelResult.failures}")
        val insertedChannelIds = channelResult.insertedChannelIds.values.toSet()
        val initialBrowsablePendingChannelIds =
            channelResult.initialBrowsablePendingChannelIds.values.toSet()
        val programResult =
            publishProgramsForRegisteredServices(PublishMode.SETUP_SCAN, allowedServiceKeys = channels.map { it.serviceKey }.toSet())
        return PublishSnapshotResult(
            changed = channelResult.inserted + channelResult.updated,
            failures = channelResult.failures + programResult.failures,
            insertedChannelIds = insertedChannelIds,
            initialBrowsablePendingChannelIds = initialBrowsablePendingChannelIds,
        )
    }

    // TransportKeyの完全な照合式と診断を一続きに読めるようにする。
    @Suppress("MaxLineLength")
    private fun filterServicesForCurrentCandidate(
        services: List<AribService>,
        actualTransportKeys: Set<TransportKey>,
    ): List<AribService> {
        if (actualTransportKeys.size != 1) {
            skippedUnresolvedTransportCount += services.size
            Log.w(
                LogTags.TIS,
                "current candidate の SDT actual TransportKey が一意に確定していないため channel 登録を省略します actualTransports=$actualTransportKeys",
            )
            return emptyList()
        }
        val actualTransport = actualTransportKeys.single()
        val filtered = services.filter { TransportKey(it.serviceKey.originalNetwork, it.serviceKey.transportStream) == actualTransport }
        skippedUnresolvedTransportCount += services.size - filtered.size
        return filtered
    }

    // 0x4eは受信table IDそのもの。長い型付き引数と診断はこの公開処理だけ行長を許容する。
    @Suppress("MagicNumber", "MaxLineLength", "LongMethod")
    private fun publishProgramsForRegisteredServices(
        mode: PublishMode,
        allowedServiceKeys: Set<ServiceKey>?,
        registrationSnapshot: ServiceRegistrationSnapshot? = null,
    ): PublishSnapshotResult {
        val transaction = engine.takeProgramPublishSnapshot()
        val allPrograms =
            EventModelMapper().toProgramRecords(
                profile = transaction.discoveryProfile,
                events = transaction.events,
                semanticFactsByServiceKey = transaction.semanticFactsByServiceKey,
                malformedCaDescriptorCountByServiceKey = transaction.malformedCaDescriptorCountByServiceKey,
                ratingProfileByServiceKey =
                    transaction.events.associate { event ->
                        event.serviceKey to AribRatingMapper.profileForDeliverySystem(currentCandidate?.deliverySystem)
                    },
            )
        val updateWindows = transaction.updateWindows.map(ProgramPublishCoordinator::EpgUpdateWindow)
        val verifiedEmptyServiceKeys =
            transaction.eitInstances
                .filter { instance ->
                    instance.serviceKey in transaction.authoritativeProgramKeysByService &&
                        transaction.events.none { it.source.tableId == 0x4e && it.serviceKey == instance.serviceKey } &&
                        ServicePolicyEvaluator
                            .evaluate(
                                facts = transaction.semanticFactsByServiceKey[instance.serviceKey],
                                expectedSmdBroadcastSystem = currentCandidate?.let(::expectedSmdBroadcastSystem),
                            ).registrationReady
                }.mapTo(linkedSetOf()) { it.serviceKey }
        val result =
            programPublishCoordinator.publishWithUpdates(
                mode,
                allPrograms,
                updateWindows,
                allowedServiceKeys,
                verifiedEmptyServiceKeys,
                transaction.semanticFactsByServiceKey.filterValues { it.eitPresentFollowing == false }.keys,
            )
        if (result.skippedNoChannel > 0) Log.d(LogTags.TIS, "$mode で未登録channelのeventをskipしました skipped=${result.skippedNoChannel}")
        if (result.failures.isNotEmpty()) Log.w(LogTags.TIS, "TvProvider program 登録失敗=${result.failures}")
        // 直接選局では、完了したp/fの公開根拠か現在SDTのp/f非送出が必要。
        val committedDirect =
            if (mode == PublishMode.BOOT_EPG_SYNC) {
                val completedPf =
                    buildSet {
                        allPrograms.filter { it.source.tableId == 0x4e }.mapTo(this) { it.serviceKey }
                        updateWindows.filter { it.deletionAuthoritative }.mapTo(this) { it.serviceKey }
                        addAll(verifiedEmptyServiceKeys)
                    }.intersect(transaction.authoritativeProgramKeysByService.keys)
                val publishedActualPf = result.committedActualPfServiceKeys.intersect(completedPf)
                val completeSchedule =
                    transaction.eitInstances
                        .filter { it.tableId == EpgSectionPolicy.SCHEDULE_ACTUAL_FIRST && it.isCompleteAndSafe() }
                        .mapTo(hashSetOf()) { it.serviceKey }
                (publishedActualPf + result.committedActualScheduleServiceKeys.intersect(completeSchedule)).filterTo(linkedSetOf()) {
                    val registrationReady =
                        ServicePolicyEvaluator
                            .evaluate(
                                facts = registrationSnapshot?.semanticFactsByServiceKey?.get(it),
                                expectedSmdBroadcastSystem = currentCandidate?.let(::expectedSmdBroadcastSystem),
                            ).registrationReady
                    registrationReady && (it in publishedActualPf || registrationSnapshot?.isActualPfNotBroadcast(it) == true)
                }
            } else {
                result.committedServiceKeys
            }
        return PublishSnapshotResult(
            result.changed,
            result.failures,
            if (mode == PublishMode.BOOT_EPG_SYNC) committedDirect.isNotEmpty() else result.hasCommittedTarget,
            committedDirect,
            coveredOtherTransportServices(mode, transaction.eitInstances, allPrograms, result.committedServiceKeys),
        )
    }

    private fun coveredOtherTransportServices(
        mode: PublishMode,
        instances: List<EitInstanceState>,
        programs: List<ProgramRecord>,
        committedServiceKeys: Set<ServiceKey>,
    ): Set<ServiceKey> {
        val maintenance = mode == PublishMode.BOOT_EPG_SYNC || mode == PublishMode.BACKGROUND_CHANNEL_MAINTENANCE
        if (!maintenance || !currentCandidate?.kind.isSatellite()) return emptySet()

        val otherTables = instances.groupBy { it.serviceKey }
        val otherPfKeys =
            programs
                .filter { it.source.tableId == EpgSectionPolicy.PF_OTHER }
                .mapTo(mutableSetOf()) { it.serviceKey }
        return committedServiceKeys.intersect(otherPfKeys).filterTo(mutableSetOf()) {
            EpgSectionPolicy.coversOtherTransport(otherTables[it].orEmpty())
        }
    }

    private fun ScanCandidateKind?.isSatellite(): Boolean =
        when (this) {
            ScanCandidateKind.ISDB_S_BS, ScanCandidateKind.ISDB_S_110CS -> true
            else -> false
        }

    private fun expectedSmdBroadcastSystem(candidate: ScanCandidate): BroadcastSystem =
        requireNotNull(ServicePolicyEvaluator.expectedSmdBroadcastSystem(discoveryProfile(candidate.kind)))

    private fun discoveryProfile(kind: ScanCandidateKind): Int =
        when (kind) {
            ScanCandidateKind.ISDB_T_UHF, ScanCandidateKind.ISDB_T_CATV -> SiDiscoveryProfile.ISDB_T
            ScanCandidateKind.ISDB_S_BS -> SiDiscoveryProfile.BS
            ScanCandidateKind.ISDB_S_110CS -> SiDiscoveryProfile.CS110
        }

    private fun serviceCountsFromSnapshot(
        candidate: ScanCandidate,
        requirements: SiCollectionRequirements,
        transaction: ServiceRegistrationSnapshot,
    ): ServiceCounts {
        val expectedSmdSystem = expectedSmdBroadcastSystem(candidate)
        val completeness =
            transaction.services.map { service ->
                ServiceListBuilder.completenessForModel(
                    service = service,
                    facts = transaction.semanticFactsByServiceKey[service.serviceKey],
                    expectedSmdBroadcastSystem = expectedSmdSystem,
                )
            }
        val summary = ServiceListBuilder.ServiceSnapshotSummary(completeness)
        return ServiceCounts(
            discoveryStage = transaction.discoveryStage,
            collectionStatus = requirements.evaluate(transaction),
            total = summary.total,
            clearLivePlaybackStaticallyEligible = summary.clearLivePlaybackStaticallyEligible,
            registrationReady = summary.registrationReady,
            serviceStates =
                completeness.associate { service ->
                    service.serviceKey to
                        ScanServiceState(
                            registrationReady = service.registrationReady,
                            requiresCas = service.requiresCas,
                            reasons = service.reasons,
                        )
                },
            incompleteReasons =
                completeness
                    .filter { !it.registrationReady }
                    .associate { it.serviceKey to it.reasons },
        )
    }

    private fun tryServiceCounts(
        candidate: ScanCandidate,
        requirements: SiCollectionRequirements,
    ): ServiceCounts? {
        val snapshot = engine.tryServiceRegistrationSnapshot() ?: return null
        return serviceCountsFromSnapshot(candidate, requirements, snapshot)
    }

    private fun acquireFinalRegistrationSnapshot(
        policy: SiCollectionPolicy,
        finalizationStartedAt: Long,
    ): ServiceRegistrationSnapshot? =
        acquireFinalSnapshotWithinPolicy(
            policy = policy,
            finalizationStartedAt = finalizationStartedAt,
            cancelled = cancelled,
            nowMs = { android.os.SystemClock.elapsedRealtime() },
            attempt = { engine.tryServiceRegistrationSnapshot() },
            sleep = { milliseconds ->
                try {
                    Thread.sleep(milliseconds)
                } catch (_: InterruptedException) {
                    // 取消し状態は再試行ループの先頭で確認する。
                }
            },
        )

    // 安定待ち・期限・取消し・資源喪失の優先順位と、終了後のfilter解放を同じ収集処理で保持する。
    // 各breakは異なる終了理由を確定する。部分完了の4条件はEIT不要・最短待機・登録可能・安定待機の全てを要求する。
    @Suppress("LongMethod", "CyclomaticComplexMethod", "LoopWithTooManyJumpStatements", "MaxLineLength", "ReturnCount")
    private fun collectSiForCandidate(
        candidate: ScanCandidate,
        requirements: SiCollectionRequirements,
        tuneGeneration: Long,
        lossBaseline: SectionTransportLossSnapshot,
        policy: SiCollectionPolicy = DEFAULT_SI_POLICY,
    ): SiCollectionResult {
        val startedAt = android.os.SystemClock.elapsedRealtime()
        var lastCounts: ServiceCounts? = null
        var stableSince = startedAt
        var outcome = SiCollectionOutcome.TIMEOUT_PARTIAL
        var signalUnavailableEvent: Int? = null

        val collectionFailure =
            runCatching {
                SectionFilterPolicy.completeCleanup({
                    while (!cancelled.get() && !resourceLostFor(tuneGeneration)) {
                        val unavailableEvent = scanGenerationFence.signalUnavailableEvent(tuneGeneration)
                        if (unavailableEvent != null) {
                            signalUnavailableEvent = unavailableEvent
                            outcome = SiCollectionOutcome.SIGNAL_UNAVAILABLE
                            break
                        }
                        val beforeSnapshot = android.os.SystemClock.elapsedRealtime()
                        if (!shouldStartSiSnapshot(beforeSnapshot - startedAt, policy)) {
                            outcome =
                                if ((lastCounts?.registrationReady ?: 0) > 0) {
                                    SiCollectionOutcome.TIMEOUT_PARTIAL
                                } else {
                                    SiCollectionOutcome.INCOMPLETE_NO_REGISTRATION_READY_SERVICE
                                }
                            break
                        }
                        if (resourceLostFor(tuneGeneration)) break
                        // dynamic Section Filterの更新はsection ingest callbackが所有する。
                        // scan pollからcontroller executorへ同期往復すると、BSのsection burstで
                        // deadline判定そのものがexecutor待ちに巻き込まれるため重複refreshしない。
                        val counts = tryServiceCounts(candidate, requirements)
                        if (counts == null) {
                            val remainingMs =
                                policy.maxWaitMs - (android.os.SystemClock.elapsedRealtime() - startedAt)
                            if (remainingMs <= 0L) {
                                outcome =
                                    if ((lastCounts?.registrationReady ?: 0) > 0) {
                                        SiCollectionOutcome.TIMEOUT_PARTIAL
                                    } else {
                                        SiCollectionOutcome.INCOMPLETE_NO_REGISTRATION_READY_SERVICE
                                    }
                                break
                            }
                            runCatching { Thread.sleep(minOf(policy.pollIntervalMs, remainingMs)) }
                            continue
                        }
                        val now = android.os.SystemClock.elapsedRealtime()
                        if (counts.discoveryStage != lastCounts?.discoveryStage || counts.serviceStates != lastCounts?.serviceStates ||
                            counts.collectionStatus != lastCounts?.collectionStatus
                        ) {
                            lastCounts = counts
                            stableSince = now
                        }
                        val elapsed = now - startedAt
                        val stableFor = now - stableSince
                        val completedOutcome =
                            collectionOutcome(
                                counts.collectionStatus.complete,
                                elapsed,
                                stableFor,
                                counts.registrationReady,
                                policy,
                                allowStablePartial = !requirements.requiresEit,
                            )
                        if (completedOutcome != null) {
                            outcome = completedOutcome
                            break
                        }
                        runCatching { Thread.sleep(policy.pollIntervalMs) }
                    }
                }, { tunerController.closeSectionFilters() })
            }.exceptionOrNull()
        if (scanGenerationFence.finishCollection(tuneGeneration, collectionFailure) { failure ->
                Log.w(LogTags.TIS, "resource-lost後のSI collection cleanupに失敗しました generation=$tuneGeneration", failure)
            } == SiCollectionOutcome.RESOURCE_LOST
        ) {
            val counts = lastCounts
            val message = "Tuner resource lostによりscan generationを失効しました generation=$tuneGeneration; 以後のSI snapshot/publishを拒否します"
            Log.w(LogTags.TIS, "scan候補をresource lostで終了します candidate=$candidate $message")
            return SiCollectionResult(
                outcome = SiCollectionOutcome.RESOURCE_LOST,
                diagnostic = ScanDiagnostic(candidate, message),
                clearLivePlaybackStaticallyEligibleServices = counts?.clearLivePlaybackStaticallyEligible ?: 0,
                registrationReadyServices = counts?.registrationReady ?: 0,
            )
        }
        if (cancelled.get()) {
            terminalCancelObserved = true
            outcome = SiCollectionOutcome.CANCELLED
        }
        val finalizationStartedAt = android.os.SystemClock.elapsedRealtime()
        val finalSnapshot = acquireFinalRegistrationSnapshot(policy, finalizationStartedAt)
        if (finalSnapshot == null || cancelled.get()) {
            terminalCancelObserved = true
            return SiCollectionResult(
                outcome = SiCollectionOutcome.CANCELLED,
                diagnostic = ScanDiagnostic(candidate, "最終SI snapshot待機中にscanを取消しました"),
                clearLivePlaybackStaticallyEligibleServices = lastCounts?.clearLivePlaybackStaticallyEligible ?: 0,
                registrationReadyServices = lastCounts?.registrationReady ?: 0,
            )
        }
        val finalCounts = serviceCountsFromSnapshot(candidate, requirements, finalSnapshot)
        val complete = finalCounts.collectionStatus.complete
        outcome =
            finalizeSiCollectionOutcome(
                outcome = outcome,
                finalSnapshotComplete = complete,
                finalRegistrationReadyServices = finalCounts.registrationReady,
            )
        val elapsed = android.os.SystemClock.elapsedRealtime() - startedAt
        val lossAtEnd = ingestController.transportLossSnapshot()
        val candidateLoss = candidateTransportLossDetail(lossBaseline, lossAtEnd)
        val message =
            when (outcome) {
                SiCollectionOutcome.COMPLETE -> {
                    candidateLoss?.let { "$it; scanTotalSections=${ingestController.diagnosticSummary()}" }
                }

                SiCollectionOutcome.SIGNAL_UNAVAILABLE -> {
                    val signal = signalUnavailableDiagnostic(signalUnavailableEvent, tuneGeneration, elapsed)
                    if (candidateLoss == null) signal else "$signal; $candidateLoss"
                }

                else -> {
                    "SI 収集が完全完了していません outcome=$outcome stage=${finalCounts.discoveryStage} " +
                        "services=${finalCounts.total} " +
                        "clearLivePlaybackStaticallyEligibleServices=${finalCounts.clearLivePlaybackStaticallyEligible} " +
                        "registrationReadyServices=${finalCounts.registrationReady} incomplete=${finalCounts.incompleteReasons} " +
                        "missingInstances=${finalCounts.collectionStatus.missing} " +
                        "candidateTransportLoss=${candidateLoss ?: "なし"} " +
                        "scanTotalSections=${ingestController.diagnosticSummary()} elapsedMs=$elapsed"
                }
            }
        // logcatの単一record上限で原因情報を失わないよう、候補・scope・SMDを独立行へ分離する。
        val inputLossDelta = (lossAtEnd.inputDeliveryLoss - lossBaseline.inputDeliveryLoss).coerceAtLeast(0)
        val overflowDelta = (lossAtEnd.filterOverflow - lossBaseline.filterOverflow).coerceAtLeast(0)
        Log.i(
            LogTags.TIS,
            "scan 候補の SI 収集結果 candidate=$candidate outcome=$outcome complete=$complete " +
                "generation=$tuneGeneration stage=${finalCounts.discoveryStage} services=${finalCounts.total} " +
                "registrationReadyServices=${finalCounts.registrationReady} elapsedMs=$elapsed " +
                "candidateInputDeliveryLoss=$inputLossDelta candidateFilterOverflow=$overflowDelta",
        )
        for (record in scanRequiredTableRecords(finalCounts.collectionStatus)) {
            Log.i(LogTags.TIS, "SCAN_TABLE_STATUS candidate=$candidate generation=$tuneGeneration $record")
        }
        for ((serviceKey, facts) in finalSnapshot.semanticFactsByServiceKey) {
            Log.i(
                LogTags.TIS,
                "SCAN_SMD_STATUS candidate=$candidate generation=$tuneGeneration " +
                    scanServiceSmdRecord(serviceKey, facts.smd),
            )
        }
        for ((serviceKey, reasons) in finalCounts.incompleteReasons) {
            for (reason in reasons) {
                val parts = scanLogFragments(reason)
                for ((index, part) in parts.withIndex()) {
                    Log.i(
                        LogTags.TIS,
                        "SCAN_SERVICE_REASON candidate=$candidate generation=$tuneGeneration " +
                            "onid=${serviceKey.originalNetworkId} tsid=${serviceKey.transportStreamId} " +
                            "sid=${serviceKey.serviceId} part=${index + 1}/${parts.size} text=$part",
                    )
                }
            }
        }
        // 正常成立しなかった候補だけ、PID別の既存累積診断を分割して保全する。
        // この値は候補差分ではなくcollectorの累積値である。
        if (outcome != SiCollectionOutcome.COMPLETE && outcome != SiCollectionOutcome.SIGNAL_UNAVAILABLE) {
            val parts = scanLogFragments(ingestController.diagnosticSummary())
            for ((index, part) in parts.withIndex()) {
                Log.i(
                    LogTags.TIS,
                    "SCAN_SECTION_COUNTERS candidate=$candidate generation=$tuneGeneration " +
                        "scope=collectorLifetime part=${index + 1}/${parts.size} text=$part",
                )
            }
        }
        return SiCollectionResult(
            outcome = outcome,
            diagnostic = message?.let { ScanDiagnostic(candidate, it) },
            clearLivePlaybackStaticallyEligibleServices = finalCounts.clearLivePlaybackStaticallyEligible,
            registrationReadyServices = finalCounts.registrationReady,
            finalRegistrationSnapshot = finalSnapshot,
        )
    }

    private fun scanCandidateFromChannel(channel: ChannelRecord): ScanCandidate? =
        runCatching {
            ScanCandidate(
                deliverySystem = channel.deliverySystem,
                frequencyHz = channel.frequencyHz,
                streamSelector = channel.streamSelector,
                displayChannel = channel.displayNumber.ifBlank { channel.displayName },
                physicalChannel = channel.physicalChannel,
                backendHint = channel.backendHint,
                satelliteBand = channel.satelliteBand,
            )
        }.onFailure { error ->
            Log.w(LogTags.TIS, "既存 channel から scan candidate を復元できません channel=$channel", error)
        }.getOrNull()

    override fun close() {
        cancelScan()
        // CASのcloseもTunerControllerが所有する。同じCASを二つのownerから閉じない。
        tunerController.release()
    }

    private fun resetResourceLostState() = scanGenerationFence.reset()

    private fun activateScanGeneration(generation: Long) = scanGenerationFence.activate(generation)

    private fun clearActiveScanGeneration(generation: Long) = scanGenerationFence.clearActive(generation)

    private fun resourceLostFor(generation: Long): Boolean = scanGenerationFence.isLost(generation)

    private fun publishScanSnapshotIfCurrent(
        generation: Long,
        mode: PublishMode,
        allowedServiceKeys: Set<ServiceKey>? = null,
        registrationSnapshot: ServiceRegistrationSnapshot? = null,
        onChannelInserted: (Long) -> Unit = {},
    ): PublishSnapshotResult? =
        scanGenerationFence.publishIfCurrent(generation) {
            publishCurrentServiceSnapshot(mode, allowedServiceKeys, registrationSnapshot, onChannelInserted)
        }

    /** scanが既に所有していたgeneration、信号終端、公開lockをまとめる。別の世代ownerは作らない。 */
    internal class ScanGenerationFence(
        private val publicationLock: Any = Any(),
        private val cancelled: AtomicBoolean = AtomicBoolean(false),
    ) {
        internal data class SignalUnavailable(
            val generation: Long,
            val event: Int,
        )

        @Volatile var terminalObserved = false
            private set
        private val activeGeneration = AtomicLong(-1L)
        private val lostGeneration = AtomicLong(-1L)

        @Volatile private var signalUnavailable: SignalUnavailable? = null

        private var scanFinished = false

        fun cancel(): Boolean =
            synchronized(cancelled) {
                if (scanFinished) {
                    false
                } else {
                    cancelled.set(true)
                    true
                }
            }

        fun <T> finishScan(result: () -> T): T =
            synchronized(publicationLock) {
                // 取消し受付だけを短い区間で閉じ、Provider I/O中にUIを待たせない。
                synchronized(cancelled) { scanFinished = true }
                result()
            }

        fun reset() =
            synchronized(publicationLock) {
                terminalObserved = false
                synchronized(cancelled) { scanFinished = false }
                activeGeneration.set(-1L)
                lostGeneration.set(-1L)
                signalUnavailable = null
            }

        fun activate(generation: Long) =
            synchronized(publicationLock) {
                activeGeneration.set(generation)
                signalUnavailable?.let { pending ->
                    if (pending.generation < generation) signalUnavailable = null
                }
                if (isLost(generation)) terminalObserved = true
            }

        fun clearActive(generation: Long) {
            activeGeneration.compareAndSet(generation, -1L)
        }

        fun isLost(generation: Long): Boolean = lostGeneration.get() == generation

        @Suppress("MaxLineLength")
        fun signalUnavailableEvent(generation: Long): Int? = signalUnavailable?.takeIf { it.generation == generation }?.event

        fun onSignalUnavailable(
            generation: Long,
            event: Int,
        ) = synchronized(publicationLock) {
            val active = activeGeneration.get()
            if (active != -1L && active != generation) return@synchronized
            val pending = signalUnavailable
            if (pending != null && generation < pending.generation) return@synchronized
            signalUnavailable = SignalUnavailable(generation, event)
        }

        fun onLost(generation: Long) =
            synchronized(publicationLock) {
                val active = activeGeneration.get()
                if (active != -1L && active != generation) return@synchronized
                lostGeneration.set(generation)
                if (activeGeneration.get() == generation) terminalObserved = true
            }

        fun finishCollection(
            generation: Long,
            failure: Throwable?,
            reportFailure: (Throwable) -> Unit,
        ): SiCollectionOutcome? {
            if (isLost(generation)) {
                terminalObserved = true
                failure?.let(reportFailure)
                return SiCollectionOutcome.RESOURCE_LOST
            }
            failure?.let { throw it }
            return null
        }

        fun <T> publishIfCurrent(
            generation: Long,
            publish: () -> T,
        ): T? =
            synchronized(publicationLock) {
                if (cancelled.get()) return@synchronized null
                if (isLost(generation)) {
                    terminalObserved = true
                    return@synchronized null
                }
                val result = publish()
                if (isLost(generation)) terminalObserved = true
                result.takeUnless { terminalObserved }
            }
    }

    // 世代と公開拒否理由を含む単一の診断式を維持する。
    @Suppress("MaxLineLength")
    private fun resourceLostDiagnostic(
        candidate: ScanCandidate,
        generation: Long,
    ): ScanDiagnostic =
        ScanDiagnostic(candidate, "Tuner resource lostによりscan generationを失効しました generation=$generation; TvProvider publishを拒否します")

    companion object {
        // PMT PID集合の根拠はPAT。非PAT SIやCAS接続変更では再計算しない。
        // NITは成立・不成立とも記録し、他の必要表は不成立scopeだけ記録する。
        internal fun scanRequiredTableRecords(status: SiCollectionRequirements.Status): List<String> =
            status.requirements.entries
                .filter { (key, complete) -> key.component == "NIT" || !complete }
                .map { (key, complete) ->
                    "component=${key.component} onid=${key.onid} tsid=${key.tsid} sid=${key.sid} complete=$complete"
                }.sorted()

        internal fun scanServiceSmdRecord(
            key: ServiceKey,
            smd: SmdSemanticFacts,
        ): String =
            "onid=${key.originalNetworkId} tsid=${key.transportStreamId} sid=${key.serviceId} " +
                "smdPresent=${smd.descriptorPresent} smdSyntaxValid=${smd.syntaxValid} " +
                "smdState=${smd.semanticState.wireValue} smdSystem=${smd.broadcastSystem} " +
                "smdSystemManagementId=${smd.systemManagementId}"

        // logcatのUTF-8 bytes上限に対して、4-byte Unicodeでも一片768 bytes以下にする。
        // 結合で原文へ復元可能にし、欠落を伴う先頭文字列の切捨ては行わない。
        private const val SCAN_LOG_FRAGMENT_LENGTH = 192

        internal fun scanLogFragments(text: String): List<String> = text.chunked(SCAN_LOG_FRAGMENT_LENGTH)

        internal fun shouldRefreshPmtFiltersForSection(
            pid: TsPid?,
            targets: Set<ServiceKey> = emptySet(),
        ): Boolean = pid == WellKnownSectionPid.PAT || (targets.isNotEmpty() && pid == WellKnownSectionPid.SDT_BAT)

        // 候補開始時のsnapshotからの増分のみを候補の喪失として扱い、前候補分を混入させない。
        internal fun candidateTransportLossDetail(
            baseline: SectionTransportLossSnapshot,
            current: SectionTransportLossSnapshot,
        ): String? {
            val inputLoss = (current.inputDeliveryLoss - baseline.inputDeliveryLoss).coerceAtLeast(0)
            val overflow = (current.filterOverflow - baseline.filterOverflow).coerceAtLeast(0)
            return if (inputLoss == 0 && overflow == 0) {
                null
            } else {
                "candidateInputDeliveryLoss=$inputLoss candidateFilterOverflow=$overflow"
            }
        }

        internal fun <T> acquireFinalSnapshotUnlessCancelled(
            cancelled: AtomicBoolean,
            attempt: () -> T?,
            waitForRetry: () -> Unit,
        ): T? {
            while (!cancelled.get()) {
                val snapshot = attempt()
                if (snapshot != null || cancelled.get()) return snapshot.takeUnless { cancelled.get() }
                waitForRetry()
            }
            return null
        }

        // 実運用と境界試験で最終snapshot再試行の同一経路を使用する。
        // 時計とsnapshot応答だけを注入し、実行時の状態・workerは追加しない。
        @Suppress("LongParameterList")
        internal fun <T> acquireFinalSnapshotWithinPolicy(
            policy: SiCollectionPolicy,
            finalizationStartedAt: Long,
            cancelled: AtomicBoolean,
            nowMs: () -> Long,
            attempt: () -> T?,
            sleep: (Long) -> Unit,
        ): T? {
            val finalDeadline = finalizationStartedAt + policy.finalSnapshotWaitMs
            return acquireFinalSnapshotUnlessCancelled(
                cancelled,
                attempt = {
                    check(shouldStartFinalSiSnapshot(nowMs(), finalDeadline)) {
                        "section filter停止後の最終SI snapshotを有限期限内に取得できません"
                    }
                    attempt()
                },
                waitForRetry = {
                    val sleepMs = finalSiSnapshotRetrySleepMs(nowMs(), finalDeadline, policy.pollIntervalMs)
                    check(sleepMs != null) {
                        "section filter停止後の最終SI snapshotを有限期限内に取得できません"
                    }
                    sleep(sleepMs)
                },
            )
        }

        internal fun setupTuneFailure(
            summary: String,
            resultCode: Int,
            sdkDetail: String,
        ): ScanTerminal =
            ScanTerminal(
                ScanTerminalOutcome.TUNE_REJECTED,
                "$summary（結果コード=$resultCode）。",
                failureDetail = sdkDetail,
            )

        internal fun setupVisibilityCommitFailure(error: Throwable): ScanTerminal =
            ScanTerminal(
                ScanTerminalOutcome.INTERNAL_FAILURE,
                "チャンネルの初期可視化に失敗しました。",
                failureDetail = error.message?.takeUnless(String::isBlank) ?: error.javaClass.name,
            )

        // setup scanのcatch経路と境界試験で同じ終端理由を共有する。
        internal fun setupScanInternalFailure(error: Exception): ScanTerminal =
            ScanTerminal(
                ScanTerminalOutcome.INTERNAL_FAILURE,
                "設定スキャンの内部処理に失敗しました。",
                failureDetail = error.message?.takeUnless(String::isBlank) ?: error.javaClass.name,
            )

        private val DEFAULT_SI_POLICY = SiCollectionPolicy()

        // ARIB TR-B15 4.6-E1 第2分冊 表12-6、§12.5/12.6：
        // NIT再送周期上限20秒×調整1.1×Section間隔上限2＝44秒。
        // 旧版のSection送出上限から導いた収集上限であり、
        // 現行8.10版の同条文照合・実機での原因確定は別途必要。
        // 初回BS設定スキャンのみ適用し、最終snapshot待機予算は維持する。
        internal fun setupScanCollectionPolicy(kind: ScanCandidateKind): SiCollectionPolicy =
            if (kind == ScanCandidateKind.ISDB_S_BS) {
                DEFAULT_SI_POLICY.copy(maxWaitMs = 44_000L)
            } else {
                DEFAULT_SI_POLICY
            }

        private fun setupPublicationFailureTerminal(failures: List<TvProviderWriter.Diagnostic>): ScanTerminal? =
            if (failures.isEmpty()) {
                null
            } else {
                ScanTerminal(
                    ScanTerminalOutcome.INTERNAL_FAILURE,
                    "スキャン結果の登録に失敗しました（エラー${failures.size}件）。",
                    failures,
                )
            }

        internal fun initialScanTerminal(
            cancelled: Boolean,
            resourceLost: Boolean,
            terminalFailure: ScanTerminal?,
        ): ScanTerminal =
            when {
                cancelled -> ScanTerminal(ScanTerminalOutcome.CANCELLED)
                resourceLost -> ScanTerminal(ScanTerminalOutcome.RESOURCE_LOST)
                else -> terminalFailure ?: ScanTerminal(ScanTerminalOutcome.COMPLETED)
            }

        internal fun finalizeSiCollectionOutcome(
            outcome: SiCollectionOutcome,
            finalSnapshotComplete: Boolean,
            finalRegistrationReadyServices: Int,
        ): SiCollectionOutcome =
            when (outcome) {
                SiCollectionOutcome.CANCELLED,
                SiCollectionOutcome.RESOURCE_LOST,
                SiCollectionOutcome.SIGNAL_UNAVAILABLE,
                -> {
                    outcome
                }

                SiCollectionOutcome.COMPLETE -> {
                    when {
                        finalSnapshotComplete -> SiCollectionOutcome.COMPLETE
                        finalRegistrationReadyServices > 0 -> SiCollectionOutcome.TIMEOUT_PARTIAL
                        else -> SiCollectionOutcome.INCOMPLETE_NO_REGISTRATION_READY_SERVICE
                    }
                }

                SiCollectionOutcome.STABLE_PARTIAL -> {
                    when {
                        finalSnapshotComplete -> SiCollectionOutcome.COMPLETE
                        finalRegistrationReadyServices > 0 -> SiCollectionOutcome.STABLE_PARTIAL
                        else -> SiCollectionOutcome.INCOMPLETE_NO_REGISTRATION_READY_SERVICE
                    }
                }

                SiCollectionOutcome.TIMEOUT_PARTIAL,
                SiCollectionOutcome.INCOMPLETE_NO_REGISTRATION_READY_SERVICE,
                -> {
                    if (finalRegistrationReadyServices > 0) {
                        SiCollectionOutcome.TIMEOUT_PARTIAL
                    } else {
                        SiCollectionOutcome.INCOMPLETE_NO_REGISTRATION_READY_SERVICE
                    }
                }
            }

        internal fun shouldStartSiSnapshot(
            elapsedMs: Long,
            policy: SiCollectionPolicy,
        ): Boolean = elapsedMs < policy.maxWaitMs

        internal fun shouldStartFinalSiSnapshot(
            nowMs: Long,
            finalDeadlineMs: Long,
        ): Boolean = nowMs < finalDeadlineMs

        internal fun finalSiSnapshotRetrySleepMs(
            nowMs: Long,
            finalDeadlineMs: Long,
            pollIntervalMs: Long,
        ): Long? {
            val remainingMs = finalDeadlineMs - nowMs
            return remainingMs.takeIf { it > 0L }?.let { minOf(pollIntervalMs, it) }
        }

        private fun signalUnavailableEventName(event: Int?): String =
            when (event) {
                OnTuneEventListener.SIGNAL_NO_SIGNAL -> "SIGNAL_NO_SIGNAL"
                OnTuneEventListener.SIGNAL_LOST_LOCK -> "SIGNAL_LOST_LOCK"
                else -> "UNKNOWN($event)"
            }

        internal fun signalUnavailableDiagnostic(
            event: Int?,
            generation: Long,
            elapsedMs: Long,
        ): String {
            val reason =
                when (event) {
                    OnTuneEventListener.SIGNAL_NO_SIGNAL -> "scan候補の信号にロックできませんでした"
                    OnTuneEventListener.SIGNAL_LOST_LOCK -> "scan候補の信号ロックを失いました"
                    else -> "scan候補の信号状態が利用不能です"
                }
            return "$reason generation=$generation event=${signalUnavailableEventName(event)}; " +
                "未完了SI snapshotはpublishへ使用しません elapsedMs=$elapsedMs"
        }

        // 収集ループと試験が同じ終了条件を使用し、待機継続はnullで表す。
        @Suppress("LongParameterList")
        internal fun collectionOutcome(
            discoveryComplete: Boolean,
            elapsedMs: Long,
            stableForMs: Long,
            registrationReadyServices: Int,
            policy: SiCollectionPolicy,
            allowStablePartial: Boolean = true,
        ): SiCollectionOutcome? =
            when {
                discoveryComplete && elapsedMs >= policy.minWaitMs && stableForMs >= policy.stableWaitMs -> {
                    SiCollectionOutcome.COMPLETE
                }

                allowStablePartial && elapsedMs >= policy.minWaitMs && registrationReadyServices > 0 &&
                    stableForMs >= policy.stableWaitMs -> {
                    SiCollectionOutcome.STABLE_PARTIAL
                }

                elapsedMs >= policy.maxWaitMs && registrationReadyServices > 0 -> {
                    SiCollectionOutcome.TIMEOUT_PARTIAL
                }

                elapsedMs >= policy.maxWaitMs -> {
                    SiCollectionOutcome.INCOMPLETE_NO_REGISTRATION_READY_SERVICE
                }

                else -> {
                    null
                }
            }
    }
}

internal fun tunerPriorityHintUseCase(purpose: ScanPurpose): Int =
    when (purpose) {
        ScanPurpose.SETUP_SCAN -> TvInputService.PRIORITY_HINT_USE_CASE_TYPE_SCAN

        ScanPurpose.BOOT_EPG_SYNC,
        ScanPurpose.PERIODIC_EPG_REFRESH,
        ScanPurpose.BACKGROUND_MAINTENANCE,
        -> TvInputService.PRIORITY_HINT_USE_CASE_TYPE_BACKGROUND
    }
