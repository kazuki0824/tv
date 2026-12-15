// TunerController公開選局入口を通す。Frameworkのnative/TRM接続だけをShadowで代替する。
@file:Suppress("MagicNumber")

package com.maleicacid.tvinput.tis

import android.app.Application
import android.content.Context
import android.media.tv.tuner.DemuxCapabilities
import android.media.tv.tuner.Tuner
import android.media.tv.tuner.TunerUtils
import android.media.tv.tuner.filter.Filter
import android.media.tv.tuner.filter.FilterCallback
import android.media.tv.tuner.filter.FilterConfiguration
import android.media.tv.tuner.filter.FilterEvent
import android.media.tv.tuner.filter.SectionEvent
import android.media.tv.tuner.frontend.FrontendInfo
import android.media.tv.tuner.frontend.FrontendSettings
import android.media.tv.tunerresourcemanager.ITunerResourceManager
import android.media.tv.tunerresourcemanager.TunerResourceManager
import android.net.Uri
import android.os.Looper
import android.os.RemoteException
import android.widget.Button
import android.widget.TextView
import com.maleicacid.tvinput.aribsi.AribSiEngine
import com.maleicacid.tvinput.aribsi.SectionIngestController
import com.maleicacid.tvinput.aribsi.SectionTransportLossSnapshot
import com.maleicacid.tvinput.aribsi.SiIngestResult
import com.maleicacid.tvinput.aribsi.SiStatus
import com.maleicacid.tvinput.aribsi.WellKnownSectionPid
import com.maleicacid.tvinput.common.FrequencyHz
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.common.TsPid
import com.maleicacid.tvinput.db.ChannelRecord
import com.maleicacid.tvinput.tis.TunerFrontendLeaseTransitionTest.Companion.controller
import com.maleicacid.tvinput.tis.TunerFrontendLeaseTransitionTest.Companion.satellite
import com.maleicacid.tvinput.tis.TunerFrontendLeaseTransitionTest.Companion.terrestrial
import com.maleicacid.tvinput.tis.TunerFrontendLeaseTransitionTest.NativeFilter
import com.maleicacid.tvinput.tis.TunerFrontendLeaseTransitionTest.NativeTuner
import com.maleicacid.tvinput.tis.TunerFrontendLeaseTransitionTest.SiEngineBoundary
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.annotation.Implementation
import org.robolectric.annotation.Implements
import org.robolectric.annotation.RealObject
import org.robolectric.shadow.api.Shadow
import org.robolectric.util.ReflectionHelpers
import java.util.concurrent.CompletableFuture
import java.util.concurrent.Executor
import java.util.concurrent.ExecutorService
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference
import java.util.concurrent.locks.ReentrantLock

@RunWith(RobolectricTestRunner::class)
@Config(
    sdk = [35],
    instrumentedPackages = ["com.maleicacid.tvinput.aribsi"],
    shadows = [
        TunerFrontendLeaseTransitionTest.NativeTuner::class,
        TunerFrontendLeaseTransitionTest.NativeFilter::class,
        TunerFrontendLeaseTransitionTest.NativeTrm::class,
        TunerFrontendLeaseTransitionTest.SiEngineBoundary::class,
    ],
)
// 同じ模擬Tuner・SIエンジンによる走査の中止と解放を一緒に検証する。
@Suppress("LargeClass")
class TunerScanCleanupTest {
    @Test
    fun cancellingBeforeTheWorkerStartsSkipsBothResourcesAndFinishesEpgJobs() {
        val engines = AtomicInteger()
        val tuners = NativeTuner.instances.size
        SiEngineBoundary.onCreate = { engines.incrementAndGet() }
        try {
            for (purpose in ScanPurpose.entries) {
                verifyQueuedScan(purpose, cancel = true, live = false)
                check(engines.get() == 0 && NativeTuner.instances.size == tuners)
                check(ChannelScanManager.currentSnapshot().releaseStatus != ChannelScanManager.ReleaseStatus.BLOCKED)
            }
        } finally {
            SiEngineBoundary.onCreate = null
        }
    }

    @Test
    fun cancellationAfterEngineCreationSkipsTheInitialTunerForEveryPurpose() {
        val engineCloses = AtomicInteger()
        SiEngineBoundary.onClose = { engineCloses.incrementAndGet() }
        try {
            for (purpose in ScanPurpose.entries) {
                val before = engineCloses.get()
                val tuners = NativeTuner.instances.size
                verifyCancellationAfterEngineCreation(purpose)
                check(engineCloses.get() == before + 2 && NativeTuner.instances.size == tuners)
            }
        } finally {
            SiEngineBoundary.onClose = null
        }
    }

    private fun verifyCancellationAfterEngineCreation(purpose: ScanPurpose) {
        val manager = ChannelScanManager
        val context = RuntimeEnvironment.getApplication()
        val tuners = NativeTuner.instances.size
        val cancelled = AtomicBoolean()
        // Managerの準備判定を通過した後、Controllerの生成に入る直前の中止を再現する。
        AribSiEngine(context).use { engine ->
            cancelled.set(true)
            ChannelScanController(context, "scan-cleanup", engine, purpose, cancelled).use {
                check(NativeTuner.instances.size == tuners)
            }
        }
        val release = CompletableFuture<Unit>()
        val finished = mutableListOf<Int>()
        SiEngineBoundary.onCreate = {
            val scan = manager.currentState() as ScanState.Running
            check(manager.cancelIfCurrent(scan.generation, purpose))
        }
        try {
            manager.prepareEpgRefresh { release.get(5, TimeUnit.SECONDS) }
            val running =
                try {
                    startWorker(purpose, finished)
                } finally {
                    release.complete(Unit)
                }
            awaitWorker(running, finished)
            check(manager.currentState() == ScanState.Cancelled(running.generation, purpose))
        } finally {
            SiEngineBoundary.onCreate = null
        }
    }

    class FailingUserService : Application() {
        @Volatile var failLookup = false
        val lookups = AtomicInteger()

        override fun getSystemService(name: String): Any? {
            if (name == USER_SERVICE && failLookup) {
                lookups.incrementAndGet()
                throw RemoteException("起動後EPG再登録時の照合失敗").rethrowFromSystemServer()
            }
            return super.getSystemService(name)
        }
    }

    @Test
    @Config(application = FailingUserService::class)
    fun bootSchedulingFailureStillFinishesCancelledEpgJobs() {
        val app = RuntimeEnvironment.getApplication() as FailingUserService
        val manager = ChannelScanManager
        DirectBootGuard.deferPending(app, "TEST_BOOT_PENDING")
        app.failLookup = true
        for (periodic in listOf(false, true)) {
            val release = CompletableFuture<Unit>()
            val finished = mutableListOf<Pair<Int, Boolean>>()
            manager.prepareEpgRefresh { release.get(5, TimeUnit.SECONDS) }
            val generation =
                try {
                    val started =
                        checkNotNull(
                            manager.startEpgRefreshIfIdle(
                                app,
                                "scan-cleanup",
                                emptyList(),
                                periodic,
                            ) { id, reschedule -> finished.add(id to reschedule) },
                        )
                    val purpose = if (periodic) ScanPurpose.PERIODIC_EPG_REFRESH else ScanPurpose.BOOT_EPG_SYNC
                    check(manager.cancelIfCurrent(started, purpose))
                    started
                } finally {
                    release.complete(Unit)
                }
            val done = CompletableFuture<Unit>()
            manager.prepareEpgRefresh { done.complete(Unit) }
            done.get(5, TimeUnit.SECONDS)
            check(finished == listOf(generation to !periodic))
            check(manager.currentSnapshot().releaseStatus == ChannelScanManager.ReleaseStatus.NONE)
            check(DirectBootGuard.isPending(app))
        }
        app.failLookup = false
        check(app.lookups.get() == 2)
    }

    @Test
    fun aLiveSessionStartingWhileQueuedCannotOverwriteAcceptedCancellation() {
        for (purpose in ScanPurpose.entries - ScanPurpose.SETUP_SCAN) {
            verifyQueuedScan(purpose, cancel = true, live = true)
            verifyQueuedScan(purpose, cancel = false, live = true)
        }
    }

    private fun verifyQueuedScan(
        purpose: ScanPurpose,
        cancel: Boolean,
        live: Boolean,
    ) {
        val manager = ChannelScanManager
        val release = CompletableFuture<Unit>()
        val creations = ReflectionHelpers.getField<AtomicInteger>(manager, "sessionCreationsInProgress")
        val previous = creations.get()
        manager.prepareEpgRefresh { release.get(5, TimeUnit.SECONDS) }
        val finished = mutableListOf<Int>()
        try {
            val running = startWorker(purpose, finished)
            if (cancel) check(manager.cancelIfCurrent(running.generation, purpose))
            if (live) creations.incrementAndGet()
            release.complete(Unit)
            awaitWorker(running, finished)
            val state = manager.currentState()
            if (cancel) {
                check(state == ScanState.Cancelled(running.generation, purpose))
            } else {
                check(state == ScanState.Idle(running.generation))
            }
        } finally {
            release.complete(Unit)
            if (live) creations.set(previous)
        }
    }

    @Test
    fun cancellationWhileWorkerWaitsToPublishInitializationFailureWins() {
        try {
            for (purpose in ScanPurpose.entries) {
                verifyInitializationFailure(purpose, cancel = false)
                verifyInitializationFailure(purpose, cancel = true)
            }
        } finally {
            SiEngineBoundary.onCreate = null
        }
    }

    private fun verifyInitializationFailure(
        purpose: ScanPurpose,
        cancel: Boolean,
    ) {
        val manager = ChannelScanManager
        val worker = CompletableFuture<Thread>()
        val failureDetail = List(25) { "初期化失敗 ${it + 1}" }.joinToString("\n")
        SiEngineBoundary.onCreate = {
            worker.complete(Thread.currentThread())
            error(failureDetail)
        }
        val finished = mutableListOf<Int>()
        val running =
            synchronized(manager) {
                val scan = startWorker(purpose, finished)
                val thread = worker.get(5, TimeUnit.SECONDS)
                // 終端通知のロック待ちに入ってから同じ世代を中止する。
                val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(5)
                while (thread.state != Thread.State.BLOCKED) {
                    check(System.nanoTime() < deadline)
                    Thread.yield()
                }
                if (cancel) check(manager.cancelIfCurrent(scan.generation, purpose))
                scan
            }
        awaitWorker(running, finished)
        val state = manager.currentState()
        if (cancel) {
            check(state == ScanState.Cancelled(running.generation, purpose))
        } else {
            check(state is ScanState.Failed && state.generation == running.generation && state.purpose == purpose)
            check(state.message == "走査に失敗しました。")
            check(state.failureDiagnostics == listOf(failureDetail))
        }
    }

    @Test
    fun epgCollectionFailureKeepsAScanSummaryAfterTuning() {
        val manager = ChannelScanManager
        val context = RuntimeEnvironment.getApplication()
        val target = ChannelRecord(ServiceKey(1, 2, 3), 1, "011", "試験局", terrestrial().frequencyHz)
        val detail = "SI収集中にスナップショットの取得に失敗"
        val filterCounts = mutableListOf<Int>()
        NativeTuner.successfulTunes = true
        SiEngineBoundary.onRegistrationSnapshot = {
            filterCounts += checkNotNull(NativeTuner.current).filters.size
            error(detail)
        }
        try {
            for (purpose in listOf(ScanPurpose.BOOT_EPG_SYNC, ScanPurpose.PERIODIC_EPG_REFRESH)) {
                val finished = mutableListOf<Int>()
                val periodic = purpose == ScanPurpose.PERIODIC_EPG_REFRESH
                val generation =
                    checkNotNull(
                        manager.startEpgRefreshIfIdle(context, "scan-cleanup", listOf(target), periodic) { id, _ ->
                            finished += id
                        },
                    )
                awaitWorker(ScanState.Running(0L, generation, purpose), finished)
                val state = manager.currentState() as ScanState.Failed
                check(state.generation == generation && state.purpose == purpose)
                check(state.message == "走査に失敗しました。" && state.failureDiagnostics == listOf(detail))
            }
            check(filterCounts.size == 2 && filterCounts.all { it > 0 })
        } finally {
            SiEngineBoundary.onRegistrationSnapshot = null
            NativeTuner.successfulTunes = false
        }
    }

    private fun startWorker(
        purpose: ScanPurpose,
        finished: MutableList<Int>,
    ): ScanState.Running {
        val manager = ChannelScanManager
        val context = RuntimeEnvironment.getApplication()
        val input = "scan-cleanup"
        when (purpose) {
            ScanPurpose.SETUP_SCAN -> {
                checkNotNull(manager.startIfIdle(context, input))
            }

            ScanPurpose.BACKGROUND_MAINTENANCE -> {
                check(manager.startBackgroundChannelMaintenanceIfIdle(context, input))
            }

            ScanPurpose.BOOT_EPG_SYNC, ScanPurpose.PERIODIC_EPG_REFRESH -> {
                val periodic = purpose == ScanPurpose.PERIODIC_EPG_REFRESH
                val id =
                    manager.startEpgRefreshIfIdle(context, input, emptyList(), periodic) { generation, _ ->
                        finished.add(generation)
                    }
                checkNotNull(id)
            }
        }
        return manager.currentState() as ScanState.Running
    }

    private fun awaitWorker(
        running: ScanState.Running,
        finished: List<Int>,
    ) {
        val done = CompletableFuture<Unit>()
        ChannelScanManager.prepareEpgRefresh { done.complete(Unit) }
        done.get(5, TimeUnit.SECONDS)
        val epg = running.purpose == ScanPurpose.BOOT_EPG_SYNC || running.purpose == ScanPurpose.PERIODIC_EPG_REFRESH
        check(finished == if (epg) listOf(running.generation) else emptyList())
        check(ReflectionHelpers.getField<AtomicReference<*>>(ChannelScanManager, "activeTask").get() == null)
    }

    @Test
    fun successfulScanCloseReleasesOwnerAndAllowsNextScan() {
        val controller = controller()
        NativeTuner.successfulTunes = true
        val task = ChannelScanManager.ActiveScanTask(17, ScanPurpose.SETUP_SCAN, RuntimeEnvironment.getApplication())
        val owner = AtomicReference<ChannelScanManager.ActiveScanTask?>(task)
        task.controller = controller
        try {
            check(controller.tuneForScan(terrestrial()).success)
            val sdk = checkNotNull(NativeTuner.current)
            check(ChannelScanManager.finishScanRelease(task, owner) { throw it })
            check(owner.get() == null && sdk.frontendHandle() == null)
            check(sdk.trm.frontendReleases == 1 && sdk.fullClosed == 1)
            val next = TunerController(RuntimeEnvironment.getApplication(), "next-scan")
            try {
                check(next.tuneForScan(terrestrial()).success)
                check(NativeTuner.current !== sdk)
            } finally {
                next.release()
            }
        } finally {
            controller.release()
        }
    }

    @Test
    fun frontendCloseFailureIsIrreversibleEvenAfterHalCleanupCompletes() {
        val controller = controller()
        try {
            check(!controller.tuneForScan(satellite()).success)
            val sdk = checkNotNull(NativeTuner.current)
            sdk.frontendCloseResult = Tuner.RESULT_UNKNOWN_ERROR
            check(!controller.tuneForScan(terrestrial()).success)
            val calls = sdk.closed
            // HALの後片付けが済んでもFrameworkが破棄した参照は戻らない。
            sdk.frontendCloseResult = Tuner.RESULT_SUCCESS
            check(!controller.tuneForScan(terrestrial()).success)
            check(sdk.closed == calls && sdk.closeCalls == 0)
            check(sdk.frontendHandle() == 17 && sdk.trm.frontendReleases == 0)
            check(NativeTuner.instances.size == 1)
            check(runCatching { controller.release() }.exceptionOrNull() is TunerOneShotCloseFailure)
        } finally {
            runCatching { controller.release() }
        }
    }

    @Test
    fun failedOneShotTunerCloseCannotBeMisreadAsSuccessfulRetry() {
        val controller = controller()
        val sdk = checkNotNull(NativeTuner.current)
        try {
            check(!controller.tuneForScan(satellite()).success)
            sdk.failNextFullClose = true
            val first = controller.tuneForScan(terrestrial())
            check(!first.success && first.resultCode == Tuner.RESULT_UNKNOWN_ERROR)
            check(sdk.oneShotClosed && sdk.fullClosed == 0 && sdk.closeCalls == 1)
            check(sdk.trm.frontendReleases == 1 && sdk.frontendHandle() == null)
            val again = controller.tuneForScan(terrestrial())
            check(!again.success && again.resultCode == Tuner.RESULT_UNKNOWN_ERROR)
            check(again.message.contains("資源解放未確定"))
            check(sdk.closeCalls == 1 && sdk.requested == listOf(FrontendSettings.TYPE_ISDBS))
            check(NativeTuner.instances.size == 1)
            val bs = checkNotNull(controller.prepareBsCandidateSource())
            check(!bs.success && bs.resultCode == Tuner.RESULT_UNKNOWN_ERROR)
            check(sdk.closeCalls == 1 && sdk.applied.isEmpty())
            // terminal releaseもAOSPのclose再呼出しno-opを成功判定せず、実行器のみ閉じる。
            check(runCatching { controller.release() }.exceptionOrNull() is TunerOneShotCloseFailure)
            check(runCatching { controller.release() }.exceptionOrNull() is TunerOneShotCloseFailure)
            check(sdk.closeCalls == 1 && sdk.fullClosed == 0)
        } finally {
            runCatching { controller.release() }
        }
    }

    @Test
    fun oneShotCloseRetainsControllerFilterCleanupUntilRetryCompletes() {
        val controller = controller()
        NativeTuner.successfulTunes = true
        val task = ChannelScanManager.ActiveScanTask(6, ScanPurpose.SETUP_SCAN, RuntimeEnvironment.getApplication())
        val owner = AtomicReference<ChannelScanManager.ActiveScanTask?>(task)
        task.controller = controller
        var engineCloses = 0
        task.engine = AutoCloseable { engineCloses++ }
        var reported: Exception? = null
        try {
            check(controller.tuneForScan(terrestrial()).success)
            val sdk = checkNotNull(NativeTuner.current)
            val filter = Shadow.extract<NativeFilter>(sdk.filters.first())
            filter.rejectClose = true
            sdk.failNextFullClose = true
            repeat(2) {
                check(!ChannelScanManager.finishScanRelease(task, owner) { reported = it })
                check(reported != null && reported !is TunerOneShotCloseFailure)
                check(owner.get() === task && task.controller === controller && task.engine == null)
                check(!ReflectionHelpers.getField<Boolean>(controller, "released"))
                check(sdk.closeCalls == 0 && engineCloses == 1)
            }
            check(filter.closes == 2)
            filter.rejectClose = false
            check(!ChannelScanManager.finishScanRelease(task, owner) { reported = it })
            check(reported is TunerOneShotCloseFailure)
            check(owner.get() === task && task.controller === controller)
            check(!ReflectionHelpers.getField<Boolean>(controller, "released"))
            check(sdk.closed >= 1)
            // 未パッチSDKではclient登録/native後始末が残る。単なる受付開放を成功にしない。
            var rejected = 0
            val managerOwner =
                ReflectionHelpers.getField<AtomicReference<ChannelScanManager.ActiveScanTask?>>(
                    ChannelScanManager,
                    "activeTask",
                )
            check(managerOwner.compareAndSet(null, task))
            try {
                val next = ChannelScanManager.startIfIdle(RuntimeEnvironment.getApplication(), "test") { rejected++ }
                check(next == null)
                check(rejected == 1)
            } finally {
                managerOwner.compareAndSet(task, null)
            }
            check(filter.closes == 3 && sdk.closeCalls == 1 && engineCloses == 1)
            check(NativeTuner.instances.size == 1)
        } finally {
            NativeTuner.instances.flatMap { it.filters }.forEach {
                Shadow.extract<NativeFilter>(it).rejectClose = false
            }
            ReflectionHelpers.setField(controller, "tunerCloseFailure", null)
            runCatching { controller.release() }
        }
    }

    @Test
    fun setupStartRejectionDisplaysGenerationExhaustionInsteadOfWaitingForOldScan() {
        val owner =
            ReflectionHelpers.getField<AtomicReference<ChannelScanManager.ActiveScanTask?>>(
                ChannelScanManager,
                "activeTask",
            )
        val generation = ReflectionHelpers.getField<AtomicInteger>(ChannelScanManager, "nextGeneration")
        val oldGeneration = generation.get()
        val oldState = ChannelScanManager.currentState()
        check(owner.get() == null)
        val activityController = createSetupActivity()
        val activity = activityController.get()
        val status = ReflectionHelpers.getField<TextView>(activity, "statusView")
        val request = SetupScanRequest(7)
        ReflectionHelpers.setField(activity, "setupRequest", request)
        try {
            val task = ChannelScanManager.ActiveScanTask(7, ScanPurpose.SETUP_SCAN, activity.applicationContext)
            owner.set(task)
            ReflectionHelpers.setField(ChannelScanManager, "state", ScanState.Running(0L, 7, ScanPurpose.SETUP_SCAN))
            check(startSetupScan(activity) == null)
            check("チャンネルスキャンを準備中です。" in status.text)
            check("前のスキャンを終了中" !in status.text)
            ReflectionHelpers.setField(ChannelScanManager, "state", ScanState.Cancelled(7, ScanPurpose.SETUP_SCAN))
            owner.set(null)
            generation.set(Int.MAX_VALUE)
            check(startSetupScan(activity) == null)
            val failure = ChannelScanManager.currentState() as ScanState.Failed
            check(failure.message == "SCAN_GENERATION_EXHAUSTED")
            check(status.text.toString() == "設定スキャン 失敗: SCAN_GENERATION_EXHAUSTED")
            check(!status.text.toString().contains("少し待って"))
            check(owner.get() == null && generation.get() == Int.MAX_VALUE)
            check(ReflectionHelpers.getField<SetupScanRequest>(activity, "setupRequest") === request)
        } finally {
            owner.set(null)
            generation.set(oldGeneration)
            ReflectionHelpers.setField(ChannelScanManager, "state", oldState)
            activityController.destroy()
            shadowOf(RuntimeEnvironment.getApplication()).removeSystemService(Context.TV_INPUT_SERVICE)
        }
    }

    @Test
    fun cancelledBsPreparationSkipsFrontendListAfterConstructionOrClose() {
        verifyCancelledInitialTuner()
        verifyCancelledBsPreparation(switchingBands = false)
        verifyCancelledBsPreparation(switchingBands = true)
    }

    private fun verifyCancelledInitialTuner() {
        var cancelled = false
        NativeTuner.instances.clear()
        NativeTuner.onConstruction = { cancelled = true }
        try {
            TunerController(RuntimeEnvironment.getApplication(), "setup", isSetupCancelled = { cancelled }).use {
                check(cancelled && !NativeTuner.instances.single().hasResourceLostListener)
            }
            check(NativeTuner.instances.single().fullClosed == 1)
        } finally {
            NativeTuner.onConstruction = null
        }
    }

    private fun verifyCancelledBsPreparation(switchingBands: Boolean) {
        var cancelled = false
        var queries = 0
        NativeTuner.instances.clear()
        NativeTuner.successfulTunes = true
        val controller =
            TunerController(RuntimeEnvironment.getApplication(), "setup", isSetupCancelled = { cancelled })
        try {
            val first = NativeTuner.instances.single()
            check(first.hasResourceLostListener)
            if (switchingBands) {
                check(controller.tuneForScan(terrestrial()).success)
                NativeTuner.onConstruction = {
                    it.onFrontendList = { queries++ }
                    cancelled = true
                }
            } else {
                first.onFrontendList = { queries++ }
                first.onReleaseStep = { if (it == "closeFrontend") cancelled = true }
            }
            check(controller.prepareBsCandidateSource() == null)
            check(cancelled && queries == 0 && NativeTuner.instances.all { it.applied.isEmpty() })
            check(NativeTuner.instances.size == if (switchingBands) 2 else 1)
            if (switchingBands) check(!NativeTuner.instances.last().hasResourceLostListener)
        } finally {
            NativeTuner.onConstruction = null
            NativeTuner.successfulTunes = false
            controller.close()
        }
        check(NativeTuner.instances.all { it.fullClosed == 1 })
    }

    @Test
    fun successfulReleaseRetryRemovesOnlyTheWaitNotice() {
        val manager = ChannelScanManager
        val owner =
            ReflectionHelpers.getField<AtomicReference<ChannelScanManager.ActiveScanTask?>>(manager, "activeTask")
        val previous = manager.currentState()
        val released = CompletableFuture<Unit>()
        val firstRetry = CompletableFuture<Unit>()
        val done = CompletableFuture<Unit>()
        val attempts = AtomicInteger()
        val activityController = createSetupActivity()
        val activity = activityController.get()
        val status = ReflectionHelpers.getField<TextView>(activity, "statusView")
        val task = ChannelScanManager.ActiveScanTask(7, ScanPurpose.SETUP_SCAN, activity.applicationContext)
        val failure = ScanState.Failed("前回の登録に失敗", 7, ScanPurpose.SETUP_SCAN)
        check(owner.compareAndSet(null, task))
        task.closing = true
        task.controller =
            AutoCloseable {
                if (attempts.incrementAndGet() < 3) error("一時的に解放できません")
                released.get(5, TimeUnit.SECONDS)
            }
        try {
            ReflectionHelpers.setField(manager, "state", failure)
            check(!finishSetupScan(7) && attempts.get() == 1)
            val staleDrained = CompletableFuture<Unit>()
            var rejected = 0
            check(
                manager.startIfIdle(activity, "test", ScanState.Idle(6)) {
                    check(it == null && !Thread.holdsLock(manager))
                    rejected++
                } == null,
            )
            check(rejected == 1)
            manager.prepareEpgRefresh { staleDrained.complete(Unit) }
            staleDrained.get(5, TimeUnit.SECONDS)
            check(attempts.get() == 1 && owner.get() === task)
            check(startSetupScan(activity, failure) == null)
            manager.prepareEpgRefresh { firstRetry.complete(Unit) }
            firstRetry.get(5, TimeUnit.SECONDS)
            shadowOf(Looper.getMainLooper()).idle()
            check(attempts.get() == 2 && owner.get() === task)
            check("前のスキャンを終了中" in status.text && failure.message in status.text)
            check("もう一度「チャンネルスキャン開始」" in status.text)
            check(startSetupScan(activity) == null)
            released.complete(Unit)
            manager.prepareEpgRefresh { done.complete(Unit) }
            done.get(5, TimeUnit.SECONDS)
            shadowOf(Looper.getMainLooper()).idle()
            check(attempts.get() == 3 && owner.get() == null && manager.currentState() === failure)
            check("前のスキャンを終了中" !in status.text && failure.message in status.text)
            check("もう一度「チャンネルスキャン開始」" !in status.text)
        } finally {
            released.complete(Unit)
            owner.compareAndSet(task, null)
            ReflectionHelpers.setField(manager, "state", previous)
            activityController.destroy()
            shadowOf(RuntimeEnvironment.getApplication()).removeSystemService(Context.TV_INPUT_SERVICE)
        }
    }

    @Test
    fun retryableCleanupReportsBusyUntilAnIrreversibleFrontendFailure() {
        val owner =
            ReflectionHelpers.getField<AtomicReference<ChannelScanManager.ActiveScanTask?>>(
                ChannelScanManager,
                "activeTask",
            )
        val managerExecutor = ReflectionHelpers.getField<ExecutorService>(ChannelScanManager, "executor")
        val oldState = ChannelScanManager.currentState()
        val activityController = createSetupActivity()
        val activity = activityController.get()
        val controller = controller()
        val task = ChannelScanManager.ActiveScanTask(7, ScanPurpose.SETUP_SCAN, activity.applicationContext)
        task.controller = controller
        check(owner.compareAndSet(null, task))
        val previousFailure = ScanState.Failed("PREVIOUS_SCAN_TUNE_FAILED", 7, ScanPurpose.SETUP_SCAN)
        val sdk = checkNotNull(NativeTuner.current)
        try {
            NativeTuner.successfulTunes = true
            check(controller.tuneForScan(terrestrial()).success)
            val filter = Shadow.extract<NativeFilter>(sdk.filters.first())
            filter.rejectClose = true
            ReflectionHelpers.callInstanceMethod<Unit>(
                ChannelScanManager,
                "setTerminalStateIfCurrent",
                ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, 7),
                ReflectionHelpers.ClassParameter.from(ScanState::class.java, previousFailure),
            )
            check(!finishSetupScan(7))
            check(task.closing && owner.get() === task && task.controller === controller)
            shadowOf(Looper.getMainLooper()).idle()
            val status = ReflectionHelpers.getField<TextView>(activity, "statusView")
            check(status.text.toString().contains(previousFailure.message))
            check(startSetupScan(activity) == null)
            managerExecutor.submit {}.get(5, TimeUnit.SECONDS)
            check("前のスキャンを終了中" in status.text && "再起動" !in status.text)
            check(previousFailure.message in status.text)
            check(task.closing && owner.get() === task && task.controller === controller)
            check(sdk.closeCalls == 0 && !sdk.oneShotClosed)
            filter.rejectClose = false
            sdk.frontendCloseResult = Tuner.RESULT_UNKNOWN_ERROR
            check(!finishSetupScan(7))
            shadowOf(Looper.getMainLooper()).idle()
            check("端末を再起動" in status.text && "少し待って" !in status.text)
            check(startSetupScan(activity) == null)
            managerExecutor.submit {}.get(5, TimeUnit.SECONDS)
            check("端末を再起動" in status.text && "前のスキャンを終了中" !in status.text)
            check(ChannelScanManager.currentState() === previousFailure && owner.get() === task)
            check(sdk.closed == 1 && sdk.closeCalls == 0)
        } finally {
            sdk.frontendCloseResult = Tuner.RESULT_SUCCESS
            sdk.filters.forEach { Shadow.extract<NativeFilter>(it).rejectClose = false }
            managerExecutor.submit {}.get(5, TimeUnit.SECONDS)
            runCatching { controller.release() }
            owner.compareAndSet(task, null)
            ReflectionHelpers.setField(ChannelScanManager, "state", oldState)
            activityController.destroy()
            shadowOf(RuntimeEnvironment.getApplication()).removeSystemService(Context.TV_INPUT_SERVICE)
        }
    }

    @Test
    fun oldScanNotificationCannotOverwriteNewScanUi() {
        val oldState = ChannelScanManager.currentState()
        val activityController = createSetupActivity()
        val activity = activityController.get()
        try {
            val current = ScanState.Running(0L, 8, ScanPurpose.SETUP_SCAN)
            ReflectionHelpers.setField(ChannelScanManager, "state", current)
            ReflectionHelpers.setField(activity, "setupRequest", SetupScanRequest(8))
            activity.onScanStateChanged(ChannelScanManager.currentSnapshot())
            val status = ReflectionHelpers.getField<TextView>(activity, "statusView")
            val scan = ReflectionHelpers.getField<Button>(activity, "scanButton")
            val cancel = ReflectionHelpers.getField<Button>(activity, "cancelButton")
            val currentText = status.text.toString()
            activity.onScanStateChanged(
                ChannelScanManager.Snapshot(
                    ScanState.Failed("OLD_FAILURE", 7, ScanPurpose.SETUP_SCAN),
                    ChannelScanManager.ReleaseStatus.BLOCKED,
                ),
            )
            check(status.text.toString() == currentText)
            check(!scan.isEnabled && cancel.isEnabled)
            check(!activity.isFinishing)
        } finally {
            ReflectionHelpers.setField(ChannelScanManager, "state", oldState)
            activityController.destroy()
            shadowOf(RuntimeEnvironment.getApplication()).removeSystemService(Context.TV_INPUT_SERVICE)
        }
    }

    private fun startSetupScan(
        activity: SetupActivity,
        expectedState: ScanState? = null,
    ): SetupScanRequest? =
        ChannelScanManager.startIfIdle(activity, "test", expectedState) { failure ->
            ReflectionHelpers.callInstanceMethod<Unit>(
                activity,
                "onScanStartRejected",
                ReflectionHelpers.ClassParameter.from(ScanState.Failed::class.java, failure),
            )
        }

    private fun finishSetupScan(generation: Int): Boolean =
        ReflectionHelpers.callInstanceMethod(
            ChannelScanManager,
            "finishScanIfCurrent",
            ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, generation),
        )
}

private fun createSetupActivity() =
    Robolectric
        .buildActivity(SetupActivity::class.java, registerSetupInput().createSetupIntent())
        .create()
        .start()
        .resume()
        .awaitInput()
