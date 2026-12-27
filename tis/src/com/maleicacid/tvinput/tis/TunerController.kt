package com.maleicacid.tvinput.tis

import android.content.Context
import android.media.tv.TvContract
import android.media.tv.TvInputService
import android.media.tv.tuner.Tuner
import android.media.tv.tuner.filter.Filter
import android.media.tv.tuner.filter.FilterCallback
import android.media.tv.tuner.filter.FilterEvent
import android.media.tv.tuner.filter.SectionEvent
import android.media.tv.tuner.filter.SectionSettingsWithSectionBits
import android.media.tv.tuner.filter.TsFilterConfiguration
import android.media.tv.tuner.frontend.Atsc3PlpInfo
import android.media.tv.tuner.frontend.FrontendInfo
import android.media.tv.tuner.frontend.FrontendSettings
import android.media.tv.tuner.frontend.FrontendStatus
import android.media.tv.tuner.frontend.IsdbsFrontendSettings
import android.media.tv.tuner.frontend.IsdbtFrontendSettings
import android.media.tv.tuner.frontend.OnTuneEventListener
import android.media.tv.tuner.frontend.ScanCallback
import android.net.Uri
import android.os.SystemClock
import android.util.Log
import android.view.Surface
import com.maleicacid.tvinput.aribsi.AribElementaryStream
import com.maleicacid.tvinput.aribsi.CaMetadata
import com.maleicacid.tvinput.aribsi.NativeAribCaptionFactParser
import com.maleicacid.tvinput.aribsi.NativeSiException
import com.maleicacid.tvinput.aribsi.NativeSiFailureReason
import com.maleicacid.tvinput.aribsi.ProviderDataBridge
import com.maleicacid.tvinput.aribsi.SectionIngestController
import com.maleicacid.tvinput.aribsi.ServiceRegistrationSnapshot
import com.maleicacid.tvinput.aribsi.SiIngestResult
import com.maleicacid.tvinput.aribsi.WellKnownSectionPid
import com.maleicacid.tvinput.aribsi.generated.CurrentPatPmtPid
import com.maleicacid.tvinput.common.CaptionTimestamp
import com.maleicacid.tvinput.common.FrequencyHz
import com.maleicacid.tvinput.common.LogTags
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.common.StreamSelector
import com.maleicacid.tvinput.common.StreamSelectorType
import com.maleicacid.tvinput.common.TsPid
import com.maleicacid.tvinput.db.ChannelRecord
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CountDownLatch
import java.util.concurrent.ExecutionException
import java.util.concurrent.RejectedExecutionException
import java.util.concurrent.TimeUnit

/** Framework TunerのcloseFrontend()/close()が一回限りで失敗した後は、同じSDK instanceへの再投入は不可能。 */
internal class TunerOneShotCloseFailure(
    cause: Throwable,
) : IllegalStateException("Tuner解放失敗で資源解放未確定（Framework one-shot）", cause)

/** 連続する同一CAS失敗の初回と二倍間隔の集約点だけを記録する。 */
internal fun shouldLogCasDiagnosticOccurrence(count: Long): Boolean = count > 0L && (count and (count - 1L)) == 0L

/** ライブ視聴、スキャン、録画向けの Tuner 制御層。 */
@Suppress(
    // Android Tuner資源の単一ownerとして状態遷移を直列化するため、機械的な責務分割は行わない。
    "LargeClass",
    "TooManyFunctions",
    // 初回の生成と設定走査中のSDK操作では中止の適用範囲が異なる。
    "LongParameterList",
)
class TunerController(
    private val context: Context,
    private val inputId: String,
    private val useCase: Int = TvInputService.PRIORITY_HINT_USE_CASE_TYPE_LIVE,
    sessionId: String? = null,
    sessionContext: Context? = null,
    private val isSetupCancelled: () -> Boolean = { false },
    isInitialTunerCancelled: () -> Boolean = isSetupCancelled,
) : AutoCloseable {
    interface SectionFilterHandle : AutoCloseable {
        val pid: TsPid
        val isOpen: Boolean
    }

    data class ResolvedChannel(
        val uri: Uri?,
        val inputId: String,
        val serviceKey: ServiceKey,
        val serviceType: Int,
        val displayName: String,
        val displayNumber: String,
        val deliverySystem: String,
        val frequencyHz: FrequencyHz,
        val streamSelector: StreamSelector,
        val physicalChannel: Int?,
        val backendHint: String?,
        val satelliteBand: String? = null,
    )

    data class TuneOutcome(
        val success: Boolean,
        val resultCode: Int,
        val channel: ResolvedChannel?,
        val generation: Long,
        val message: String = "",
    )

    data class AvStreamSelection(
        val serviceKey: ServiceKey,
        val pcrPid: TsPid?,
        val video: AribElementaryStream?,
        val audio: AribElementaryStream?,
        val subtitle: AribElementaryStream? = null,
        val superimpose: AribElementaryStream? = null,
        val audioChannelConfiguration: String? = null,
        val audioDualMono: Boolean? = null,
        val dualMonoPresentation: PlaybackPipeline.DualMonoPresentation = PlaybackPipeline.DualMonoPresentation.MAIN,
    )

    data class TisTrack(
        val id: String,
        val type: Int,
        val pid: TsPid,
        val streamType: Int,
        val componentTag: Int?,
        val componentType: Int?,
        val language: String?,
        val dataComponentId: Int? = null,
        val captionServiceKind: String? = null,
        val captionLanguageId: Int? = null,
        val automaticPresentationOnReception: Boolean? = null,
        val audioPresentation: PlaybackPipeline.DualMonoPresentation? = null,
        internal val captionFactParser: NativeAribCaptionFactParser? = null,
        internal val captionInput: PlaybackPipeline.CaptionInput? = null,
    ) {
        internal fun subtitleIntent(): SubtitleIntent? {
            val input = captionInput
            val languageId = captionLanguageId
            return if (input != null && languageId != null) SubtitleIntent(input.stream, languageId, input) else null
        }

        internal fun matchesSubtitleIntent(wanted: SubtitleIntent?): Boolean =
            wanted != null && captionLanguageId == wanted.languageId &&
                captionInput?.let { it === wanted.input && it.isCurrent } == true
    }

    internal data class SubtitleIntent(
        val stream: AribElementaryStream,
        val languageId: Int,
        val input: PlaybackPipeline.CaptionInput?,
    ) {
        fun currentStream(streams: List<AribElementaryStream>): AribElementaryStream? =
            if (input?.isCurrent != false) streams.firstOrNull { it.sameCaptionSource(stream) } else null

        fun awaitsManagement(): Boolean = input?.languages?.isEmpty() ?: true
    }

    private data class SectionFilterArtifact(
        val filter: Filter,
        var started: Boolean = false,
    )

    private enum class SectionReadFault {
        MALFORMED,
        OVERSIZED,
        INCOMPLETE_DRAIN,
        READ_ERROR,
        SHORT_READ,
    }

    private class PendingSectionLoss(
        val filter: Filter,
        val tableId: Int?,
        val fault: SectionReadFault?,
        var count: Int = 0,
        var lastDropNs: Long? = null,
    )

    @Suppress("TooGenericExceptionCaught", "MaxLineLength")
    private inner class TunerSectionFilterHandle(
        override val pid: TsPid,
        private val artifacts: MutableList<SectionFilterArtifact>,
        val generation: Long,
        // 現行ECM登録の診断用投影。初回start内の通知だけは取得用途で初期化し、配送判断には使用しない。
        @Volatile var ecmDiagnosticRole: Boolean = false,
    ) : SectionFilterHandle {
        @Volatile private var closing = false
        val isStale: Boolean get() = closing || generation != tuneGeneration
        val isClosed: Boolean get() = artifacts.isEmpty()
        override val isOpen: Boolean get() = !closing && artifacts.isNotEmpty() && artifacts.all { it.started }

        private val pendingLosses = mutableListOf<PendingSectionLoss>()

        fun enqueueInputDeliveryLoss(
            filter: Filter,
            tableId: Int? = null,
            actual: Boolean = false,
            fault: SectionReadFault? = null,
        ) {
            // transport診断が区別する表だけを別扱いし、同じFilterの他の拒否はまとめる。
            val diagnosticTable = if (actual || (pid == TsPid.SDT_BAT && tableId == SDT_OTHER)) tableId else null
            synchronized(pendingLosses) {
                if (released || closing) return
                val schedule = pendingLosses.isEmpty()
                val loss =
                    pendingLosses.firstOrNull { it.filter === filter && it.tableId == diagnosticTable && it.fault == fault }
                        ?: PendingSectionLoss(filter, diagnosticTable, fault).also { pendingLosses.add(it) }
                loss.count++
                if (actual) loss.lastDropNs = System.nanoTime()
                if (schedule) {
                    try {
                        sectionExecutor.executeControl { recordPendingInputDeliveryLosses() }
                    } catch (error: RuntimeException) {
                        pendingLosses.clear()
                        throw error
                    }
                }
            }
        }

        private fun recordPendingInputDeliveryLosses() {
            val losses = synchronized(pendingLosses) { pendingLosses.toList().also { pendingLosses.clear() } }
            for (loss in losses) {
                if (released || !isCurrentSectionFilter(pid, generation, loss.filter)) continue
                val ingest = sectionIngestController
                if (loss.fault != null) {
                    recordRejectedRead(pid, loss.fault, loss.count)
                }
                val deliveryRejected =
                    loss.fault == null || loss.fault == SectionReadFault.READ_ERROR || loss.fault == SectionReadFault.SHORT_READ
                if (deliveryRejected && ingest?.recordInputDeliveryLoss(pid, loss.tableId, loss.count, loss.lastDropNs) == true) {
                    logFirstActualDeliveryLoss(ingest.actualDeliveryLossDiagnostic(), generation)
                }
            }
        }

        fun beginClose() {
            synchronized(sectionAdmissionLock) { closing = true }
        }

        override fun close(): Unit =
            callOnController {
                beginClose()
                val remainingSources = sectionFilters[pid].orEmpty().filterNot { source -> artifacts.any { it.filter === source } }
                if (remainingSources.isEmpty()) sectionFilters.remove(pid) else sectionFilters[pid] = remainingSources
                var failure: RuntimeException? = null

                fun retain(error: RuntimeException) {
                    val primary = failure
                    if (primary == null) {
                        failure = error
                    } else if (primary !== error) {
                        primary.addSuppressed(error)
                    }
                }
                val iterator = artifacts.iterator()
                while (iterator.hasNext()) {
                    val artifact = iterator.next()
                    if (artifact.started) {
                        try {
                            val result = artifact.filter.stop()
                            check(result == Tuner.RESULT_SUCCESS) { "section filter stopに失敗しました pid=$pid result=$result" }
                            artifact.started = false
                        } catch (error: RuntimeException) {
                            retain(error)
                        }
                    }
                    try {
                        artifact.filter.close()
                        sectionFilterReturnedAtNanos = System.nanoTime()
                        iterator.remove()
                    } catch (error: RuntimeException) {
                        retain(error)
                    }
                }
                failure?.let { throw it }
            }

        override fun toString(): String =
            "TunerSectionFilterHandle(pid=$pid, generation=$generation, filters=${artifacts.size}, closing=$closing)"
    }

    internal sealed class InitialSectionFailure(
        message: String,
        cause: IllegalStateException? = null,
    ) : IllegalStateException(message, cause) {
        // 個々の解放時の診断とは別に、初期化全体の巻き戻し結果を伝える。
        var rollbackCompleted = false
    }

    internal class SectionOpenDenied(
        val pid: TsPid,
        val attemptStartedAtNanos: Long,
    ) : InitialSectionFailure("section openFilterがnullを返しました pid=$pid") {
        fun deniedPids(): Set<TsPid> =
            setOf(pid) +
                suppressed
                    .filterIsInstance<SectionOpenDenied>()
                    .flatMap { it.deniedPids() }

        // 同じ更新内で複数の取得が拒否されても、解放失敗とは区別する。
        fun lastCleanDenial(): SectionOpenDenied? {
            var latest = this
            for (failure in suppressed) {
                val denial = (failure as? SectionOpenDenied)?.lastCleanDenial() ?: return null
                if (denial.attemptStartedAtNanos - latest.attemptStartedAtNanos > 0) latest = denial
            }
            return latest
        }
    }

    internal class InitialSectionSetupFailed(
        message: String,
        cause: IllegalStateException? = null,
    ) : InitialSectionFailure(message, cause)

    private class UnavailableSectionFilterHandle(
        override val pid: TsPid,
        private val reason: String,
    ) : SectionFilterHandle {
        override val isOpen: Boolean get() = false

        override fun close() = Unit

        override fun toString(): String = "UnavailableSectionFilterHandle(pid=$pid, reason=$reason)"
    }

    private val sectionAdmissionLock = Any()
    private var reserveActualSlots = false

    private val sectionExecutor =
        ControllerSerialExecutor(
            "maleicacid-tis-controller-$inputId",
            maxPendingDataTasks = (SECTION_FILTER_BUFFER_BYTES / SectionFilterPolicy.MAX_SECTION_EVENT_BYTES).toInt(),
        )
    private val controllerControlExecutor =
        java.util.concurrent.Executor { task -> sectionExecutor.executeControl(task) }

    internal fun beginSectionWindow(): ControllerSerialExecutor.MetricsWindow = sectionExecutor.beginMetricsWindow()

    internal fun finishSectionMetricsWindow(window: ControllerSerialExecutor.MetricsWindow): String =
        sectionExecutor.finishMetricsWindow(window)

    // Framework callbackはここで即時実行し、SectionEventのpayloadを先にdrainする.
    // parser/state mutationだけをcontroller data classへ非同期に渡して、未読eventをqueueへ残さない。
    private val filterCallbackExecutor = java.util.concurrent.Executor { task -> task.run() }

    @Volatile private var released = false

    private fun <T> callOnController(
        cleanup: Boolean = false,
        block: () -> T,
    ): T {
        if (sectionExecutor.isOwnerThread()) return block()
        check(!released) { "TunerController は解放済みです inputId=$inputId" }
        return try {
            sectionExecutor.submitControl(cleanup = cleanup, block = block).get()
        } catch (error: InterruptedException) {
            propagateControllerBlockingFailure(error)
        } catch (error: ExecutionException) {
            propagateControllerBlockingFailure(error)
        } catch (error: RejectedExecutionException) {
            propagateControllerBlockingFailure(error)
        }
    }

    private inner class EcmDeliveryTiming(
        private val pid: TsPid,
        private val generation: Long,
        val readNs: Long,
        private val readStatus: String,
        private val roleAtRead: Boolean,
    ) {
        var enqueueNs = 0L
        var decisionNs = 0L

        fun logAdmissionAtRead(accepted: Boolean) {
            if (roleAtRead) logAdmission(accepted, enqueueNs, decisionNs)
        }

        fun logMissingAdmissionAtDispatch() {
            if (roleAtRead) return
            // 読取時は別用途でも、実配送がECMなら受付成功を同じreadNsで対応付ける。
            val (enqueued, decided) = synchronized(sectionAdmissionLock) { enqueueNs to decisionNs }
            logAdmission(true, enqueued, decided)
        }

        private fun logAdmission(
            accepted: Boolean,
            enqueued: Long,
            decided: Long,
        ) {
            Log.d(
                LogTags.TIS,
                "ECM_FILTER_DELIVERY sessionId=$tvInputSessionId tuneGeneration=$generation " +
                    "pid=${pid.value} readNs=$readNs enqueueNs=$enqueued decisionNs=$decided " +
                    "accepted=$accepted readStatus=$readStatus",
            )
        }
    }

    private fun postOnControllerData(
        handle: TunerSectionFilterHandle,
        section: ControllerSerialExecutor.LiveSection = ControllerSerialExecutor.LiveSection.OTHER,
        onRejected: () -> Unit,
        ecmTiming: EcmDeliveryTiming? = null,
        block: () -> Unit,
    ) {
        if (released) return
        val result =
            runCatching {
                synchronized(sectionAdmissionLock) {
                    if (handle.isStale) return
                    if (ecmTiming != null) ecmTiming.enqueueNs = System.nanoTime()
                    try {
                        sectionExecutor.executeData(live = if (reserveActualSlots) section else null) {
                            if (!released) {
                                runCatching(block).onFailure { error ->
                                    Log.w(LogTags.TIS, "section data処理に失敗しました inputId=$inputId", error)
                                }
                            }
                        }
                    } finally {
                        // ownerの先行実行時も、受付時刻は既存の受付lockを解放する前に確定する。
                        if (ecmTiming != null) ecmTiming.decisionNs = System.nanoTime()
                    }
                }
            }
        result.onFailure { error ->
            onRejected()
            if (!released && error !is DataCapacityExceededException) {
                Log.w(LogTags.TIS, "drain済みsection dataの投入を拒否しました inputId=$inputId", error)
            }
        }
        // 受付結果のログはadmission lockを持たず、既存の拒否集計後に出す。
        ecmTiming?.logAdmissionAtRead(result.isSuccess)
    }

    private fun propagateControllerBlockingFailure(error: Exception): Nothing {
        if (error is InterruptedException) Thread.currentThread().interrupt()
        val failure =
            when (error) {
                is InterruptedException -> {
                    RuntimeException("TunerControllerのexecutor待機が割り込まれました inputId=$inputId", error)
                }

                is ExecutionException -> {
                    when (val cause = error.cause ?: error) {
                        is RuntimeException -> cause
                        is Error -> cause
                        else -> RuntimeException(cause)
                    }
                }

                is RejectedExecutionException -> {
                    IllegalStateException("TunerController executor は停止済みです inputId=$inputId", error)
                }

                else -> {
                    error
                }
            }
        throw failure
    }

    private val sectionFilterHandles = LinkedHashMap<TsPid, SectionFilterHandle>()

    @Volatile internal var hasSectionFilterLease = false
        private set

    @Volatile internal var sectionFilterOpenInFlight = false
        private set

    @Volatile internal var sectionFilterReturnedAtNanos: Long? = null
        private set

    // 配送許可sourceだけを保持する。closing中の資源所有はsectionFilterHandlesに残る。
    private val sectionFilters = LinkedHashMap<TsPid, List<Filter>>()
    private val dynamicPmtPids = linkedSetOf<TsPid>()
    private val dynamicEcmPids = linkedSetOf<TsPid>()
    private val dynamicEmmPids = linkedSetOf<TsPid>()
    private val failedDynamicPmtPids = linkedSetOf<TsPid>()
    private val failedDynamicEcmPids = linkedSetOf<TsPid>()
    private val failedDynamicEmmPids = linkedSetOf<TsPid>()

    // scanのSection通知はこのowner上で、同じ選局の固定対象を使ってPMTとEITを選ぶ。
    internal var sectionFilterTargets: Set<ServiceKey> = emptySet()
        private set
    private var requestedEitPids = listOf(TsPid.EIT)
    private val collectingEpg: Boolean get() = currentTune?.uri == null && sectionFilterTargets.isNotEmpty()
    private val optionalSatelliteEit: Boolean get() = currentTune?.uri != null || eitPfActualOnly
    private var eitPfActualOnly = false
    private val failedEitPids = linkedSetOf<TsPid>()
    private val sectionPidsDeniedByTuner = mutableSetOf<TsPid>()
    private val casWarningCounts = linkedMapOf<String, Long>()
    private var casWarningGeneration = -1L
    private val captionInputs = ConcurrentHashMap<TsPid, PlaybackPipeline.CaptionInput>()

    @Volatile private var onCaptionInputStartedCallback: ((Long, PlaybackPipeline.CaptionInput) -> Unit)? = null

    private class CaptionPmt(
        val pid: TsPid,
        val section: ByteArray?,
        val sources: Map<TsPid, AribElementaryStream>,
    )

    @Volatile private var lastCheckedCaptionPmt: CaptionPmt? = null

    @Volatile private var latestBroadcastClockAuthority: AribBroadcastClock.AuthoritySample? = null

    @Volatile private var broadcastClockGenerationExhausted = false

    @Volatile private var sectionIngestController: SectionIngestController? = null
    private var casController: CasController? = null

    // 同じownerから受理したPIDだけを渡す。nullはSectionでないCAS接続状態変更。
    private var onSectionIngestedCallback: ((TsPid?, ServiceRegistrationSnapshot?, Long) -> Unit)? = null
    private var onTunerResourceLostCallback: ((Long) -> Unit)? = null
    private var onTuneEventCallback: ((Long, Int) -> Unit)? = null
    private var onBroadcastClockUpdatedCallback: (() -> Unit)? = null
    private val tvInputSessionId: String? = normalizedTvInputSessionId(sessionId)

    // Android 15 Tuner.close()は失敗時もone-shot。再closeのno-opを解放成功と見なさない。
    private var tunerCloseFailure: Throwable? = null
    private var tuner: Tuner? = if (isInitialTunerCancelled()) null else createTuner()

    // 直近のSDK frontend type要求（scan/tune実行前にも記録）。実リースの取得事実ではない。
    private var frontendLeaseType: Int? = null
    private var currentTune: ResolvedChannel? = null
    private var frontendLocked = false
    private var frontendLockInterrupted = false
    private var sameTransportPmtWarmup = false
    private var attemptedEarlyPmtPid: TsPid? = null
    private var earlyPmtPid: TsPid? = null

    @Volatile private var tuneAccepted = false

    private fun logFirstActualDeliveryLoss(
        diagnostic: String,
        generation: Long,
    ) {
        Log.d(
            LogTags.TIS,
            "SI_ACTUAL_DELIVERY_LOSS inputId=$inputId sessionId=$tvInputSessionId " +
                "tuneGeneration=$generation $diagnostic",
        )
    }

    @Volatile private var tuneGeneration: Long = 0L
    private var streamIdDiscovery: StreamIdDiscoveryOperation? = null
    private val sectionShortReadCounters = linkedMapOf<TsPid, Int>()
    private val sectionReadErrorCounters = linkedMapOf<TsPid, Int>()
    private val sectionMalformedCounters = linkedMapOf<TsPid, Int>()
    private val sectionOversizedCounters = linkedMapOf<TsPid, Int>()
    private val playbackPipeline =
        PlaybackPipeline(
            inputId,
            tvInputSessionId,
            sessionContext,
            openCaptionInput = ::beginCaptionInput,
            captionInputAllowed = ::captionInputAllowed,
        )

    // SDK操作の発行前だけを判定する。取得済みの所有記録と解放は中止後も続ける。
    private inline fun <T> beginSetupSdkOperation(operation: () -> T): T? {
        if (isSetupCancelled()) return null
        return operation()
    }

    // close成功後の再生成失敗は次の公開操作で再試行する。閉鎖済みinstanceは再利用しない。
    private fun availableTuner(): Tuner? {
        if (tunerCloseFailure != null) return null
        return tuner ?: beginSetupSdkOperation { createTuner() }?.also { tuner = it }
    }

    @Suppress("TooGenericExceptionCaught", "MaxLineLength")
    private fun createTuner(): Tuner? {
        var created: Tuner? = null
        return try {
            val instance = Tuner(context, tvInputSessionId, useCase)
            created = instance
            beginSetupSdkOperation {
                instance.setResourceLostListener(controllerControlExecutor) { callbackTuner ->
                    if (callbackTuner === tuner && !released) handleTunerResourceLostOnController()
                }
            }
            instance
        } catch (error: RuntimeException) {
            runCatching { created?.close() }.exceptionOrNull()?.let { cleanup ->
                tunerCloseFailure = cleanup
                if (cleanup !== error) error.addSuppressed(cleanup)
            }
            Log.w(LogTags.TIS, "Tuner を利用できません inputId=$inputId tvInputSessionId=$tvInputSessionId useCase=$useCase", error)
            null
        }
    }

    @Suppress("MaxLineLength")
    fun setSectionIngestController(controller: SectionIngestController?) =
        callOnController {
            clearCaptionInputs()
            sectionIngestController = controller
        }

    // 所有者・世代・終了状態を同じ配送境界で照合し、無効なcallbackを入口で捨てる。
    @Suppress("ComplexCondition")
    fun setCasController(controller: CasController?) =
        callOnController {
            casController?.setOnConnectionChanged(null)
            casController = controller
            controller?.setOwnerDispatcher { action ->
                try {
                    sectionExecutor.executeControl {
                        if (!released && casController === controller) action()
                    }
                } catch (failure: RejectedExecutionException) {
                    if (!released) Log.w(LogTags.TIS, "MediaCas通知をcontrollerへ配送できません", failure)
                }
            }
            controller?.setOnConnectionChanged { generation, change ->
                if (!released && casController === controller && tuneAccepted && generation == tuneGeneration) {
                    handleCasConnectionChangeOnController(change, generation)
                }
            }
        }

    // 各解放処理の例外を診断へ残し、通知後も既存controllerで解放の再試行を受け付ける。
    @Suppress("TooGenericExceptionCaught")
    private fun handleCasConnectionChangeOnController(
        change: CasController.ConnectionChange,
        generation: Long,
    ) {
        val refresh =
            when (change) {
                CasController.ConnectionChange.READY, CasController.ConnectionChange.KEY_STATE_CHANGED -> true
                else -> false
            }
        if (refresh) {
            onSectionIngestedCallback?.invoke(null, null, generation)
            return
        }
        try {
            finishUnavailableCasOnController(listOfNotNull(casController?.lastDiagnostic()))
        } catch (failure: Exception) {
            Log.w(LogTags.TIS, "MediaCas資源喪失の後処理に失敗しました generation=$tuneGeneration", failure)
        }
    }

    @Suppress("MaxLineLength")
    fun setOnSectionIngestedCallback(callback: ((TsPid?, ServiceRegistrationSnapshot?, Long) -> Unit)?) =
        callOnController { onSectionIngestedCallback = callback }

    @Suppress("MaxLineLength")
    fun setOnTunerResourceLostCallback(callback: ((Long) -> Unit)?) = callOnController { onTunerResourceLostCallback = callback }

    @Suppress("MaxLineLength")
    fun setOnTuneEventCallback(callback: ((Long, Int) -> Unit)?) = callOnController { onTuneEventCallback = callback }

    @Suppress("MaxLineLength")
    fun setOnBroadcastClockUpdatedCallback(callback: (() -> Unit)?) = callOnController { onBroadcastClockUpdatedCallback = callback }

    fun setPlaybackCallbacks(
        onVideoAvailable: (Long) -> Unit,
        onVideoUnavailable: (PlaybackPipeline.PlaybackUnavailable) -> Unit,
    ) {
        playbackPipeline.setCallbacks(onVideoAvailable, onVideoUnavailable)
    }

    fun setOnVideoFormatDiscoveredCallback(callback: (Long, PlaybackPipeline.VideoFormatInfo) -> Unit) {
        playbackPipeline.setOnVideoFormatDiscoveredCallback(callback)
    }

    fun setOnPlaybackGenerationRestartedCallback(callback: (PlaybackPipeline.PlaybackGenerationRestart) -> Unit) {
        playbackPipeline.setOnPlaybackGenerationRestartedCallback(callback)
    }

    @Suppress("SpreadOperator", "TooGenericExceptionCaught", "MaxLineLength")
    private fun handleTunerResourceLostOnController() {
        val lostGeneration = streamIdDiscovery?.generation ?: tuneGeneration
        // ResourceLost通知の前にFrameworkがFrontend leaseを回収済み。
        frontendLeaseType = null
        try {
            completeResourceLoss(
                invalidate = {
                    if (!tuneAccepted && streamIdDiscovery?.acceptsResourceLoss != true) {
                        false
                    } else {
                        streamIdDiscovery?.loseResources()
                        invalidateTuneOnController()
                        true
                    }
                },
                cleanup = {
                    SectionFilterPolicy.completeCleanup(
                        { playbackPipeline.stop() },
                        { cancelStreamIdDiscoveryOnController() },
                        { closeSectionFiltersOnController() },
                        { casController?.onTunerResourcesReclaimed() },
                    )
                },
                notifyLost = { onTunerResourceLostCallback?.invoke(lostGeneration) },
            )
        } catch (failure: Exception) {
            // callback配送後にprimary/suppressedを診断へ残し、controller executorを維持する。
            Log.w(LogTags.TIS, "resource-lost cleanupに失敗しました inputId=$inputId generation=$lostGeneration", failure)
        }
    }

    private fun armTuneEventListener(
        tunerInstance: Tuner,
        generation: Long,
    ): Boolean =
        onTuneEventCallback == null ||
            runCatching {
                // SDKのRunnableは実行時に現在のlistenerを参照するため、その実行前に登録世代を照合する。
                val generationExecutor =
                    java.util.concurrent.Executor { task ->
                        sectionExecutor.executeControl {
                            if (tunerInstance === tuner && !released && generation == tuneGeneration) task.run()
                        }
                    }
                tunerInstance.setOnTuneEventListener(generationExecutor) { event ->
                    if (tunerInstance === tuner && !released) handleTuneEventOnController(generation, event)
                }
            }.onFailure { error ->
                Log.w(
                    LogTags.TIS,
                    "frontend tune event listener 登録に失敗しました inputId=$inputId generation=$generation",
                    error,
                )
            }.isSuccess

    private fun handleTuneEventOnController(
        generation: Long,
        event: Int,
    ) {
        if (!tuneAccepted || generation != tuneGeneration || currentTune == null) return
        when {
            isSignalUnavailableTuneEvent(event) -> {
                frontendLocked = false
                frontendLockInterrupted = true
                sameTransportPmtWarmup = false
                SectionFilterPolicy.completeCleanup(
                    { playbackPipeline.stop() },
                    { onTuneEventCallback?.invoke(generation, event) },
                    { closeEarlyPmtFilter() },
                )
            }

            event == OnTuneEventListener.SIGNAL_LOCKED -> {
                frontendLocked = true
                onTuneEventCallback?.invoke(generation, event)
            }
        }
    }

    fun setSurface(surface: Surface?) {
        playbackPipeline.setSurface(surface)
        if (surface == null) Log.d(LogTags.TIS, "Surface が解除されました inputId=$inputId sessionId=$tvInputSessionId")
    }

    fun setStreamVolume(volume: Float) {
        playbackPipeline.setVolume(volume)
    }

    fun tuneForLive(
        channelUri: Uri,
        afterOldSectionFiltersClosed: ((ResolvedChannel) -> Unit)? = null,
    ): TuneOutcome =
        callOnController {
            tuneForLiveOnController(
                channelUri,
                afterOldSectionFiltersClosed,
            )
        }

    @Suppress("ReturnCount")
    private fun tuneForLiveOnController(
        channelUri: Uri,
        afterOldSectionFiltersClosed: ((ResolvedChannel) -> Unit)?,
    ): TuneOutcome {
        if (tunerCloseFailure != null) {
            return TuneOutcome(
                false,
                Tuner.RESULT_UNKNOWN_ERROR,
                null,
                tuneGeneration,
                "Tuner.close失敗後は資源解放未確定のため再選局不可",
            )
        }
        val resolved =
            resolveChannel(channelUri).getOrElse { e ->
                resetBeforeTune()
                Log.w(LogTags.TIS, "channel 解決に失敗しました inputId=$inputId uri=$channelUri", e)
                return TuneOutcome(false, Tuner.RESULT_INVALID_ARGUMENT, null, tuneGeneration, e.message.orEmpty())
            }
        return tuneResolvedChannel(
            resolved,
            eitPfActualOnly = false,
            afterOldSectionFiltersClosed = afterOldSectionFiltersClosed?.let { callback -> { callback(resolved) } },
        )
    }

    internal data class BsFrontendSelectionResult(
        val source: BsCandidateSource?,
        val resultCode: Int,
        val message: String = "",
    ) {
        val success: Boolean get() = source != null && resultCode == Tuner.RESULT_SUCCESS
    }

    // 中止時は次のfrontendを要求せず、SDKの選択失敗とは区別する。
    internal fun prepareBsCandidateSource(): BsFrontendSelectionResult? =
        callOnController {
            if (isSetupCancelled()) null else prepareBsCandidateSourceOnController()
        }

    @Suppress("LongMethod", "ReturnCount", "CyclomaticComplexMethod")
    private fun prepareBsCandidateSourceOnController(): BsFrontendSelectionResult? {
        if (tunerCloseFailure != null) {
            return BsFrontendSelectionResult(null, Tuner.RESULT_UNKNOWN_ERROR, "Tuner.close失敗後は資源解放未確定のため再利用不可")
        }
        resetBeforeTune()
        val existingTuner =
            availableTuner()
                ?: return BsFrontendSelectionResult(null, Tuner.RESULT_UNAVAILABLE, "Tunerを利用できません")
        // applyFrontendで選び直す場合は同typeでも旧Demuxを残さない。
        val replacementFailure =
            releaseFrontendBeforeTypeChange(existingTuner, FrontendSettings.TYPE_ISDBS, reselectSpecificFrontend = true)
        if (replacementFailure != null) {
            return BsFrontendSelectionResult(
                null,
                Tuner.RESULT_UNKNOWN_ERROR,
                "BS候補準備前のTuner更新に失敗しました: ${replacementFailure.message}",
            )
        }
        // 解放と再生成の失敗は上で返した。残存Tunerがないのは中止で再生成を省いた場合だけ。
        val tunerInstance = tuner ?: return null
        // 初回でTunerを再生成しなかった場合だけ、既存Frontendを閉じる。
        // 既に再生成したTunerにcloseFrontend()を再発行しない。
        if (tunerInstance === existingTuner) {
            val closeFailure = runCatching { tunerInstance.closeFrontend() }.exceptionOrNull()
            if (closeFailure != null) {
                tunerCloseFailure = closeFailure
                return BsFrontendSelectionResult(
                    null,
                    Tuner.RESULT_UNKNOWN_ERROR,
                    "既存frontendの解放に失敗しました: ${closeFailure.message}",
                )
            }
            frontendLeaseType = null
        }
        val queried = runCatching { beginSetupSdkOperation { tunerInstance.availableFrontendInfos.orEmpty() } }
        val infos =
            queried.getOrElse { error ->
                return BsFrontendSelectionResult(
                    null,
                    Tuner.RESULT_UNKNOWN_ERROR,
                    "利用可能frontend一覧の取得に失敗しました: ${error.message}",
                )
            } ?: return null
        if (isSetupCancelled()) return null
        val capabilities =
            infos.map { info ->
                BsFrontendCapability(
                    frontendId = info.id,
                    isIsdbs = info.type == FrontendSettings.TYPE_ISDBS,
                    supportsStreamIdList =
                        info.statusCapabilities.any {
                            it == FrontendStatus.FRONTEND_STATUS_TYPE_STREAM_IDS
                        },
                )
            }
        val byId = infos.associateBy(FrontendInfo::getId)
        val ordered = BsFrontendSelectionPolicy.orderedCandidates(capabilities)
        if (ordered.isEmpty()) {
            return BsFrontendSelectionResult(null, Tuner.RESULT_UNAVAILABLE, "ISDB-S frontendがありません")
        }
        for (candidate in ordered) {
            val info =
                byId[candidate.frontendId]
                    ?: return BsFrontendSelectionResult(
                        null,
                        Tuner.RESULT_UNKNOWN_ERROR,
                        "frontend一覧と選択候補が一致しません id=${candidate.frontendId}",
                    )
            val result =
                runCatching { beginSetupSdkOperation { tunerInstance.applyFrontend(info) } }.getOrElse { error ->
                    return BsFrontendSelectionResult(
                        null,
                        Tuner.RESULT_UNKNOWN_ERROR,
                        "frontend適用中に例外が発生しました id=${candidate.frontendId}: ${error.message}",
                    )
                } ?: return null
            if (result == Tuner.RESULT_UNAVAILABLE) continue
            if (result != Tuner.RESULT_SUCCESS) {
                return BsFrontendSelectionResult(
                    null,
                    result,
                    "frontend適用に失敗しました id=${candidate.frontendId} result=$result",
                )
            }
            frontendLeaseType = info.type
            if (isSetupCancelled()) return null
            val source = BsFrontendSelectionPolicy.sourceFor(candidate)
            return BsFrontendSelectionResult(source, Tuner.RESULT_SUCCESS)
        }
        return BsFrontendSelectionResult(
            null,
            Tuner.RESULT_UNAVAILABLE,
            "利用可能なISDB-S frontendを確保できません",
        )
    }

    data class StreamIdDiscoveryResult(
        val success: Boolean,
        val streamIds: Set<Int>,
        val resultCode: Int,
        val message: String = "",
        val generation: Long? = null,
        val resourceLost: Boolean = false,
    ) {
        // runtime errorはfrontend capabilityを表さない。成功した現在のscan報告だけを採用する。
        fun candidatesFor(seed: ScanCandidate): List<ScanCandidate> =
            if (success) JapanIsdbScanPlan.explicitBsCandidatesFromScan(seed, streamIds) else emptyList()
    }

    @Suppress("TooGenericExceptionCaught", "MaxLineLength")
    fun discoverIsdbsStreamIds(
        seed: ScanCandidate,
        timeoutMs: Long = BS_STREAM_ID_SCAN_TIMEOUT_MS,
    ): StreamIdDiscoveryResult {
        check(!sectionExecutor.isOwnerThread()) {
            "BS探索の待機はcontroller executor外で実行する必要があります"
        }
        val operation =
            callOnController {
                if (isSetupCancelled()) null else startStreamIdDiscoveryOnController(seed)
            } ?: return StreamIdDiscoveryResult(false, emptySet(), Tuner.RESULT_UNAVAILABLE, "BSスキャンは取消されました")
        val completed =
            try {
                operation.await(timeoutMs)
            } catch (failure: InterruptedException) {
                try {
                    callOnController { if (streamIdDiscovery === operation) cancelStreamIdDiscoveryOnController() }
                } catch (cleanup: Exception) {
                    if (cleanup !== failure) failure.addSuppressed(cleanup)
                } finally {
                    Thread.currentThread().interrupt()
                }
                throw failure
            }
        return callOnController {
            operation.resultWithCleanup(
                completed,
                cleanup = { if (streamIdDiscovery === operation) cancelStreamIdDiscoveryOnController() },
                diagnose = { Log.w(LogTags.TIS, "BS探索失敗後のscan解放を再試行まで保持します", it) },
            )
        }
    }

    // Tuner不在と旧Frontend解放失敗はSDK scan発行前に終了すべき独立した境界。
    // 長いcallback実装を条件分岐で包まず、operationの失敗を確定して即returnする。
    @Suppress("ReturnCount")
    private fun startStreamIdDiscoveryOnController(seed: ScanCandidate): StreamIdDiscoveryOperation? {
        require(seed.kind == ScanCandidateKind.ISDB_S_BS && seed.streamSelector == StreamSelector.NONE)
        if (tunerCloseFailure != null) {
            return StreamIdDiscoveryOperation(tuneGeneration).also {
                it.startFailed(Tuner.RESULT_UNKNOWN_ERROR, "Tuner.close失敗後は資源解放未確定のため再利用不可")
            }
        }
        resetBeforeTune()
        val generation = nextTuneGenerationOrFence()
        tuneGeneration = generation
        val operation = StreamIdDiscoveryOperation(generation)
        val tunerInstance = availableTuner()
        if (tunerInstance == null) {
            operation.startFailed(Tuner.RESULT_UNAVAILABLE, "Tunerを利用できません")
            return operation
        }
        val settings = IsdbsFrontendSettings.builder().setFrequencyLong(seed.frequencyHz.value).build()
        val closeFailure = releaseFrontendBeforeTypeChange(tunerInstance, settings.type)
        if (closeFailure != null) {
            operation.startFailed(Tuner.RESULT_UNKNOWN_ERROR, "BS探索前のfrontend解放に失敗しました: ${closeFailure.message}")
            return operation
        }
        if (isSetupCancelled()) return null
        val activeTuner =
            tuner ?: run {
                operation.startFailed(Tuner.RESULT_UNAVAILABLE, "BS探索前のTuner再作成に失敗しました")
                return operation
            }

        fun scan(callback: ScanCallback): Int =
            activeTuner.scan(
                settings,
                Tuner.SCAN_TYPE_AUTO,
                controllerControlExecutor,
                callback,
            )

        val callback =
            object : ScanCallback {
                override fun onLocked() {
                    if (streamIdDiscovery !== operation || !operation.active) return
                    beginSetupSdkOperation { operation.continueAfterLock { scan(this) } } ?: run {
                        // 停止に失敗した場合も所有を残し、待機終了時の通常の解放経路で再試行する。
                        runCatching { cancelStreamIdDiscoveryOnController() }
                            .onFailure { Log.w(LogTags.TIS, "中止したBS探索の停止に失敗しました", it) }
                    }
                }

                override fun onUnlocked() = Unit

                override fun onScanStopped() {
                    if (streamIdDiscovery === operation) operation.complete()
                }

                override fun onProgress(percent: Int) {
                    if (streamIdDiscovery === operation) operation.reportProgress(percent)
                }

                @Suppress("DEPRECATION")
                override fun onFrequenciesReported(frequencies: IntArray) = Unit

                override fun onFrequenciesLongReported(frequencies: LongArray) = Unit

                override fun onSymbolRatesReported(rate: IntArray) = Unit

                override fun onPlpIdsReported(plpIds: IntArray) = Unit

                override fun onGroupIdsReported(groupIds: IntArray) = Unit

                override fun onInputStreamIdsReported(inputStreamIds: IntArray) {
                    if (streamIdDiscovery === operation) operation.reportIds(inputStreamIds)
                }

                override fun onDvbsStandardReported(dvbsStandard: Int) = Unit

                override fun onDvbtStandardReported(dvbtStandard: Int) = Unit

                override fun onAnalogSifStandardReported(sif: Int) = Unit

                override fun onAtsc3PlpInfosReported(atsc3PlpInfos: Array<Atsc3PlpInfo>) = Unit

                override fun onHierarchyReported(hierarchy: Int) = Unit

                override fun onSignalTypeReported(signalType: Int) = Unit

                override fun onModulationReported(modulation: Int) = Unit

                override fun onPriorityReported(isHighPriority: Boolean) = Unit

                override fun onDvbcAnnexReported(dvbcAnnex: Int) = Unit

                override fun onDvbtCellIdsReported(dvbtCellIds: IntArray) = Unit
            }
        return beginSetupSdkOperation {
            streamIdDiscovery = operation
            // scan失敗でもFrameworkがFrontendを取得済みの可能性があるため、呼出前に要求typeを記録する。
            frontendLeaseType = settings.type
            operation.start { scan(callback) }
            operation
        }
    }

    private fun cancelStreamIdDiscoveryOnController() {
        val operation = streamIdDiscovery ?: return
        operation.cancel { tuner?.cancelScanning() ?: Tuner.RESULT_SUCCESS }
        // RFごとのscan終了ではapplyFrontend()で選んだBS frontendを保持する。
        // ここでcloseすると次のRFでTRMが別ISDB-S frontendを割り当て得る。
        streamIdDiscovery = null
    }

    /** 世代と待機結果を一つに保持する。状態変更はcontroller executor、awaitだけ呼出元。 */
    @Suppress("TooManyFunctions", "MaxLineLength")
    internal class StreamIdDiscoveryOperation(
        val generation: Long,
    ) {
        private val terminal = CountDownLatch(1)
        private val ids = linkedSetOf<Int>()

        private enum class Outcome { SCANNING, STOPPED, TIMED_OUT, START_FAILED, CANCELLED, LOST }

        private var outcome = Outcome.SCANNING

        // operationの受信結果と、未解放ownerに対する資源喪失通知は別の寿命を持つ。
        private var resourceLossObserved = false
        private var resultCode = Tuner.RESULT_SUCCESS
        private var message = ""
        private var continuationStarted = false
        val active: Boolean get() = outcome == Outcome.SCANNING
        val acceptsResourceLoss: Boolean get() = !resourceLossObserved && outcome != Outcome.CANCELLED

        @Suppress("MagicNumber")
        fun reportIds(values: IntArray) {
            if (active) values.filterTo(ids) { it in 0..0xfffe }
        }

        fun reportProgress(
            @Suppress("UNUSED_PARAMETER") percent: Int,
        ) = Unit // 進捗は停止通知ではない。

        private fun finish(next: Outcome) {
            if (!active) return
            outcome = next
            terminal.countDown()
        }

        fun complete() {
            finish(Outcome.STOPPED)
        }

        fun continueAfterLock(scan: () -> Int) {
            if (!active || continuationStarted) return
            continuationStarted = true
            start(scan)
        }

        fun start(scan: () -> Int) {
            val result = runCatching(scan)
            val code = result.getOrDefault(Tuner.RESULT_UNKNOWN_ERROR)
            if (result.isFailure || code != Tuner.RESULT_SUCCESS) {
                startFailed(code, result.exceptionOrNull()?.message ?: "Tuner.scanに失敗しました result=$code")
            }
        }

        fun startFailed(
            code: Int,
            detail: String,
        ) {
            if (!active) return
            resultCode = code
            message = detail
            finish(Outcome.START_FAILED)
        }

        fun loseResources() {
            resourceLossObserved = true
            finish(Outcome.LOST)
        }

        fun cancel(stopScan: () -> Int) {
            if (outcome == Outcome.CANCELLED) return
            // 停止通知だけではSDKのcallback登録は残るため、同じTunerの次RFに向けて解除する。
            // STOPPEDに限り、停止済みnative scanのINVALID_STATEでもSDK登録解除を完了扱いにする。
            val stopped = outcome == Outcome.STOPPED
            val result = stopScan()
            check(result == Tuner.RESULT_SUCCESS || (stopped && result == Tuner.RESULT_INVALID_STATE)) {
                "BS scanの解放に失敗しました result=$result"
            }
            finish(Outcome.CANCELLED)
        }

        fun await(timeoutMs: Long): Boolean = terminal.await(timeoutMs.coerceAtLeast(1L), TimeUnit.MILLISECONDS)

        @Suppress("TooGenericExceptionCaught")
        fun resultWithCleanup(
            completed: Boolean,
            cleanup: () -> Unit,
            diagnose: (Exception) -> Unit,
        ): StreamIdDiscoveryResult {
            val result = result(completed)
            try {
                cleanup()
            } catch (failure: Exception) {
                if (!result.resourceLost && outcome != Outcome.START_FAILED) throw failure
                diagnose(failure)
            }
            return result
        }

        fun result(completed: Boolean): StreamIdDiscoveryResult {
            if (!completed) finish(Outcome.TIMED_OUT)
            check(!active) { "BS探索の終端前に結果を取得できません" }
            return when (outcome) {
                Outcome.LOST -> {
                    StreamIdDiscoveryResult(
                        false,
                        emptySet(),
                        Tuner.RESULT_UNAVAILABLE,
                        "TUNER_RESOURCE_LOST",
                        generation,
                        true,
                    )
                }

                Outcome.CANCELLED -> {
                    StreamIdDiscoveryResult(false, emptySet(), Tuner.RESULT_UNAVAILABLE, "BSスキャンは取消されました", generation)
                }

                Outcome.START_FAILED -> {
                    StreamIdDiscoveryResult(false, emptySet(), resultCode, message, generation)
                }

                Outcome.STOPPED -> {
                    StreamIdDiscoveryResult(
                        ids.isNotEmpty(),
                        ids.toSet(),
                        resultCode,
                        if (ids.isEmpty()) "stream ID報告なし" else "",
                        generation,
                    )
                }

                Outcome.TIMED_OUT -> {
                    StreamIdDiscoveryResult(false, emptySet(), resultCode, "スキャンcallback待機が期限を超過しました", generation)
                }

                Outcome.SCANNING -> {
                    error("到達不能なスキャン結果です")
                }
            }
        }
    }

    @Suppress("MaxLineLength")
    fun tuneForScan(
        candidate: ScanCandidate,
        eitPfActualOnly: Boolean = false,
        epgTargets: Set<ServiceKey> = emptySet(),
        afterOldSectionFiltersClosed: (() -> Unit)? = null,
    ): TuneOutcome =
        callOnController {
            if (isSetupCancelled()) return@callOnController cancelledSetupTune()
            tuneForScanOnController(candidate, eitPfActualOnly, afterOldSectionFiltersClosed).also { result ->
                if (result.success) sectionFilterTargets = epgTargets
            }
        }

    private fun cancelledSetupTune() = TuneOutcome(false, Tuner.RESULT_UNAVAILABLE, null, tuneGeneration, "設定スキャン中止")

    private fun tuneForScanOnController(
        candidate: ScanCandidate,
        eitPfActualOnly: Boolean,
        afterOldSectionFiltersClosed: (() -> Unit)?,
    ): TuneOutcome {
        val synthetic =
            ResolvedChannel(
                uri = null,
                inputId = inputId,
                serviceKey = ServiceKey(0, 0, 0),
                serviceType = 0x01,
                displayName = candidate.displayChannel,
                displayNumber = candidate.displayChannel,
                deliverySystem = candidate.deliverySystem,
                frequencyHz = candidate.frequencyHz,
                streamSelector = candidate.streamSelector,
                physicalChannel = candidate.physicalChannel,
                backendHint = candidate.backendHint,
                satelliteBand = candidate.satelliteBand,
            )
        return tuneResolvedChannel(
            synthetic,
            eitPfActualOnly = eitPfActualOnly,
            afterOldSectionFiltersClosed = afterOldSectionFiltersClosed,
        )
    }

    // SDKの既存DemuxはFrontend解放後の自動再接続失敗を公開しない。
    // 異種選局では、解放済みfilterの後にTuner全体を再生成し、次のopenFilterでDemuxを作り直す。
    @Suppress("TooGenericExceptionCaught")
    private fun releaseFrontendBeforeTypeChange(
        tunerInstance: Tuner,
        nextType: Int,
        reselectSpecificFrontend: Boolean = false,
    ): Throwable? =
        runCatching {
            tunerCloseFailure?.let { throw IllegalStateException("Tuner.close失敗後の再試行は禁止", it) }
            if (frontendLeaseType != null && (frontendLeaseType != nextType || reselectSpecificFrontend)) {
                closeTunerAfterFrontendRelease(tunerInstance)
                tuner = null
                frontendLeaseType = null
                tuner = beginSetupSdkOperation { createTuner() ?: error("異種frontend切替後のTuner再生成に失敗しました") }
            }
        }.exceptionOrNull()

    @Suppress("ReturnCount", "MaxLineLength", "LongMethod")
    private fun tuneResolvedChannel(
        channel: ResolvedChannel,
        eitPfActualOnly: Boolean,
        afterOldSectionFiltersClosed: (() -> Unit)? = null,
    ): TuneOutcome {
        if (tunerCloseFailure != null) {
            return TuneOutcome(false, Tuner.RESULT_UNKNOWN_ERROR, channel, tuneGeneration, "Tuner.close失敗後は資源解放未確定のため再選局不可")
        }
        val warmup = canWarmPmtForSameTransport(channel)
        resetBeforeTune()
        val tunerInstance =
            availableTuner()
                ?: return TuneOutcome(false, Tuner.RESULT_UNAVAILABLE, channel, tuneGeneration, "Tuner を利用できません")
        val settings =
            buildFrontendSettings(channel).getOrElse { e ->
                Log.w(LogTags.TIS, "frontend settings 構築に失敗しました channel=$channel", e)
                return TuneOutcome(false, Tuner.RESULT_INVALID_ARGUMENT, channel, tuneGeneration, e.message.orEmpty())
            }
        val closeFailure = releaseFrontendBeforeTypeChange(tunerInstance, settings.type)
        if (closeFailure != null) {
            return TuneOutcome(false, Tuner.RESULT_UNKNOWN_ERROR, channel, tuneGeneration, "frontend解放失敗: ${closeFailure.message}")
        }
        if (isSetupCancelled()) return cancelledSetupTune()
        // 旧Filter失効と必要なFrontend解放の成功後、新Filter生成前に初期化する。
        afterOldSectionFiltersClosed?.invoke()
        val nextGeneration =
            runCatching { nextTuneGenerationOrFence() }.getOrElse { error ->
                return TuneOutcome(
                    false,
                    Tuner.RESULT_UNKNOWN_ERROR,
                    channel,
                    tuneGeneration,
                    error.message.orEmpty(),
                )
            }
        val activeTuner = tuner ?: return TuneOutcome(false, Tuner.RESULT_UNAVAILABLE, channel, tuneGeneration, "Tuner再生成に失敗しました")
        val armed = beginSetupSdkOperation { armTuneEventListener(activeTuner, nextGeneration) } ?: return cancelledSetupTune()
        if (!armed) {
            return TuneOutcome(false, Tuner.RESULT_UNAVAILABLE, channel, tuneGeneration, "frontend tune event listenerを登録できません")
        }
        val result =
            runCatching {
                beginSetupSdkOperation {
                    // tune失敗でもFrameworkがFrontendを取得済みの可能性があるため、呼出前に要求typeを記録する。
                    frontendLeaseType = settings.type
                    activeTuner.tune(settings)
                }
            }.getOrElse { e ->
                runCatching { activeTuner.clearOnTuneEventListener() }.onFailure(e::addSuppressed)
                Log.w(LogTags.TIS, "Tuner.tune が例外を返しました inputId=$inputId channel=$channel", e)
                return TuneOutcome(false, Tuner.RESULT_UNAVAILABLE, channel, tuneGeneration, e.message.orEmpty())
            } ?: return cancelledSetupTune()
        return if (result == Tuner.RESULT_SUCCESS) {
            initializeAcceptedTune(channel, nextGeneration, eitPfActualOnly)
            if (tuneAccepted) {
                sameTransportPmtWarmup = warmup
                TuneOutcome(true, result, channel, tuneGeneration)
            } else {
                // 世代を有効にしなかった場合は、走査側の世代終了処理に入らない。
                resetBeforeTune()
                cancelledSetupTune()
            }
        } else {
            val cleanupFailure = runCatching { activeTuner.clearOnTuneEventListener() }.exceptionOrNull()
            if (cleanupFailure != null) {
                Log.w(LogTags.TIS, "Tune listener cleanup failed after tune result=$result", cleanupFailure)
            }
            currentTune = null
            tuneAccepted = false
            playbackPipeline.stop()
            TuneOutcome(
                false,
                result,
                channel,
                tuneGeneration,
                "Tuner.tune に失敗しました result=$result" +
                    (cleanupFailure?.let { "; listener解除失敗=$it" } ?: ""),
            )
        }
    }

    private fun canWarmPmtForSameTransport(next: ResolvedChannel): Boolean {
        val previous = currentTune ?: return false
        return tuneAccepted && frontendLocked && !frontendLockInterrupted &&
            previous.uri != null && next.uri != null && samePhysicalTransport(previous, next)
    }

    private fun samePhysicalTransport(
        previous: ResolvedChannel,
        next: ResolvedChannel,
    ): Boolean =
        previous.inputId == next.inputId &&
            previous.deliverySystem == next.deliverySystem &&
            previous.frequencyHz == next.frequencyHz &&
            previous.streamSelector == next.streamSelector &&
            previous.physicalChannel == next.physicalChannel &&
            previous.backendHint == next.backendHint &&
            previous.satelliteBand == next.satelliteBand &&
            previous.serviceKey.originalNetwork == next.serviceKey.originalNetwork &&
            previous.serviceKey.transportStream == next.serviceKey.transportStream

    @Suppress("TooGenericExceptionCaught")
    private fun closeEarlyPmtFilter() {
        val pid = earlyPmtPid ?: return
        earlyPmtPid = null
        try {
            closeSectionFilterOnController(pid)
        } catch (failure: RuntimeException) {
            // 返却できなかったhandleだけがregistryに残り、通常の資源回収が再度処理する。
            Log.w(
                LogTags.TIS,
                "先行PMTの停止・返却に失敗しました pid=$pid generation=$tuneGeneration retained=${pid in sectionFilterHandles}",
                failure,
            )
        }
    }

    @Suppress("TooGenericExceptionCaught")
    private fun updateEarlyPmtFilterAfterPat(section: ByteArray) {
        val update =
            try {
                currentTune
                    ?.serviceKey
                    ?.takeIf { sameTransportPmtWarmup }
                    ?.let { sectionIngestController?.pmtPidFromCurrentPat(it, section) }
            } catch (failure: NativeSiException) {
                if (failure.reason != NativeSiFailureReason.JNI_INPUT &&
                    failure.reason != NativeSiFailureReason.JNI_OUTPUT
                ) {
                    throw failure
                }
                Log.w(LogTags.TIS, "先行PMT PIDを照会できません generation=$tuneGeneration", failure)
                // 照会未成立は正常な対象PIDなしではない。先行受信だけを断念し、PAT通知は呼出元で続ける。
                sameTransportPmtWarmup = false
                closeEarlyPmtFilter()
                attemptedEarlyPmtPid = null
                null
            }
        val currentPid =
            when (update) {
                null, CurrentPatPmtPid.IgnoredOlderVersion, CurrentPatPmtPid.IgnoredNonConformingPat -> return
                is CurrentPatPmtPid.Current -> update.pid
            }
        val pid = currentPid?.let(::TsPid)?.takeUnless { it in initialSectionPids || it in eitLayerPids }
        if (earlyPmtPid != pid) closeEarlyPmtFilter()
        val previousAttempt = attemptedEarlyPmtPid
        attemptedEarlyPmtPid = pid
        if (pid == null || pid == previousAttempt || pid in dynamicPmtPids) return
        // 新世代の完成PATから対象SIDのPIDを取得した場合だけ受信を先行する。
        try {
            val handle =
                SectionFilterPolicy.openOwnedFilter(pid, sectionFilterHandles) {
                    createSectionFilter(pid, tuneGeneration, allowEitYield = false)
                }
            if (handle.isOpen) earlyPmtPid = pid
        } catch (failure: RuntimeException) {
            // 初期化失敗後も未返却のhandleは既存registryに残す。PATの通常通知は続ける。
            Log.w(LogTags.TIS, "先行PMTを開始できません pid=$pid generation=$tuneGeneration", failure)
        }
    }

    private fun nextTuneGenerationOrFence(): Long =
        try {
            RuntimeIdentity.nextLong(tuneGeneration, "tuner選局generation")
        } catch (error: IllegalStateException) {
            tuneGeneration = EXHAUSTED_TUNE_GENERATION
            invalidateTuneOnController()
            throw error
        }

    private fun invalidateTuneOnController() {
        frontendLocked = false
        frontendLockInterrupted = false
        sameTransportPmtWarmup = false
        attemptedEarlyPmtPid = null
        earlyPmtPid = null
        currentTune = null
        tuneAccepted = false
        clearCaptionInputs()
        failedDynamicPmtPids.clear()
        failedDynamicEcmPids.clear()
        failedDynamicEmmPids.clear()
        sectionFilterTargets = emptySet()
        requestedEitPids = listOf(TsPid.EIT)
        failedEitPids.clear()
        sectionPidsDeniedByTuner.clear()
        latestBroadcastClockAuthority = null
    }

    private fun resetBeforeTune(initializationRollback: Boolean = false) =
        completeRetuneReset(
            invalidate = { invalidateTuneOnController() },
            { playbackPipeline.stop() },
            { tuner?.clearOnTuneEventListener() },
            { cancelStreamIdDiscoveryOnController() },
            { closeSectionFiltersOnController(stopFailureIsDiagnostic = initializationRollback) },
            { casController?.clearForResourceLoss() },
        )

    private fun beginTuneSectionAdmission(
        generation: Long,
        reserveForLive: Boolean,
    ) = synchronized(sectionAdmissionLock) {
        // 最初のFilter.start前に旧世代の枠を返す。旧callbackは世代照合後に割り込めない。
        tuneGeneration = generation
        sectionExecutor.discardPendingSectionData()
        reserveActualSlots = reserveForLive
    }

    private fun initializeAcceptedTune(
        channel: ResolvedChannel?,
        generation: Long,
        eitPfActualOnly: Boolean,
    ) {
        // 準備に失敗したgenerationも再使用しない。配送・CAS受付はcommitまでfalse。
        beginTuneSectionAdmission(generation, reserveForLive = channel?.uri != null)
        completeTuneInitialization(
            prepare = {
                prepareInitialSectionFiltersOnController(generation, eitPfActualOnly, forLive = channel?.uri != null)
            },
            commit = {
                if (isSetupCancelled()) return@completeTuneInitialization
                currentTune = channel
                this.eitPfActualOnly = eitPfActualOnly
                if (channel?.uri != null) sectionFilterTargets = setOf(channel.serviceKey)
                sectionIngestController?.resetActualDeliveryDiagnostics()
                tuneAccepted = true
            },
            rollback = { failure ->
                resetBeforeTune(initializationRollback = failure is InitialSectionFailure)
                if (failure is InitialSectionFailure) failure.rollbackCompleted = true
            },
        )
    }

    @Suppress("MaxLineLength")
    private fun prepareInitialSectionFiltersOnController(
        generation: Long,
        eitPfActualOnly: Boolean,
        forLive: Boolean,
    ) {
        initialSectionPids.forEach { pid ->
            if (isSetupCancelled()) return
            val optionalEit = pid == TsPid.EIT && (forLive || eitPfActualOnly || frontendLeaseType == FrontendSettings.TYPE_ISDBT)
            val handle =
                SectionFilterPolicy.openOwnedFilter(pid, sectionFilterHandles) {
                    createSectionFilter(
                        pid,
                        generation,
                        eitPfActualOnly,
                        requiredAtTune = !optionalEit,
                    )
                }
            if (isSetupCancelled()) return
            if (optionalEit) {
                if (!handle.isOpen) {
                    failedEitPids += pid
                }
            } else {
                check(handle.isOpen) { "初期section filterを開始できません pid=$pid" }
            }
        }
        Log.d(LogTags.TIS, "初期 section filter を開きます inputId=$inputId pids=${sectionFilterHandles.keys} generation=$generation")
    }

    internal fun openProgramMapFilter(
        pmtPid: TsPid,
        retryableOpenDenial: ((SectionOpenDenied) -> Boolean)? = null,
    ): SectionFilterHandle = openSectionFilter(pmtPid, retryableOpenDenial = retryableOpenDenial)

    internal fun openEcmFilter(
        ecmPid: TsPid,
        retryableOpenDenial: ((SectionOpenDenied) -> Boolean)? = null,
    ): SectionFilterHandle = openSectionFilter(ecmPid, retryableOpenDenial = retryableOpenDenial, openedForEcm = true)

    internal fun openEmmFilter(
        emmPid: TsPid,
        retryableOpenDenial: ((SectionOpenDenied) -> Boolean)? = null,
    ): SectionFilterHandle = openSectionFilter(emmPid, retryableOpenDenial = retryableOpenDenial)

    internal fun openSectionFilter(
        pid: TsPid,
        generation: Long = tuneGeneration,
        retryableOpenDenial: ((SectionOpenDenied) -> Boolean)? = null,
        openedForEcm: Boolean = false,
    ): SectionFilterHandle =
        callOnController {
            openSectionFilterOnController(pid, generation, retryableOpenDenial, openedForEcm)
        }

    @Suppress("MaxLineLength")
    private fun openSectionFilterOnController(
        pid: TsPid,
        generation: Long = tuneGeneration,
        retryableOpenDenial: ((SectionOpenDenied) -> Boolean)? = null,
        openedForEcm: Boolean = false,
    ): SectionFilterHandle {
        if (!tuneAccepted) return UnavailableSectionFilterHandle(pid, "tune未受付")
        val handle =
            SectionFilterPolicy.openOwnedFilter(pid, sectionFilterHandles) {
                createSectionFilter(pid, generation, retryableOpenDenial = retryableOpenDenial, openedForEcm = openedForEcm)
            }
        // 既存PIDを引き継ぐ場合にも、ECM用途で要求されたhandleであることを診断へ投影する。
        if (openedForEcm && handle is TunerSectionFilterHandle) handle.ecmDiagnosticRole = true
        return handle
    }

    private fun releaseLowerPriorityEit(pid: TsPid): Boolean {
        val canReplaceEit =
            pid !in eitLayerPids ||
                (collectingEpg && pid in requestedEitPids) ||
                (currentTune?.uri != null && pid == requestedEitPids.firstOrNull())
        if (!canReplaceEit) return false
        val lower =
            if (frontendLeaseType == FrontendSettings.TYPE_ISDBT) {
                requestedEitPids
                    .asReversed()
                    .takeWhile { it != pid }
                    .firstOrNull { sectionFilterHandles[it]?.isOpen == true }
            } else {
                TsPid.EIT.takeIf {
                    optionalSatelliteEit && pid !in eitLayerPids && sectionFilterHandles[it]?.isOpen == true
                }
            }
        lower?.let(::closeSectionFilterOnController)
        return lower != null
    }

    private fun openSectionFilterObject(
        tunerInstance: Tuner,
        pid: TsPid,
        callback: FilterCallback,
        allowEitYield: Boolean,
    ): Filter? {
        var attemptStartedAt = 0L

        fun open() =
            beginSetupSdkOperation {
                attemptStartedAt = System.nanoTime()
                tunerInstance.openFilter(
                    Filter.TYPE_TS,
                    Filter.SUBTYPE_SECTION,
                    SECTION_FILTER_BUFFER_BYTES,
                    filterCallbackExecutor,
                    callback,
                )
            }

        // SDKのopen結果だけを受付の正本とし、実際の失敗時だけ低優先EITを解放して一度再要求する。
        var filter = open()
        if (!allowEitYield) {
            if (filter == null && !isSetupCancelled()) throw SectionOpenDenied(pid, attemptStartedAt)
            return filter
        }
        val canYield = filter == null && tuneAccepted && !isSetupCancelled()
        if (canYield && releaseLowerPriorityEit(pid)) {
            filter = open()
        }
        // 初期EITを含むSDK open拒否だけを記録する。取消しは失敗として記録しない。
        if (!isSetupCancelled()) {
            if (filter == null) {
                sectionPidsDeniedByTuner += pid
                throw SectionOpenDenied(pid, attemptStartedAt)
            }
            sectionPidsDeniedByTuner -= pid
        }
        return filter
    }

    // Filter取得・登録・失敗時の返却を同一の所有権境界として扱う。
    @Suppress("ReturnCount", "TooGenericExceptionCaught", "MaxLineLength", "CyclomaticComplexMethod")
    private fun createSectionFilter(
        pid: TsPid,
        generation: Long,
        eitPfActualOnly: Boolean = false,
        requiredAtTune: Boolean = false,
        allowEitYield: Boolean = true,
        retryableOpenDenial: ((SectionOpenDenied) -> Boolean)? = null,
        openedForEcm: Boolean = false,
    ): SectionFilterHandle {
        if (allowEitYield) sectionPidsDeniedByTuner.remove(pid)
        val tunerInstance = tuner ?: return UnavailableSectionFilterHandle(pid, "Tuner利用不可")
        val artifacts = mutableListOf<SectionFilterArtifact>()
        val handle = TunerSectionFilterHandle(pid, artifacts, generation, openedForEcm)
        val callback =
            object : FilterCallback {
                override fun onFilterEvent(
                    filter: Filter,
                    events: Array<FilterEvent>,
                ) {
                    events.filterIsInstance<SectionEvent>().forEach { event ->
                        handleSectionFilterEvent(filter, event, handle)
                    }
                }

                override fun onFilterStatusChanged(
                    filter: Filter,
                    status: Int,
                ) {
                    // DATA_READYはsectionごとに繰り返され、ログ喪失の原因になるため記録しない。
                    if (status == Filter.STATUS_DATA_READY) return
                    val message = "section filter 状態 inputId=$inputId pid=$pid status=$status generation=$generation"
                    if ((status and Filter.STATUS_OVERFLOW) != 0) {
                        // Framework callback lockの中ではownerを待たず、現行性判定だけをcontrolへ委譲する。
                        runCatching {
                            sectionExecutor.executeControl {
                                if (!released && isCurrentSectionFilter(pid, generation, filter)) {
                                    sectionIngestController?.recordFilterOverflow()
                                }
                            }
                        }.onFailure { error ->
                            if (!released) {
                                Log.w(
                                    LogTags.TIS,
                                    "section filter overflow診断の投入に失敗しました " +
                                        "inputId=$inputId pid=$pid generation=$generation",
                                    error,
                                )
                            }
                        }
                        Log.w(LogTags.TIS, message)
                    } else {
                        Log.d(LogTags.TIS, message)
                    }
                }
            }
        sectionFilterHandles[pid] = handle
        try {
            // 同じPIDで複数のFilterを持つ場合も、取得済み分を通常の解放経路に残す。
            for (settings in sectionSettingsForPid(pid, eitPfActualOnly)) {
                sectionFilterOpenInFlight = true
                val filter =
                    try {
                        openSectionFilterObject(tunerInstance, pid, callback, allowEitYield)?.also {
                            artifacts += SectionFilterArtifact(it)
                            hasSectionFilterLease = true
                        }
                    } finally {
                        sectionFilterOpenInFlight = false
                    }
                if (isSetupCancelled() || filter == null) return handle
                val config =
                    TsFilterConfiguration
                        .builder()
                        .setTpid(pid.value)
                        .setSettings(settings)
                        .build()
                if (!prepareSectionFilter(pid, "configure") { filter.configure(config) }) return handle
            }
            sectionFilters[pid] = artifacts.map { it.filter }
            startSectionFilters(pid, artifacts)
            return handle
        } catch (error: RuntimeException) {
            try {
                handle.close()
            } catch (cleanup: RuntimeException) {
                if (cleanup !== error) error.addSuppressed(cleanup)
            }
            if (!handle.isClosed) throw error
            sectionFilterHandles.remove(pid)
            Log.w(LogTags.TIS, "section filter群の準備に失敗しました inputId=$inputId pid=$pid", error)
            return unavailableSectionFilter(pid, error, requiredAtTune, retryableOpenDenial)
        }
    }

    private fun startSectionFilters(
        pid: TsPid,
        artifacts: List<SectionFilterArtifact>,
    ) {
        for (artifact in artifacts) {
            if (!prepareSectionFilter(pid, "start") { artifact.filter.start() }) return
            artifact.started = true
        }
    }

    private fun prepareSectionFilter(
        pid: TsPid,
        operation: String,
        action: () -> Int,
    ): Boolean {
        val result =
            beginSetupSdkOperation {
                try {
                    action()
                } catch (failure: IllegalStateException) {
                    throw InitialSectionSetupFailed("section ${operation}中に利用できなくなりました pid=$pid", failure)
                }
            } ?: return false
        if (result != Tuner.RESULT_SUCCESS) {
            throw InitialSectionSetupFailed("section ${operation}に失敗しました pid=$pid result=$result")
        }
        return true
    }

    private fun unavailableSectionFilter(
        pid: TsPid,
        error: RuntimeException,
        requiredAtTune: Boolean,
        retryableOpenDenial: ((SectionOpenDenied) -> Boolean)?,
    ): SectionFilterHandle {
        // 必須初期化、または旧ライブ返却と重なる動的必須取得だけ拒否理由を伝える。
        val retryableDenial =
            error is SectionOpenDenied && retryableOpenDenial?.invoke(error) == true
        val initialFailure = requiredAtTune && (error is SectionOpenDenied || error is InitialSectionSetupFailed)
        if (retryableDenial || initialFailure) throw error
        return UnavailableSectionFilterHandle(pid, error.message.orEmpty())
    }

    private fun handleSectionFilterEvent(
        filter: Filter,
        event: SectionEvent,
        handle: TunerSectionFilterHandle,
    ) {
        val pid = handle.pid
        val generation = handle.generation
        val length = event.dataLength.toLong()
        when (SectionFilterPolicy.dataLengthDecision(length)) {
            SectionFilterPolicy.DataLengthDecision.MALFORMED -> {
                runCatching {
                    postOnControllerData(
                        handle,
                        onRejected = { handle.enqueueInputDeliveryLoss(filter, fault = SectionReadFault.MALFORMED) },
                        ecmTiming = ecmDeliveryTiming(handle, SectionReadFault.MALFORMED.name),
                    ) {
                        if (!isCurrentSectionFilter(pid, generation, filter)) return@postOnControllerData
                        recordSectionMalformedDrop(pid, "dataLength=$length")
                    }
                }
            }

            SectionFilterPolicy.DataLengthDecision.OVERSIZED -> {
                val drained = drainSectionEventPayload(filter, length)
                runCatching {
                    val fault = if (drained == length) SectionReadFault.OVERSIZED else SectionReadFault.INCOMPLETE_DRAIN
                    postOnControllerData(
                        handle,
                        onRejected = { handle.enqueueInputDeliveryLoss(filter, fault = fault) },
                        ecmTiming = ecmDeliveryTiming(handle, fault.name),
                    ) {
                        if (!isCurrentSectionFilter(pid, generation, filter)) return@postOnControllerData
                        recordSectionOversizedDrop(pid, length)
                        if (drained != length) {
                            recordSectionReadError(
                                pid,
                                "oversized payload drain=$drained expected=$length",
                            )
                        }
                    }
                }
            }

            SectionFilterPolicy.DataLengthDecision.ACCEPT -> {
                readAndIngestSectionEvent(filter, handle, length)
            }
        }
    }

    private fun readAndIngestSectionEvent(
        filter: Filter,
        handle: TunerSectionFilterHandle,
        length: Long,
    ) {
        val pid = handle.pid
        val generation = handle.generation
        val section = ByteArray(length.toInt())
        val readResult = runCatching { filter.read(section, 0, section.size.toLong()) }
        if (readResult.isFailure) {
            runCatching {
                postOnControllerData(
                    handle,
                    onRejected = { handle.enqueueInputDeliveryLoss(filter, fault = SectionReadFault.READ_ERROR) },
                    ecmTiming = ecmDeliveryTiming(handle, SectionReadFault.READ_ERROR.name),
                ) {
                    if (!isCurrentSectionFilter(pid, generation, filter)) return@postOnControllerData
                    recordSectionReadError(
                        pid,
                        "exception=${readResult.exceptionOrNull()?.message}",
                    )
                }
            }
            return
        }
        deliverSectionRead(
            filter = filter,
            section = section,
            read = readResult.getOrThrow(),
            handle = handle,
        )
    }

    private fun liveSection(
        pid: TsPid,
        tableId: Int?,
    ): ControllerSerialExecutor.LiveSection =
        when {
            pid == TsPid.SDT_BAT && tableId == SDT_ACTUAL.toInt() -> ControllerSerialExecutor.LiveSection.SDT_ACTUAL
            pid == TsPid.NIT && tableId == NIT_ACTUAL -> ControllerSerialExecutor.LiveSection.NIT_ACTUAL
            else -> ControllerSerialExecutor.LiveSection.OTHER
        }

    // controlは既存dataを追い越せるので、読取時点の用途だけで受理済みECMの計測時刻を失わない。
    private fun ecmDeliveryTiming(
        handle: TunerSectionFilterHandle,
        readStatus: String,
        canDispatch: Boolean = false,
        readNs: Long? = null,
    ): EcmDeliveryTiming? {
        val roleAtRead = handle.ecmDiagnosticRole
        val eligible = roleAtRead || canDispatch
        if (!eligible || tvInputSessionId == null || !Log.isLoggable(LogTags.TIS, Log.DEBUG)) return null
        return EcmDeliveryTiming(handle.pid, handle.generation, readNs ?: System.nanoTime(), readStatus, roleAtRead)
    }

    private fun deliverSectionRead(
        filter: Filter,
        section: ByteArray,
        read: Int,
        handle: TunerSectionFilterHandle,
    ) {
        val pid = handle.pid
        val generation = handle.generation
        val ingest = sectionIngestController
        val tableId = if (read == section.size) section.firstOrNull()?.toUByte()?.toInt() else null
        val input = liveSection(pid, tableId)
        val actual = input != ControllerSerialExecutor.LiveSection.OTHER
        val decision = SectionFilterPolicy.readDecision(expected = section.size, actual = read)
        val readNs = if (actual && Log.isLoggable(LogTags.TIS, Log.DEBUG)) System.nanoTime() else null
        val ecmTiming =
            ecmDeliveryTiming(
                handle,
                decision.name,
                canDispatch = decision == SectionFilterPolicy.ReadDecision.INGEST,
                readNs = readNs,
            )
        runCatching {
            postOnControllerData(
                handle = handle,
                section = input,
                onRejected = { handle.enqueueInputDeliveryLoss(filter, tableId, actual, sectionReadFault(decision)) },
                ecmTiming = ecmTiming,
            ) {
                if (!isCurrentSectionFilter(pid, generation, filter)) return@postOnControllerData
                when (decision) {
                    SectionFilterPolicy.ReadDecision.INGEST -> {
                        if (tableId != null) ingest?.recordSdtRead(pid, tableId)
                        onSectionFromFilter(pid, section, generation, filter, readNs, ecmTiming)
                    }

                    SectionFilterPolicy.ReadDecision.SHORT_READ -> {
                        recordSectionShortRead(pid, expected = section.size, actual = read)
                    }

                    SectionFilterPolicy.ReadDecision.READ_ERROR -> {
                        recordSectionReadError(
                            pid,
                            "read=$read expected=${section.size}",
                        )
                    }
                }
            }
        }.onFailure { error ->
            if (!released) {
                Log.w(
                    LogTags.TIS,
                    "section payloadをcontrollerへ配送できません inputId=$inputId pid=$pid generation=$generation",
                    error,
                )
            }
        }
    }

    private fun sectionReadFault(decision: SectionFilterPolicy.ReadDecision): SectionReadFault? =
        when (decision) {
            SectionFilterPolicy.ReadDecision.READ_ERROR -> SectionReadFault.READ_ERROR
            SectionFilterPolicy.ReadDecision.SHORT_READ -> SectionReadFault.SHORT_READ
            SectionFilterPolicy.ReadDecision.INGEST -> null
        }

    private fun isCurrentSectionFilter(
        pid: TsPid,
        generation: Long,
        filter: Filter,
    ): Boolean = tuneAccepted && generation == tuneGeneration && sectionFilters[pid].orEmpty().any { it === filter }

    private fun drainSectionEventPayload(
        filter: Filter,
        dataLength: Long,
    ): Long {
        if (dataLength <= 0L) return 0L
        val buffer = ByteArray(SECTION_FILTER_BUFFER_BYTES.toInt())
        var remaining = dataLength
        var drained = 0L
        var continueDraining = true
        while (remaining > 0L && continueDraining) {
            val requested = minOf(remaining, buffer.size.toLong())
            val read = runCatching { filter.read(buffer, 0, requested) }.getOrNull()
            if (read == null || read <= 0L) {
                continueDraining = false
            } else {
                drained += read
                remaining -= read
            }
        }
        return drained
    }

    // 不正な入力は解析対象外。通常枠が満杯でも原因別の件数を同一Filter内で集約して残す。
    private fun recordRejectedRead(
        pid: TsPid,
        fault: SectionReadFault,
        count: Int,
    ) {
        when (fault) {
            SectionReadFault.MALFORMED -> {
                sectionMalformedCounters[pid] = (sectionMalformedCounters[pid] ?: 0) + count
            }

            SectionReadFault.SHORT_READ -> {
                sectionShortReadCounters[pid] = (sectionShortReadCounters[pid] ?: 0) + count
            }

            SectionReadFault.READ_ERROR -> {
                sectionReadErrorCounters[pid] = (sectionReadErrorCounters[pid] ?: 0) + count
            }

            SectionReadFault.OVERSIZED, SectionReadFault.INCOMPLETE_DRAIN -> {
                sectionOversizedCounters[pid] = (sectionOversizedCounters[pid] ?: 0) + count
                if (fault == SectionReadFault.INCOMPLETE_DRAIN) {
                    sectionReadErrorCounters[pid] = (sectionReadErrorCounters[pid] ?: 0) + count
                }
            }
        }
        Log.w(LogTags.TIS, "section 読取異常の診断を集約しました inputId=$inputId pid=$pid fault=$fault count=$count")
    }

    @Suppress("MaxLineLength")
    private fun recordSectionShortRead(
        pid: TsPid,
        expected: Int,
        actual: Int,
    ) {
        sectionShortReadCounters[pid] = (sectionShortReadCounters[pid] ?: 0) + 1
        Log.w(
            LogTags.TIS,
            "section short read を破棄します inputId=$inputId pid=$pid expected=$expected actual=$actual count=${sectionShortReadCounters[pid]}",
        )
    }

    @Suppress("MaxLineLength")
    private fun recordSectionReadError(
        pid: TsPid,
        detail: String,
    ) {
        sectionReadErrorCounters[pid] = (sectionReadErrorCounters[pid] ?: 0) + 1
        Log.w(LogTags.TIS, "section read 失敗を破棄します inputId=$inputId pid=$pid detail=$detail count=${sectionReadErrorCounters[pid]}")
    }

    @Suppress("MaxLineLength")
    private fun recordSectionMalformedDrop(
        pid: TsPid,
        detail: String,
    ) {
        sectionMalformedCounters[pid] = (sectionMalformedCounters[pid] ?: 0) + 1
        Log.w(
            LogTags.TIS,
            "malformed section を allocation 前に破棄します inputId=$inputId pid=$pid detail=$detail count=${sectionMalformedCounters[pid]}",
        )
    }

    @Suppress("MaxLineLength")
    private fun recordSectionOversizedDrop(
        pid: TsPid,
        dataLength: Long,
    ) {
        sectionOversizedCounters[pid] = (sectionOversizedCounters[pid] ?: 0) + 1
        Log.w(
            LogTags.TIS,
            "oversized section を allocation 前に破棄します inputId=$inputId pid=$pid dataLength" +
                "=$dataLength max=${SectionFilterPolicy.MAX_SECTION_EVENT_BYTES} count=" +
                "${sectionOversizedCounters[pid]}",
        )
    }

    fun closeSectionFilter(pid: TsPid): Unit = callOnController { closeSectionFilterOnController(pid) }

    private fun closeSectionFilterOnController(pid: TsPid) {
        lastCheckedCaptionPmt?.let { checked ->
            if (checked.pid == pid) lastCheckedCaptionPmt = CaptionPmt(pid, null, checked.sources)
        }
        val handle = sectionFilterHandles[pid]
        if (handle !is TunerSectionFilterHandle) sectionFilters.remove(pid)
        if (handle == null) return
        try {
            handle.close()
        } finally {
            if (handle is TunerSectionFilterHandle && handle.isClosed) sectionFilterHandles.remove(pid)
        }
    }

    fun closeSectionFilters(): Unit = callOnController { closeSectionFiltersOnController() }

    // 同一例外の再throw時に addSuppressed(self) が失敗しないよう同一性を検査する。
    @Suppress("KotlinConstantConditions", "TooGenericExceptionCaught")
    private fun closeSectionFiltersOnController(stopFailureIsDiagnostic: Boolean = false) {
        synchronized(sectionAdmissionLock) {
            sectionFilterHandles.values.filterIsInstance<TunerSectionFilterHandle>().forEach { it.beginClose() }
            sectionFilters.clear()
        }
        var failure: RuntimeException? = null
        for (pid in sectionFilterHandles.keys.toList()) {
            try {
                closeSectionFilterOnController(pid)
            } catch (error: RuntimeException) {
                val primary = failure
                if (primary == null) {
                    failure = error
                } else if (primary !== error) {
                    primary.addSuppressed(error)
                }
            }
        }
        dynamicPmtPids.retainAll(sectionFilterHandles.keys)
        dynamicEcmPids.retainAll(sectionFilterHandles.keys)
        dynamicEmmPids.retainAll(sectionFilterHandles.keys)
        if (sectionFilterHandles.values.none { it is TunerSectionFilterHandle && !it.isClosed }) {
            hasSectionFilterLease = false
            // 初期化の巻き戻しでは、全Filterが返却された場合に限りstopの失敗を診断に残す。
            if (stopFailureIsDiagnostic && failure != null) {
                Log.w(LogTags.TIS, "初期化の巻き戻しで返却済みFilterの停止に失敗しました inputId=$inputId", failure)
                return
            }
        }
        failure?.let { throw it }
    }

    private fun updateDynamicSectionFiltersOnController(
        pmtPids: Set<TsPid>,
        ecmPids: Set<TsPid>,
        emmPids: Set<TsPid>,
        generation: Long = tuneGeneration,
        retryableOpenDenial: ((SectionOpenDenied) -> Boolean)? = null,
    ) {
        if (!tuneAccepted || generation != tuneGeneration) return
        var releasedFilter = false
        if (pmtPids.isNotEmpty()) {
            sameTransportPmtWarmup = false
            if (earlyPmtPid in pmtPids) {
                // 通常の要求に引き継ぐ。所有済みhandleはopenOwnedFilterが再使用する。
                earlyPmtPid = null
            } else {
                closeEarlyPmtFilter()
            }
        }
        // 同じ更新で個別には再試行対象外だった拒否も、他の必須拒否を伝える際の時刻照合に含める。
        val otherDenials = mutableListOf<SectionOpenDenied>()
        val observeDenial =
            retryableOpenDenial?.let { shouldPropagate ->
                { denied: SectionOpenDenied ->
                    val propagate = shouldPropagate(denied)
                    if (!propagate) otherDenials += denied
                    propagate
                }
            }
        try {
            SectionFilterPolicy.completeCleanup(
                {
                    if (replaceDynamicPidSet(dynamicPmtPids, failedDynamicPmtPids, pmtPids) {
                            openProgramMapFilter(it, observeDenial)
                        }
                    ) {
                        releasedFilter = true
                    }
                },
                {
                    if (replaceDynamicPidSet(dynamicEcmPids, failedDynamicEcmPids, ecmPids) {
                            openEcmFilter(it, observeDenial)
                        }
                    ) {
                        releasedFilter = true
                    }
                },
                {
                    if (replaceDynamicPidSet(dynamicEmmPids, failedDynamicEmmPids, emmPids) {
                            openEmmFilter(it, observeDenial)
                        }
                    ) {
                        releasedFilter = true
                    }
                },
            )
        } catch (failure: SectionOpenDenied) {
            otherDenials.forEach(failure::addSuppressed)
            throw failure
        } finally {
            syncEcmDiagnosticRoles()
        }
        if (frontendLeaseType == FrontendSettings.TYPE_ISDBT || optionalSatelliteEit) {
            if (releasedFilter) failedEitPids.removeAll(sectionPidsDeniedByTuner)
            updateEitFilters(generation)
        }
    }

    // 更新完了時（途中失敗も含む）の実配送集合を、既存handleの診断用途へ反映する。
    private fun syncEcmDiagnosticRoles() {
        sectionFilterHandles.values.filterIsInstance<TunerSectionFilterHandle>().forEach { handle ->
            handle.ecmDiagnosticRole = handle.pid in dynamicEcmPids && handle.isOpen
        }
    }

    // SDK非対象・SI未接続・snapshot未取得をその場で返し、成功時だけ購読順を更新する。
    @Suppress("ReturnCount", "MaxLineLength")
    private fun refreshEitLayersFromSdt(
        generation: Long,
        firstSection: Boolean,
    ): ServiceRegistrationSnapshot? {
        if (frontendLeaseType != FrontendSettings.TYPE_ISDBT) {
            if (optionalSatelliteEit && firstSection) {
                failedEitPids.removeAll(sectionPidsDeniedByTuner)
                updateEitFilters(generation)
            }
            return null
        }
        val ingest = sectionIngestController ?: return null
        val snapshot = ingest.tryRegistrationSnapshot() ?: return null
        // 実際のopen拒否が続く間だけSDT先頭sectionで購読順を回す。
        val constrained = collectingEpg && requestedEitPids.any { it in failedEitPids && it in sectionPidsDeniedByTuner }
        val order =
            when {
                !constrained -> emptyList()
                firstSection -> requestedEitPids.drop(1) + requestedEitPids.first()
                else -> requestedEitPids
            }
        val pids =
            ingest.terrestrialEitPids(
                snapshot,
                sectionFilterTargets,
                order,
                eitPfActualOnly,
                preferBasic = currentTune?.uri != null,
            )
        retryDeniedTerrestrialEit(pids, firstSection)
        requestedEitPids = pids
        updateEitFilters(generation)
        return snapshot
    }

    // SDK open拒否だけを再評価し、configure/start失敗は要求継続中のまま保持する。
    private fun retryDeniedTerrestrialEit(
        pids: List<TsPid>,
        firstSection: Boolean,
    ) {
        if (currentTune?.uri == null) {
            if (firstSection) failedEitPids.removeAll(sectionPidsDeniedByTuner)
        } else {
            val basic = pids.firstOrNull()
            if (firstSection || basic != requestedEitPids.firstOrNull()) {
                basic?.takeIf { it in sectionPidsDeniedByTuner }?.let { failedEitPids.remove(it) }
            }
        }
    }

    private fun updateEitFilters(generation: Long) {
        if (isSetupCancelled()) return
        val installed = sectionFilterHandles.keys.intersect(eitLayerPids)
        val allOpen = requestedEitPids.all { sectionFilterHandles[it]?.isOpen == true }
        if (installed.size == requestedEitPids.size && allOpen && failedEitPids.isEmpty()) return
        SectionFilterPolicy.replaceDynamicPids(
            current = installed.toMutableSet(),
            next = requestedEitPids.toSet(),
            close = ::closeSectionFilterOnController,
            open = { pid ->
                SectionFilterPolicy
                    .openOwnedFilter(pid, sectionFilterHandles) {
                        createSectionFilter(pid, generation, eitPfActualOnly)
                    }.isOpen
            },
            isOpen = { sectionFilterHandles[it]?.isOpen == true },
            failedWhileRequested = failedEitPids,
        )
    }

    @Suppress("MaxLineLength", "TooGenericExceptionCaught")
    internal fun updateCasMetadataAndFilters(
        metadata: List<CaMetadata>,
        pmtPids: Set<TsPid>,
        generation: Long,
        casDecisionReady: Boolean,
        confirmedClear: Boolean = false,
        retryableOpenDenial: ((SectionOpenDenied) -> Boolean)? = null,
    ): CasController.UpdateResult? =
        callOnController {
            val controller = casController ?: return@callOnController null
            updateCasIfCurrent(generation, tuneGeneration, tuneAccepted) {
                val failedEcmRequestsToRetain = linkedSetOf<TsPid>()
                val failedEmmRequestsToRetain = linkedSetOf<TsPid>()
                SectionFilterPolicy.commitCasAndFilters(
                    updateCas = {
                        val acceptedMetadata = SectionFilterPolicy.metadataForCasDecision(casDecisionReady, metadata)
                        val needsDescrambler =
                            acceptedMetadata.any {
                                it.serviceKey != null &&
                                    it.source != com.maleicacid.tvinput.aribsi.CaMetadataSource.CAT
                            }
                        if (confirmedClear) {
                            check(casDecisionReady && metadata.isEmpty())
                            controller.updateConfirmedClearService(generation)
                        } else {
                            controller.updateFromCaMetadata(
                                acceptedMetadata,
                                generation,
                                if (needsDescrambler) ({ DirectTunerDescramblerBridge(tuner) }) else null,
                            )
                        }
                    },
                    commitFilters = { result ->
                        try {
                            updateDynamicSectionFiltersOnController(
                                pmtPids,
                                result.ecmPids,
                                result.emmPids,
                                generation,
                                retryableOpenDenial,
                            )
                            check((pmtPids + result.ecmPids + result.emmPids).all { sectionFilterHandles[it]?.isOpen == true }) {
                                "CAS/SI filter集合を開始できません"
                            }
                            if (!casDecisionReady) playbackPipeline.stopIfActive()
                        } catch (failure: RuntimeException) {
                            failedEcmRequestsToRetain += failedDynamicEcmPids.intersect(result.ecmPids)
                            failedEmmRequestsToRetain += failedDynamicEmmPids.intersect(result.emmPids)
                            throw failure
                        }
                    },
                    reject = {
                        SectionFilterPolicy.completeCleanup(
                            { controller.clearForResourceLoss() },
                            { updateDynamicSectionFiltersOnController(pmtPids, emptySet(), emptySet(), generation) },
                            {
                                failedDynamicEcmPids += failedEcmRequestsToRetain
                                failedDynamicEmmPids += failedEmmRequestsToRetain
                            },
                            { playbackPipeline.stop() },
                        )
                    },
                )
            }
        }

    internal fun updatePmtFilters(
        pmtPids: Set<TsPid>,
        generation: Long,
        retryableOpenDenial: ((SectionOpenDenied) -> Boolean)? = null,
    ): Unit =
        callOnController {
            if (tuneAccepted && generation == tuneGeneration) {
                updateDynamicSectionFiltersOnController(
                    pmtPids,
                    emptySet(),
                    emptySet(),
                    generation,
                    retryableOpenDenial,
                )
            }
        }

    internal fun unopenedSectionPids(pids: Set<TsPid>): Set<TsPid> =
        callOnController { pids.filterTo(linkedSetOf()) { sectionFilterHandles[it]?.isOpen != true } }

    internal fun rollbackDynamicSectionDenial(
        generation: Long,
        denied: SectionOpenDenied,
    ): Unit =
        callOnController {
            if (tuneAccepted && generation == tuneGeneration) {
                resetBeforeTune(initializationRollback = true)
                denied.rollbackCompleted = true
            }
        }

    fun isServiceDescramblingReady(
        serviceKey: ServiceKey,
        generation: Long,
    ): Boolean =
        callOnController {
            tuneAccepted && generation == tuneGeneration &&
                casController?.isServiceDescramblingReady(serviceKey, generation) == true
        }

    private fun replaceDynamicPidSet(
        current: MutableSet<TsPid>,
        failedWhileRequested: MutableSet<TsPid>,
        next: Set<TsPid>,
        opener: (TsPid) -> SectionFilterHandle,
    ): Boolean {
        var released = false
        SectionFilterPolicy.replaceDynamicPids(
            current,
            next,
            close = { pid ->
                if (pid !in initialSectionPids) {
                    val owned = pid in sectionFilterHandles
                    closeSectionFilterOnController(pid)
                    if (owned && pid !in sectionFilterHandles) released = true
                }
            },
            open = { pid -> opener(pid).isOpen },
            isOpen = { pid -> sectionFilterHandles[pid]?.isOpen == true },
            failedWhileRequested = failedWhileRequested,
        )
        return released
    }

    @Suppress("unused")
    internal fun onSection(
        pid: TsPid,
        section: ByteArray,
        generation: Long = tuneGeneration,
    ): Unit = callOnController { onSectionOnController(pid, section, generation) }

    private fun onSectionFromFilter(
        pid: TsPid,
        section: ByteArray,
        generation: Long,
        filter: Filter,
        readNs: Long?,
        ecmTiming: EcmDeliveryTiming?,
    ) {
        if (!isCurrentSectionFilter(pid, generation, filter)) return
        onSectionOnController(pid, section, generation, readNs, ecmTiming)
    }

    private fun ingestSiSection(
        pid: TsPid,
        section: ByteArray,
        generation: Long,
        readNs: Long?,
    ): SiIngestResult? {
        val startNs = if (readNs != null) System.nanoTime() else 0L
        val result = sectionIngestController?.onSection(pid, section)
        if (readNs != null) {
            val endNs = System.nanoTime()
            Log.d(
                LogTags.TIS,
                "SI_SECTION sessionId=$tvInputSessionId generation=$generation pid=${pid.value} " +
                    "tableId=${section.first().toInt()} readNs=$readNs waitNs=${startNs - readNs} " +
                    "ingestNs=${endNs - startNs} status=${result?.status}",
            )
        }
        return result
    }

    @Suppress("MaxLineLength")
    private fun onSectionOnController(
        pid: TsPid,
        section: ByteArray,
        generation: Long = tuneGeneration,
        readNs: Long? = null,
        ecmTiming: EcmDeliveryTiming? = null,
    ) {
        if (!tuneAccepted || generation != tuneGeneration) return
        SectionFilterPolicy.dispatchSection(
            pid,
            if (pid in eitLayerPids &&
                sectionFilterHandles[pid]?.isOpen == true
            ) {
                setOf(pid)
            } else {
                initialSectionPids + dynamicPmtPids + listOfNotNull(earlyPmtPid)
            },
            dynamicEcmPids.filterTo(linkedSetOf()) { sectionFilterHandles[it]?.isOpen == true },
            dynamicEmmPids.filterTo(linkedSetOf()) { sectionFilterHandles[it]?.isOpen == true },
            onSi = {
                val receivedNanoTime = if (pid == WellKnownSectionPid.TDT) System.nanoTime() else 0L
                val result = ingestSiSection(pid, section, generation, readNs)
                val accepted = result?.status == com.maleicacid.tvinput.aribsi.SiStatus.OK
                retireCaptionInputsAfterPmt(pid, section, accepted)
                var registrationSnapshot: ServiceRegistrationSnapshot? = null
                if (accepted) {
                    // SDKの一時的なopen拒否に限り、PATの再送を契機に必須PMTを再要求する。
                    if (pid == TsPid.PAT) {
                        failedDynamicPmtPids.removeAll(sectionPidsDeniedByTuner)
                        updateEarlyPmtFilterAfterPat(section)
                    }
                    if (pid == WellKnownSectionPid.TDT) {
                        sectionIngestController?.broadcastClockSnapshot()?.let { fact ->
                            updateBroadcastClockAuthority(
                                AribBroadcastClock.SourceSample(
                                    tableId = fact.tableId,
                                    mjd = fact.mjd,
                                    millisOfDay = fact.millisOfDay,
                                    receivedNanoTime = receivedNanoTime,
                                ),
                            )
                        }
                    }
                    if (pid == TsPid.SDT_BAT && section.firstOrNull() == SDT_ACTUAL && section[5].toInt() and 1 != 0) {
                        registrationSnapshot = refreshEitLayersFromSdt(generation, firstSection = section[6].toInt() == 0)
                    }
                }
                onSectionIngestedCallback?.invoke(pid, registrationSnapshot, generation)
                startPlaybackIfStreamsKnown()
            },
            onEcm = {
                ecmTiming?.logMissingAdmissionAtDispatch()
                handleEcmSectionOnController(pid, section, generation, ecmTiming?.readNs)
            },
            onEmm = {
                val diagnostics = casController?.onEmmSection(pid, section).orEmpty()
                logCasSectionDiagnostics("EMM", pid, diagnostics)
                if (diagnostics.any { it.errorCode == CasController.ErrorCode.MEDIA_CAS_INVALIDATED }) {
                    finishUnavailableCasOnController(diagnostics)
                }
            },
        )
    }

    // 無効入力と世代枯渇を発生点で終端し、authorityの不可逆fenceを同じownerに保持する。
    @Suppress("ReturnCount")
    private fun updateBroadcastClockAuthority(source: AribBroadcastClock.SourceSample) {
        if (broadcastClockGenerationExhausted) return
        val update =
            try {
                AribBroadcastClock.updateAuthority(latestBroadcastClockAuthority, source)
            } catch (error: IllegalStateException) {
                broadcastClockGenerationExhausted = true
                latestBroadcastClockAuthority = null
                Log.w(
                    LogTags.TIS,
                    "TDT/TOT clock generationが枯渇したためauthorityを不可逆にfail-closed化します inputId=$inputId",
                    error,
                )
                onBroadcastClockUpdatedCallback?.invoke()
                return
            } catch (error: IllegalArgumentException) {
                latestBroadcastClockAuthority = null
                Log.w(
                    LogTags.TIS,
                    "TDT/TOT clock authority更新に失敗したためfail-closedにします inputId=$inputId",
                    error,
                )
                onBroadcastClockUpdatedCallback?.invoke()
                return
            }
        if (update == null) {
            latestBroadcastClockAuthority = null
            Log.w(LogTags.TIS, "TDT/TOT clock factをauthorityへ昇格できないためfail-closedにします inputId=$inputId")
        } else {
            latestBroadcastClockAuthority = update.authority
            if (update.discontinuity) {
                Log.w(
                    LogTags.TIS,
                    "TDT/TOT clock discontinuityを検出しました inputId=$inputId generation=${update.authority.generation}",
                )
            }
        }
        onBroadcastClockUpdatedCallback?.invoke()
    }

    private fun handleEcmSectionOnController(
        pid: TsPid,
        section: ByteArray,
        generation: Long,
        readNs: Long?,
    ) {
        val controller = casController
        val startedNs = if (readNs != null) System.nanoTime() else 0L
        var diagnosticCount: Int? = null
        val diagnostics =
            try {
                controller?.onEcmSection(pid, section).orEmpty().also {
                    if (readNs != null) diagnosticCount = it.size
                }
            } finally {
                if (readNs != null) {
                    val completedNs = System.nanoTime()
                    Log.d(
                        LogTags.TIS,
                        "ECM_DISPATCH_COMPLETE sessionId=$tvInputSessionId tuneGeneration=$generation " +
                            "pid=${pid.value} readNs=$readNs startNs=$startedNs completeNs=$completedNs " +
                            "controllerPresent=${controller != null} diagnostics=$diagnosticCount",
                    )
                }
            }
        logCasSectionDiagnostics("ECM", pid, diagnostics)
        if (diagnostics.any { it.errorCode == CasController.ErrorCode.MEDIA_CAS_INVALIDATED }) {
            finishUnavailableCasOnController(diagnostics)
        }
    }

    // 初回と件数が倍増する閾値でのみログを出力し、セクション処理は継続する。
    // 診断は引き続きCasController.lastDiagnostic()から参照できる。
    private fun logCasSectionDiagnostics(
        kind: String,
        pid: TsPid,
        diagnostics: List<CasController.Diagnostic>,
    ) {
        if (casWarningGeneration != tuneGeneration) {
            casWarningCounts.clear()
            casWarningGeneration = tuneGeneration
        }
        val keyPrefix = "$kind:${pid.value}:"
        if (diagnostics.isEmpty()) {
            val resolved = casWarningCounts.keys.filter { it.startsWith(keyPrefix) }
            if (resolved.isNotEmpty()) {
                Log.i(LogTags.TIS, "$kind 処理が回復しました inputId=$inputId pid=$pid generation=$tuneGeneration")
                resolved.forEach { casWarningCounts.remove(it) }
            }
            return
        }
        diagnostics.forEach { diagnostic ->
            val key =
                "$keyPrefix${diagnostic.caSystemId}:${diagnostic.errorCode}:" +
                    "${diagnostic.cause?.javaClass?.name}:${diagnostic.message}"
            val count = (casWarningCounts[key] ?: 0L).let { if (it == Long.MAX_VALUE) it else it + 1 }
            casWarningCounts[key] = count
            if (shouldLogCasDiagnosticOccurrence(count)) {
                Log.w(LogTags.TIS, "$kind 処理診断 occurrences=$count $diagnostic")
            }
        }
    }

    private fun finishUnavailableCasOnController(diagnostics: List<CasController.Diagnostic>) {
        val pmtPids = dynamicPmtPids.toSet()
        SectionFilterPolicy.completeCleanup(
            { casController?.clearForResourceLoss() },
            { updateDynamicSectionFiltersOnController(pmtPids, emptySet(), emptySet()) },
            {
                playbackPipeline.stopAndReportUnavailable(
                    PlaybackPipeline.PlaybackUnavailableReason.CAS_NO_KEY,
                    diagnostics.joinToString(),
                )
            },
        )
    }

    private fun startPlaybackIfStreamsKnown() {
        // 実際の サービススナップショット は MaleicacidLiveSession と AribSiEngine が管理する。
        // この hook は section 取り込み後の コールバック 用であり、視聴可能状態を主張しない。
    }

    @Suppress("LongParameterList", "MaxLineLength")
    internal fun selectAvStreams(
        serviceKey: ServiceKey,
        pcrPid: TsPid?,
        streams: List<AribElementaryStream>,
        preferredAudioTrackId: String? = null,
        preferredSubtitleIntent: SubtitleIntent? = null,
        audioExplicitlyDisabled: Boolean = false,
        subtitleExplicitlyDisabled: Boolean = false,
        defaultComponentGroupTags: Set<Int>? = null,
        dualMonoPresentation: PlaybackPipeline.DualMonoPresentation = PlaybackPipeline.DualMonoPresentation.MAIN,
    ): AvStreamSelection {
        val video = TunerSelectionPolicy.selectVideo(streams, defaultComponentGroupTags)
        val audioCandidates = streams.filter(TunerSelectionPolicy::isSupportedAudioStream)
        val audio =
            if (audioExplicitlyDisabled) {
                null
            } else {
                preferredAudioTrackId?.let { wanted ->
                    audioCandidates.firstOrNull { TunerSelectionPolicy.trackIdForAudio(it) == wanted }
                } ?: TunerSelectionPolicy.selectAudio(streams, defaultComponentGroupTags)
            }
        val subtitle =
            preferredSubtitleIntent
                ?.takeUnless { subtitleExplicitlyDisabled }
                ?.takeIf { intent ->
                    val languages = intent.input?.languages.orEmpty()
                    languages.isEmpty() || languages.any { it.languageTag + 1 == intent.languageId }
                }?.currentStream(streams)
                ?: TunerSelectionPolicy.selectCaption(streams, defaultComponentGroupTags)
        // management受信のPES filterは言語track広告と分離し、未受信でも既存parserへ配送する。
        val superimpose = TunerSelectionPolicy.selectSuperimpose(streams, defaultComponentGroupTags)
        return AvStreamSelection(
            serviceKey,
            pcrPid,
            video,
            audio,
            subtitle,
            superimpose,
            null,
            null,
            dualMonoPresentation,
        )
    }

    fun tracksFor(
        streams: List<AribElementaryStream>,
        defaultComponentGroupTags: Set<Int>? = null,
    ): List<TisTrack> =
        buildList {
            TunerSelectionPolicy.selectVideo(streams, defaultComponentGroupTags)?.let { stream ->
                add(
                    TisTrack(
                        TunerSelectionPolicy.trackIdForVideo(stream),
                        android.media.tv.TvTrackInfo.TYPE_VIDEO,
                        stream.elementaryPid,
                        stream.streamType,
                        stream.componentTag,
                        stream.componentType,
                        stream.languageCodes.firstOrNull(),
                    ),
                )
            }
            TunerSelectionPolicy.orderedAudioStreams(streams, defaultComponentGroupTags).forEach { stream ->
                add(
                    TisTrack(
                        TunerSelectionPolicy.trackIdForAudio(stream),
                        android.media.tv.TvTrackInfo.TYPE_AUDIO,
                        stream.elementaryPid,
                        stream.streamType,
                        stream.componentTag,
                        stream.componentType,
                        stream.languageCodes.firstOrNull(),
                    ),
                )
            }
            addAll(captionTracksFor(streams, defaultComponentGroupTags))
        }

    private fun captionInputFor(stream: AribElementaryStream): PlaybackPipeline.CaptionInput? =
        captionInputs[stream.elementaryPid]?.takeIf { it.isCurrent && stream.sameCaptionSource(it.stream) }

    private fun captionTracksFor(
        streams: List<AribElementaryStream>,
        defaultComponentGroupTags: Set<Int>? = null,
    ): List<TisTrack> =
        buildList {
            TunerSelectionPolicy.orderedCaptionStreams(streams, defaultComponentGroupTags).forEach { stream ->
                val input = captionInputFor(stream) ?: return@forEach
                input.languages.forEach { language ->
                    val languageId = language.languageTag + 1
                    add(
                        TisTrack(
                            TunerSelectionPolicy.trackIdForSubtitle(stream, languageId),
                            android.media.tv.TvTrackInfo.TYPE_SUBTITLE,
                            stream.elementaryPid,
                            stream.streamType,
                            stream.componentTag,
                            stream.componentType,
                            language.iso639LanguageCode,
                            stream.dataComponentId,
                            TunerSelectionPolicy.captionKind(stream),
                            languageId,
                            captionFactParser = input.parser,
                            captionInput = input,
                        ),
                    )
                }
            }
        }

    fun superimposeTrackFor(
        streams: List<AribElementaryStream>,
        defaultComponentGroupTags: Set<Int>? = null,
    ): TisTrack? =
        TunerSelectionPolicy.selectSuperimpose(streams, defaultComponentGroupTags)?.let { stream ->
            val input = captionInputFor(stream) ?: return@let null
            val language = input.languages.firstOrNull() ?: return@let null
            TisTrack(
                TunerSelectionPolicy.trackIdForSuperimpose(stream),
                android.media.tv.TvTrackInfo.TYPE_SUBTITLE,
                stream.elementaryPid,
                stream.streamType,
                stream.componentTag,
                stream.componentType,
                language.iso639LanguageCode,
                stream.dataComponentId,
                "superimpose",
                language.languageTag + 1,
                language.automaticPresentationOnReception,
                captionFactParser = input.parser,
            )
        }

    @Suppress("ReturnCount")
    fun startPlayback(
        selection: AvStreamSelection,
        requiresCas: Boolean = false,
        generation: Long = tuneGeneration,
    ): PlaybackPipeline.StartResult? =
        callOnController {
            if (!tuneAccepted || generation != tuneGeneration) return@callOnController null
            val channel = currentTune ?: return@callOnController null
            val tunerInstance = tuner ?: return@callOnController null
            if (channel.serviceKey != selection.serviceKey) return@callOnController null
            if (requiresCas && casController?.isServiceDescramblingReady(selection.serviceKey, generation) != true) {
                return@callOnController null
            }
            playbackPipeline.start(tunerInstance, channel, selection)
        }

    fun refreshEquivalentAudioComponent(
        selection: AvStreamSelection,
        pipelineGeneration: Long,
    ): Boolean = playbackPipeline.refreshEquivalentAudioComponent(selection, pipelineGeneration)

    fun refreshCaptionInputs(
        selection: AvStreamSelection,
        pipelineGeneration: Long,
    ) {
        playbackPipeline.refreshCaptionInputs(pipelineGeneration, selection.subtitle, selection.superimpose)
    }

    // PMTの後でSessionのSI通知を集約しても、途中で外れた字幕ESの寿命は終える。
    @Suppress("ReturnCount")
    private fun retireCaptionInputsAfterPmt(
        pid: TsPid,
        section: ByteArray,
        accepted: Boolean,
    ) {
        if (!accepted || section.firstOrNull() != PMT) return
        val previous = lastCheckedCaptionPmt
        val previouslyChecked = previous?.pid == pid && section.contentEquals(previous.section)
        if (previouslyChecked) {
            playbackPipeline.retryPendingCaptionClose()
            return
        }
        val channel = currentTune?.takeIf { it.uri != null || tvInputSessionId != null } ?: return
        val snapshot =
            sectionIngestController?.registrationForCompletePmt(pid, channel.serviceKey.serviceId, section) ?: return
        val facts =
            snapshot.semanticFactsByServiceKey[channel.serviceKey]
                ?.takeIf { it.pmtPid == pid && it.pmtParsed } ?: return
        updateCaptionPmt(pid, section, facts.elementaryStreams)
    }

    private fun updateCaptionPmt(
        pid: TsPid,
        section: ByteArray,
        streams: List<AribElementaryStream>,
    ) {
        val sources =
            streams
                .filter { TunerSelectionPolicy.isCaptionStream(it) || TunerSelectionPolicy.isSuperimposeStream(it) }
                .associateBy { it.elementaryPid }
        val retired =
            synchronized(captionInputs) {
                lastCheckedCaptionPmt = CaptionPmt(pid, section.copyOf(), sources)
                captionInputs.values.filter { input ->
                    val sourcePid = input.stream.elementaryPid
                    !input.stream.sameCaptionSource(sources[sourcePid]) && captionInputs.remove(sourcePid, input)
                }
            }
        playbackPipeline.retireCaptionInputs(retired)
    }

    private fun captionInputAllowed(stream: AribElementaryStream): Boolean =
        tuneAccepted &&
            (lastCheckedCaptionPmt?.let { pmt -> stream.sameCaptionSource(pmt.sources[stream.elementaryPid]) } ?: true)

    private fun clearCaptionInputs() {
        val retired =
            synchronized(captionInputs) {
                lastCheckedCaptionPmt = null
                captionInputs.values.toList().also { captionInputs.clear() }
            }
        playbackPipeline.retireCaptionInputs(retired)
    }

    internal fun setOnCaptionInputStartedCallback(callback: (Long, PlaybackPipeline.CaptionInput) -> Unit) {
        onCaptionInputStartedCallback = callback
    }

    private fun beginCaptionInput(stream: AribElementaryStream): PlaybackPipeline.CaptionInput {
        val pid = stream.elementaryPid
        val input = PlaybackPipeline.CaptionInput(stream) { tuneAccepted && captionInputs[pid] === it }
        val (previous, generation) =
            synchronized(captionInputs) {
                check(captionInputAllowed(stream)) { "確定PMTにない字幕入力です pid=$pid" }
                captionInputFor(stream)?.let { return it }
                captionInputs.put(pid, input) to tuneGeneration
            }
        // 管理PESより前に実入力の寿命を通知する。PMT再取得で後から同じPIDが戻っても別の入力とする。
        if (TunerSelectionPolicy.isCaptionStream(stream)) onCaptionInputStartedCallback?.invoke(generation, input)
        previous?.let { playbackPipeline.retireCaptionInputs(listOf(it)) }
        return input
    }

    fun setOnSubtitleContinuityLostCallback(callback: (Long, String, PlaybackPipeline.CaptionInput) -> Unit) {
        playbackPipeline.setOnSubtitleContinuityLostCallback { generation, trackId, input ->
            if (input.isCurrent) {
                input.parser?.reset()
                input.languages = emptyList()
                callback(generation, trackId, input)
            }
        }
    }

    // 同じ入力の検証、期限更新と配送を再生owner上で順に処理する。
    @Suppress("LongMethod", "MagicNumber", "MaxLineLength")
    fun setOnSubtitlePesCallback(
        onManagementExpired: (Long, String, PlaybackPipeline.CaptionInput) -> Unit,
        callback: (
            Long,
            PlaybackPipeline.CaptionInput,
            ByteArray,
            CaptionTimestamp,
            AribBroadcastClock.StatementTime?,
            Boolean,
        ) -> Unit,
    ) {
        playbackPipeline.setOnSubtitlePesCallback captionPes@{ generation, trackId, input, pesData, timestamp ->
            val factParser = input.parserForPes() ?: return@captionPes
            val receivedAtMillis = SystemClock.elapsedRealtime()
            val facts = factParser.ingest(pesData, receivedAtMillis)
            if (!input.isCurrent) return@captionPes
            if (facts?.managementExpired == true) {
                playbackPipeline.cancelCaptionManagementExpiry(input)
                input.languages = emptyList()
                // 管理失効は同じ入力順で既存の字幕continuity初期化へ配送する。
                onManagementExpired(generation, trackId, input)
            }
            facts?.management?.let { management ->
                input.languages = management.languages
                val expiryAtMillis = receivedAtMillis + management.expiryDelayMillis
                playbackPipeline.scheduleCaptionManagementExpiry(input, expiryAtMillis) { currentGeneration ->
                    input.languages = emptyList()
                    factParser.reset()
                    onManagementExpired(currentGeneration, trackId, input)
                }
            }

            if (TunerSelectionPolicy.isSuperimposeStream(input.stream) && input.stream.captionTiming == 0x02) {
                when (facts?.disposition) {
                    NativeAribCaptionFactParser.Disposition.STATEMENT_TIMED -> {
                        val statement = facts.statementTime ?: return@captionPes
                        callback(
                            generation,
                            input,
                            pesData,
                            CaptionTimestamp.NoPts,
                            AribBroadcastClock.StatementTime(statement.millisOfDay),
                            false,
                        )
                    }

                    NativeAribCaptionFactParser.Disposition.MANAGEMENT,
                    NativeAribCaptionFactParser.Disposition.FRAGMENT_PENDING,
                    -> {
                        // management data / linked途中fragmentはrenderer continuityだけを進め、表示deadlineは作らない。
                        callback(generation, input, pesData, CaptionTimestamp.NoPts, null, facts.management != null)
                    }

                    NativeAribCaptionFactParser.Disposition.STATEMENT_INVALID,
                    NativeAribCaptionFactParser.Disposition.INVALID,
                    NativeAribCaptionFactParser.Disposition.NONE,
                    null,
                    -> {
                        Log.w(
                            LogTags.TIS,
                            "Timing=10 superimposeのinvalid/未分類data-groupをfail-closedで破棄します pid=${input.stream.elementaryPid} " +
                                "generation=$generation disposition=${facts?.disposition}",
                        )
                    }
                }
                return@captionPes
            }
            if (facts?.disposition != NativeAribCaptionFactParser.Disposition.INVALID) {
                callback(generation, input, pesData, timestamp, null, facts?.management != null)
            }
        }
    }

    @Suppress("ReturnCount")
    fun switchAudioTrack(selection: AvStreamSelection): PlaybackPipeline.AudioSwitchResult? {
        if (currentTune == null) return null
        val tunerInstance = tuner ?: return null
        return playbackPipeline.switchAudio(tunerInstance, selection)
    }

    fun setDualMonoPresentation(
        presentation: PlaybackPipeline.DualMonoPresentation,
        expectedAudioTrackId: String? = null,
    ): Boolean? = playbackPipeline.setDualMonoPresentation(presentation, expectedAudioTrackId)

    fun stopPlayback() {
        playbackPipeline.stop()
    }

    fun currentMediaClockSnapshot(): PlaybackPipeline.MediaClockSnapshot? = playbackPipeline.currentMediaClockSnapshot()

    fun broadcastDeadlineUntil(
        statementTime: AribBroadcastClock.StatementTime,
        expectedClockGeneration: Long? = null,
    ): AribBroadcastClock.Deadline? =
        AribBroadcastClock.deadlineUntil(
            statementTime,
            latestBroadcastClockAuthority,
            expectedClockGeneration,
        )

    fun isCurrentPlaybackGeneration(generation: Long): Boolean = playbackPipeline.playbackGeneration == generation

    fun currentGeneration(): Long = callOnController { tuneGeneration }

    @Suppress("MagicNumber", "MaxLineLength")
    private fun resolveChannel(channelUri: Uri): Result<ResolvedChannel> =
        runCatching {
            val projection =
                arrayOf(
                    TvContract.Channels.COLUMN_INPUT_ID,
                    TvContract.Channels.COLUMN_ORIGINAL_NETWORK_ID,
                    TvContract.Channels.COLUMN_TRANSPORT_STREAM_ID,
                    TvContract.Channels.COLUMN_SERVICE_ID,
                    TvContract.Channels.COLUMN_DISPLAY_NAME,
                    TvContract.Channels.COLUMN_DISPLAY_NUMBER,
                    TvContract.Channels.COLUMN_SERVICE_TYPE,
                    TvContract.Channels.COLUMN_INTERNAL_PROVIDER_DATA,
                )
            context.contentResolver.query(channelUri, projection, null, null, null)?.use { cursor ->
                if (!cursor.moveToFirst()) error("channel 行が見つかりません uri=$channelUri")
                val rowInputId = cursor.getString(0)
                require(rowInputId == inputId) { "inputId が一致しません row=$rowInputId session=$inputId" }
                val key = ServiceKey(cursor.getInt(1), cursor.getInt(2), cursor.getInt(3))
                val displayName = cursor.getString(4) ?: "service-${key.serviceId}"
                val displayNumber = cursor.getString(5) ?: key.serviceId.toString()
                val serviceType =
                    cursor.getString(6)?.toIntOrNull()?.takeIf { it in 0..0xff }
                        ?: error("channelのARIB service_typeが不正です")
                val providerData = cursor.getBlob(7)
                val decoded =
                    ProviderDataBridge.decodeChannelProviderData(providerData)
                        ?: error("channel provider data JSON v1を復元できません")
                require(decoded.serviceKey == key) { "channel rowとprovider dataのservice keyが一致しません" }
                ResolvedChannel(
                    uri = channelUri,
                    inputId = rowInputId,
                    serviceKey = key,
                    serviceType = serviceType,
                    displayName = displayName,
                    displayNumber = displayNumber,
                    deliverySystem = decoded.tune.deliverySystem,
                    frequencyHz = decoded.tune.frequencyHz,
                    streamSelector = decoded.tune.streamSelector,
                    physicalChannel = decoded.tune.physicalChannel,
                    backendHint = null,
                    satelliteBand = decoded.tune.satelliteBand,
                )
            } ?: error("query が null cursor を返しました uri=$channelUri")
        }

    @Suppress("MaxLineLength")
    private fun buildFrontendSettings(channel: ResolvedChannel): Result<FrontendSettings> =
        runCatching {
            when (channel.deliverySystem) {
                ChannelRecord.DELIVERY_SYSTEM_ISDB_T -> {
                    IsdbtFrontendSettings
                        .builder()
                        .setFrequencyLong(channel.frequencyHz.value)
                        .setBandwidth(IsdbtFrontendSettings.BANDWIDTH_6MHZ)
                        .build()
                }

                ChannelRecord.DELIVERY_SYSTEM_ISDB_S -> {
                    require(channel.satelliteBand != "110CS" || channel.streamSelector.type == StreamSelectorType.NONE) {
                        "CS110 は TSID/relative stream selector による frontend 選局を行いません"
                    }
                    IsdbsFrontendSettings
                        .builder()
                        .setFrequencyLong(channel.frequencyHz.value)
                        .apply {
                            when (channel.streamSelector.type) {
                                StreamSelectorType.NONE -> {
                                    // stream IDによる選択は不要。
                                }

                                StreamSelectorType.TSID -> {
                                    setStreamId(requireNotNull(channel.streamSelector.value))
                                    setStreamIdType(IsdbsFrontendSettings.STREAM_ID_TYPE_ID)
                                }

                                StreamSelectorType.RELATIVE -> {
                                    setStreamId(requireNotNull(channel.streamSelector.value))
                                    setStreamIdType(IsdbsFrontendSettings.STREAM_ID_TYPE_RELATIVE_NUMBER)
                                }
                            }
                        }.build()
                }

                else -> {
                    error("対象外の delivery system です: ${channel.deliverySystem}")
                }
            }
        }

    fun release() {
        if (released) {
            tunerCloseFailure?.let { throw TunerOneShotCloseFailure(it) }
            return
        }
        if (sectionExecutor.isOwnerThread()) {
            try {
                releaseOnController()
            } finally {
                if (released) sectionExecutor.shutdownNow()
            }
            return
        }
        try {
            callOnController(cleanup = true) { releaseOnController() }
        } finally {
            // 再試行可能な解放義務がなくなった場合だけ実行器を終了する。
            if (released) sectionExecutor.shutdownNow()
        }
        Log.i(LogTags.TIS, "Tuner を解放します inputId=$inputId sessionId=$tvInputSessionId")
    }

    @Suppress(
        "TooGenericExceptionCaught",
        "ThrowsCount",
        "CyclomaticComplexMethod",
        "LongMethod",
    )
    private fun releaseOnController() {
        if (released) {
            tunerCloseFailure?.let { throw TunerOneShotCloseFailure(it) }
            return
        }
        invalidateTuneOnController()
        var failure: Throwable? = null

        fun release(action: () -> Unit) {
            try {
                action()
            } catch (error: Throwable) {
                val normalized = normalizeFrameworkTunerFailure(error)
                val primary = failure
                if (primary == null) {
                    failure = normalized
                } else if (primary !== normalized) {
                    primary.addSuppressed(normalized)
                }
            }
        }
        release { playbackPipeline.release() }
        release { cancelStreamIdDiscoveryOnController() }
        release { closeSectionFiltersOnController() }
        latestBroadcastClockAuthority = null
        release {
            casController?.close()
            casController = null
        }
        sectionIngestController = null
        onSectionIngestedCallback = null
        onTunerResourceLostCallback = null
        onTuneEventCallback = null
        release { if (tunerCloseFailure == null) tuner?.clearOnTuneEventListener() }
        currentTune = null
        tuneAccepted = false
        // 再試行可能な他資源の回収完了前に、不可逆なSDK closeへ進めない。
        failure?.let { throw it }
        tunerCloseFailure?.let { throw TunerOneShotCloseFailure(it) }
        tuner?.let { closeTunerAfterFrontendRelease(it) }
        tuner = null
        frontendLeaseType = null
        // 各既存ownerが保持する未解放資源は同じ実行器から再試行する。
        // PlaybackPipeline内のResourceCleanupも完了前には退役させない。
        // SDK client/native後始末を含む完了確認前にownerや実行器を退役させない。
        released = true
    }

    // FrontendClientは失敗時にもnative参照を破棄するため、closeFrontendも再試行不能。
    // 元の失敗を保持し、後続closeのno-opやINVALID_STATEを回収成功と解釈しない。
    // FrameworkのRuntimeExceptionを元原因のままone-shot未完義務へ分類する境界。
    @Suppress("TooGenericExceptionCaught")
    private fun closeTunerAfterFrontendRelease(instance: Tuner) {
        try {
            instance.closeFrontend()
            instance.close()
        } catch (error: RuntimeException) {
            tunerCloseFailure = error
            Log.w(LogTags.TIS, "Tunerのone-shot解放に失敗 inputId=$inputId", error)
            throw TunerOneShotCloseFailure(error)
        }
    }

    override fun close() = release()

    private fun normalizeFrameworkTunerFailure(error: Throwable): Throwable {
        val prefix = "Unknown error"
        val detail =
            (error as? RuntimeException)
                ?.takeIf { it::class == RuntimeException::class }
                ?.message
                ?.takeIf { it.startsWith(prefix) }
                ?.removePrefix(prefix)
        return if (detail.isNullOrBlank() || detail.startsWith(" ") || detail.startsWith(":")) {
            error
        } else {
            RuntimeException("$prefix: $detail", error.cause).also { normalized ->
                normalized.stackTrace = error.stackTrace
                error.suppressed.forEach(normalized::addSuppressed)
            }
        }
    }

    companion object {
        private const val PMT: Byte = 0x02
        private const val NIT_ACTUAL = 0x40
        private const val SDT_ACTUAL: Byte = 0x42
        private const val SDT_OTHER = 0x46
        private val eitLayerPids = setOf(TsPid.EIT, TsPid.M_EIT, TsPid.L_EIT)
        private val initialSectionPids =
            setOf(
                WellKnownSectionPid.PAT,
                WellKnownSectionPid.CAT,
                WellKnownSectionPid.NIT,
                WellKnownSectionPid.SDT_BAT,
                WellKnownSectionPid.TDT,
                WellKnownSectionPid.EIT,
            )

        /** 既存controller executorで失効を先に確定し、解放失敗なら呼出元の新tuneへ進まない。 */
        internal fun completeRetuneReset(
            invalidate: () -> Unit,
            vararg cleanup: () -> Unit,
        ) {
            invalidate()
            SectionFilterPolicy.completeCleanup(*cleanup)
        }

        /** 初期化が終わるまで成功を公開しない。rollbackの失敗も元の例外へ添える。 */
        @Suppress("TooGenericExceptionCaught")
        internal fun completeTuneInitialization(
            prepare: () -> Unit,
            commit: () -> Unit,
            rollback: (Exception) -> Unit,
        ) {
            try {
                prepare()
                commit()
            } catch (failure: Exception) {
                try {
                    rollback(failure)
                } catch (cleanup: Exception) {
                    if (cleanup !== failure) failure.addSuppressed(cleanup)
                }
                throw failure
            }
        }

        /** 呼出しからCAS attach完了まで同一controller executorを占有する。 */
        @Suppress("MaxLineLength")
        internal fun updateCasIfCurrent(
            requestedGeneration: Long,
            currentGeneration: Long,
            tuneAccepted: Boolean,
            update: () -> CasController.UpdateResult,
        ): CasController.UpdateResult? = if (tuneAccepted && requestedGeneration == currentGeneration) update() else null

        /** 同一controller executorで失効を確定し、cleanup失敗でもlost通知を一度試行する。 */
        internal fun completeResourceLoss(
            invalidate: () -> Boolean,
            cleanup: () -> Unit,
            notifyLost: () -> Unit,
        ) {
            if (!invalidate()) return
            SectionFilterPolicy.completeCleanup(cleanup, notifyLost)
        }

        private const val EXHAUSTED_TUNE_GENERATION = -1L
        private const val SECTION_FILTER_BUFFER_BYTES = 64 * 1024L

        private const val BS_STREAM_ID_SCAN_TIMEOUT_MS = 2_500L

        @Suppress("MagicNumber", "MaxLineLength")
        internal fun sectionSettingsForPid(
            pid: TsPid,
            eitPfActualOnly: Boolean = false,
        ): List<SectionSettingsWithSectionBits> {
            // 初期登録と地上波のM/L-EITではp/f actualだけを収集する。
            val tableIds: List<Int?> =
                when {
                    pid == WellKnownSectionPid.TDT -> listOf(0x70, 0x73)
                    pid == TsPid.M_EIT || pid == TsPid.L_EIT || (pid == TsPid.EIT && eitPfActualOnly) -> listOf(0x4e)
                    else -> listOf(null)
                }
            return tableIds.map { tableId ->
                SectionSettingsWithSectionBits
                    .builder(Filter.TYPE_TS)
                    .setCrcEnabled(tableId != 0x70)
                    .setRepeat(true)
                    .setRaw(false)
                    .setBitWidthOfLengthField(12)
                    .apply {
                        if (tableId != null) {
                            setFilter(byteArrayOf(tableId.toByte()))
                            setMask(byteArrayOf(0xff.toByte()))
                            setMode(byteArrayOf(0))
                        }
                    }.build()
            }
        }

        internal fun normalizedTvInputSessionId(sessionId: String?): String? = sessionId?.takeIf { it.isNotBlank() }

        internal fun isSignalUnavailableTuneEvent(event: Int): Boolean =
            event == OnTuneEventListener.SIGNAL_NO_SIGNAL || event == OnTuneEventListener.SIGNAL_LOST_LOCK
    }
}
