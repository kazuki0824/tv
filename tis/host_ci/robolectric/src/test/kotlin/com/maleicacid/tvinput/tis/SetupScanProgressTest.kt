// TVの画面寸法と物理チャンネルの走査順を具体値で固定する。
@file:Suppress("MagicNumber")

package com.maleicacid.tvinput.tis

import android.content.ComponentName
import android.content.Context
import android.graphics.Insets
import android.media.tv.ITvInputManager
import android.media.tv.TvInputInfo
import android.media.tv.TvInputManager
import android.media.tv.tuner.Tuner
import android.media.tv.tuner.frontend.FrontendStatus
import android.os.Looper
import android.view.KeyEvent
import android.view.View
import android.view.ViewGroup
import android.view.WindowInsets
import android.widget.Button
import android.widget.ProgressBar
import android.widget.TextView
import com.maleicacid.tvinput.aribsi.AribSiEngine
import com.maleicacid.tvinput.tis.TunerFrontendLeaseTransitionTest.NativeFilter
import com.maleicacid.tvinput.tis.TunerFrontendLeaseTransitionTest.NativeTuner
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.android.controller.ActivityController
import org.robolectric.annotation.Config
import org.robolectric.shadow.api.Shadow
import org.robolectric.util.ReflectionHelpers
import java.util.concurrent.CountDownLatch
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicReference

@RunWith(RobolectricTestRunner::class)
@Config(
    sdk = [35],
    qualifiers = "w960dp-h540dp-land-television-xhdpi",
    instrumentedPackages = ["com.maleicacid.tvinput.aribsi"],
    shadows = [
        NativeTuner::class,
        TunerFrontendLeaseTransitionTest.NativeTrm::class,
        NativeFilter::class,
        TunerFrontendLeaseTransitionTest.SiEngineBoundary::class,
    ],
)
class SetupScanProgressTest {
    @Test
    fun setupCancellationDuringRetunePreparationDoesNotRegisterAnotherListener() {
        var cancelled = false
        val candidate = TunerFrontendLeaseTransitionTest.terrestrial()
        NativeTuner.successfulTunes = true
        try {
            val tuner = TunerController(RuntimeEnvironment.getApplication(), "setup", isSetupCancelled = { cancelled })
            tuner.use { controller ->
                controller.setOnTuneEventCallback { _, _ -> }
                check(controller.tuneForScan(candidate).success)
                val sdk = checkNotNull(NativeTuner.current)
                check(sdk.hasTuneListener())
                val result = controller.tuneForScan(candidate) { cancelled = true }
                check(!result.success && "設定スキャン中止" in result.message)
                check(!sdk.hasTuneListener() && sdk.requested.size == 1)
            }
            check(NativeTuner.current?.closeCalls == 1)
        } finally {
            NativeTuner.successfulTunes = false
        }
    }

    @Test
    fun statusClearsTheTopInsetWithoutAnActionBarOrAccumulatedPadding() {
        Robolectric.buildActivity(SetupActivity::class.java).setup().awaitInput().use { controller ->
            val activity = controller.get()
            check(activity.actionBar == null)
            val root = activity.requireViewById<ViewGroup>(android.R.id.content).getChildAt(0)
            val status = ReflectionHelpers.getField<TextView>(activity, "statusView")
            val insets =
                WindowInsets
                    .Builder()
                    .setInsets(WindowInsets.Type.statusBars(), Insets.of(0, 120, 0, 0))
                    .setInsets(WindowInsets.Type.navigationBars(), Insets.of(0, 0, 0, 64))
                    .build()
            repeat(2) { root.dispatchApplyWindowInsets(insets) }
            val width = View.MeasureSpec.makeMeasureSpec(1920, View.MeasureSpec.EXACTLY)
            val height = View.MeasureSpec.makeMeasureSpec(1080, View.MeasureSpec.EXACTLY)
            root.measure(width, height)
            root.layout(0, 0, 1920, 1080)
            check(root.paddingTop == 120 && root.paddingBottom == 64)
            val location = IntArray(2)
            status.getLocationInWindow(location)
            check(status.isShown && status.height > 0 && location[1] >= 120)
        }
    }

    private fun awaitScanWorker() {
        val drained = CountDownLatch(1)
        ChannelScanManager.prepareEpgRefresh { drained.countDown() }
        check(drained.await(5, TimeUnit.SECONDS))
    }

    @Test
    fun clickShowsFirstPhysicalChannelAndCancelRetiresTheProgress() {
        val input = registerSetupInput()
        val tuning = CountDownLatch(1)
        val release = CountDownLatch(1)
        NativeTuner.onTuneRequest = {
            tuning.countDown()
            check(release.await(10, TimeUnit.SECONDS))
        }
        try {
            val setup = Robolectric.buildActivity(SetupActivity::class.java, input.createSetupIntent())
            setup.setup().awaitInput().use { controller ->
                val activity = controller.get()
                val start = ReflectionHelpers.getField<Button>(activity, "scanButton")
                val cancel = ReflectionHelpers.getField<Button>(activity, "cancelButton")
                val status = ReflectionHelpers.getField<TextView>(activity, "statusView")
                val bar = ReflectionHelpers.getField<ProgressBar>(activity, "progressBar")
                check(start.isEnabled && !cancel.isEnabled && bar.visibility == View.GONE)
                check(start.performClick())
                activity.awaitInput()
                check(tuning.await(5, TimeUnit.SECONDS))
                shadowOf(Looper.getMainLooper()).idle()
                val running = ChannelScanManager.currentState() as ScanState.Running
                check(!start.isEnabled && cancel.isEnabled && bar.visibility == View.VISIBLE)
                check(bar.max == 125 && bar.progress == 0)
                check("UHF 13ch" in status.text && "0 / 125" in status.text)
                check(cancel.performClick())
                activity.awaitInput()
                activity.onScanStateChanged(ChannelScanManager.Snapshot(running, ChannelScanManager.ReleaseStatus.NONE))
                check(bar.visibility == View.GONE && "中止" in status.text)
                check(start.isEnabled && !cancel.isEnabled)
            }
        } finally {
            release.countDown()
            NativeTuner.onTuneRequest = null
            shadowOf(RuntimeEnvironment.getApplication()).removeSystemService(Context.TV_INPUT_SERVICE)
            awaitScanWorker()
        }
    }

    @Test
    fun failedTunerCloseBlocksStartImmediatelyAndAfterReopening() {
        val owner =
            ReflectionHelpers.getField<AtomicReference<ChannelScanManager.ActiveScanTask?>>(
                ChannelScanManager,
                "activeTask",
            )
        check(owner.get() == null)
        val previous = ChannelScanManager.currentState()
        val input = registerSetupInput()
        NativeTuner.instances.clear()
        NativeTuner.successfulTunes = false
        NativeTuner.onTuneRequest = { checkNotNull(NativeTuner.current).failNextFullClose = true }
        try {
            val intent = input.createSetupIntent()
            repeat(2) { attempt ->
                Robolectric.buildActivity(SetupActivity::class.java, intent).setup().awaitInput().use { controller ->
                    val activity = controller.get()
                    val start = ReflectionHelpers.getField<Button>(activity, "scanButton")
                    val cancel = ReflectionHelpers.getField<Button>(activity, "cancelButton")
                    val status = ReflectionHelpers.getField<TextView>(activity, "statusView")
                    if (attempt == 0) {
                        check(start.isEnabled && start.requestFocus())
                        for (action in listOf(KeyEvent.ACTION_DOWN, KeyEvent.ACTION_UP)) {
                            check(start.dispatchKeyEvent(KeyEvent(action, KeyEvent.KEYCODE_ENTER)))
                        }
                        activity.awaitInput()
                        awaitScanWorker()
                        shadowOf(Looper.getMainLooper()).idle()
                    }
                    check(!start.isEnabled && !cancel.isEnabled)
                    check("端末を再起動" in status.text && "少し待って" !in status.text)
                    val failure = ChannelScanManager.currentState() as ScanState.Failed
                    check(failure.message in status.text)
                    check(NativeTuner.instances.single().closeCalls == 1)
                }
            }
        } finally {
            NativeTuner.onTuneRequest = null
            shadowOf(RuntimeEnvironment.getApplication()).removeSystemService(Context.TV_INPUT_SERVICE)
            owner.set(null)
            ReflectionHelpers.setField(ChannelScanManager, "state", previous)
        }
    }

    @Test
    fun reopenedSetupShowsCurrentBandAndCompletedCount() {
        val previous = ChannelScanManager.currentState()
        val intent = registerSetupInput().createSetupIntent()
        val plan = JapanIsdbScanPlan.defaultInitialScan()
        val running = ScanState.Running(0L, 1, ScanPurpose.SETUP_SCAN)
        try {
            val expected =
                listOf(
                    50 to "CATV C13ch",
                    101 to "BS01",
                    113 to "110度CS ND02",
                    119 to "110度CS ND14",
                    124 to "110度CS ND24",
                    125 to "結果を反映中",
                )
            check(plan[113].frequencyHz.value == 1_613_000_000L && plan[113].physicalChannel == 13)
            check(plan[119].frequencyHz.value == 1_853_000_000L && plan[119].physicalChannel == 19)
            check(plan[124].frequencyHz.value == 2_053_000_000L && plan[124].physicalChannel == 24)
            for ((index, label) in expected) {
                val progress = SetupScanProgress(index, plan.size, plan.getOrNull(index))
                ReflectionHelpers.setField(ChannelScanManager, "state", running.copy(progress = progress))
                val setup = Robolectric.buildActivity(SetupActivity::class.java, intent)
                setup.create().start().resume().awaitInput().use { controller ->
                    val status = ReflectionHelpers.getField<TextView>(controller.get(), "statusView")
                    val bar = ReflectionHelpers.getField<ProgressBar>(controller.get(), "progressBar")
                    check(label in status.text && "$index / 125" in status.text)
                    check(bar.visibility == View.VISIBLE && bar.max == 125 && bar.progress == index)
                    val cancel = ReflectionHelpers.getField<Button>(controller.get(), "cancelButton")
                    check(cancel.isEnabled == (index < 125))
                }
            }
        } finally {
            ReflectionHelpers.setField(ChannelScanManager, "state", previous)
            shadowOf(RuntimeEnvironment.getApplication()).removeSystemService(Context.TV_INPUT_SERVICE)
        }
    }

    private fun withSetupScan(test: (ChannelScanController, NativeTuner) -> Unit) {
        val context = RuntimeEnvironment.getApplication()
        AribSiEngine(context).use { engine ->
            ChannelScanController(context, "test", engine, ScanPurpose.SETUP_SCAN).use { scan ->
                test(scan, checkNotNull(NativeTuner.current))
            }
        }
    }

    @Test
    fun cancellationDuringTuneSkipsInitialFiltersAcrossAllFrontendTypes() {
        val candidates =
            listOf(
                JapanIsdbScanPlan.isdbtUhf13To62().first(),
                JapanIsdbScanPlan.isdbs110CsBands().first(),
                JapanIsdbScanPlan.isdbsBsBands().first(),
            )
        for (candidate in candidates) {
            verifyFilterCancellation(candidate, 0)
        }
    }

    @Test
    fun cancellationWhileStartingFiltersStopsAtTheCurrentFilterAndReleasesAllObjects() {
        val candidate = JapanIsdbScanPlan.isdbtUhf13To62().first()
        verifyFilterCancellation(candidate, 1)
        // TDT/TOTはEITに先行し、両方を確保してから順に開始する。
        verifyFilterCancellation(candidate, 5)
        verifyFilterCancellation(candidate, 6)
        verifyFilterCancellation(candidate, 7)
    }

    private fun verifyFilterCancellation(
        candidate: ScanCandidate,
        cancelAt: Int,
    ) {
        var starts = 0
        lateinit var sdk: NativeTuner
        NativeTuner.successfulTunes = true
        try {
            withSetupScan { scan, tuner ->
                sdk = tuner
                NativeTuner.onTuneRequest = { if (cancelAt == 0) check(scan.requestCancelScan()) }
                NativeFilter.onStart = {
                    starts++
                    if (starts == cancelAt) check(scan.requestCancelScan())
                }
                val result = scan.startInitialScan(listOf(candidate))
                check(result.terminal.outcome == ChannelScanController.ScanTerminalOutcome.CANCELLED)
                check(tuner.requested.size == 1 && starts == cancelAt)
                check(tuner.filters.size == if (cancelAt == 5) 6 else cancelAt)
                check(tuner.filters.all { Shadow.extract<NativeFilter>(it).closes == 1 })
            }
            check(sdk.fullClosed == 1 && sdk.filters.all { Shadow.extract<NativeFilter>(it).closes == 1 })
        } finally {
            NativeTuner.successfulTunes = false
            NativeTuner.onTuneRequest = null
            NativeFilter.onStart = null
        }
    }

    @Test
    fun cancellationWhileQueuedPreventsTuneAndStreamDiscovery() {
        val bs = JapanIsdbScanPlan.isdbsBsBands().first()
        verifyQueuedCancellation(JapanIsdbScanPlan.isdbtUhf13To62().first())
        verifyQueuedCancellation(JapanIsdbScanPlan.isdbs110CsBands().first())
        verifyQueuedCancellation(bs)
        verifyQueuedCancellation(bs, dynamic = true)
    }

    private fun verifyQueuedCancellation(
        candidate: ScanCandidate,
        dynamic: Boolean = false,
    ) {
        withSetupScan { scan, sdk ->
            val tuner = ReflectionHelpers.getField<TunerController>(scan, "tunerController")
            val executor = ReflectionHelpers.getField<ControllerSerialExecutor>(tuner, "sectionExecutor")
            val entered = CountDownLatch(1)
            val release = CountDownLatch(1)
            val hold =
                Runnable {
                    entered.countDown()
                    check(release.await(10, TimeUnit.SECONDS))
                }
            val bs = candidate.kind == ScanCandidateKind.ISDB_S_BS
            if (dynamic) {
                sdk.frontendCapabilities = mapOf(7 to intArrayOf(FrontendStatus.FRONTEND_STATUS_TYPE_STREAM_IDS))
            }
            sdk.applyResult = {
                executor.executeControl(hold)
                Tuner.RESULT_SUCCESS
            }
            val worker = Executors.newSingleThreadExecutor()
            val job =
                worker.submit<ChannelScanController.ScanResult> {
                    scan.startInitialScan(listOf(candidate)) {
                        if (!bs && it.candidate != null) executor.executeControl(hold)
                    }
                }
            try {
                check(entered.await(5, TimeUnit.SECONDS))
                val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(5)
                while (executor.queue.isEmpty() && System.nanoTime() < deadline) Thread.yield()
                check(executor.queue.isNotEmpty() && scan.requestCancelScan())
            } finally {
                release.countDown()
                worker.shutdown()
            }
            val result = job.get(5, TimeUnit.SECONDS)
            check(result.terminal.outcome == ChannelScanController.ScanTerminalOutcome.CANCELLED)
            check(sdk.requested.isEmpty() && sdk.scanned.isEmpty() && sdk.filters.isEmpty())
            check(result.diagnostics.isEmpty() && sdk.applied.size == if (bs) 1 else 0)
        }
    }

    @Test
    fun bsLockContinuesOnlyBeforeCancellationAndReleasesTheScanOnce() {
        for (cancel in listOf(false, true)) {
            withSetupScan { scan, sdk ->
                sdk.frontendCapabilities = mapOf(7 to intArrayOf(FrontendStatus.FRONTEND_STATUS_TYPE_STREAM_IDS))
                sdk.onScan = { executor, callback ->
                    if (sdk.scanned.size == 1) {
                        if (cancel) scan.requestCancelScan()
                        executor.execute { callback.onLocked() }
                    } else {
                        executor.execute { callback.onScanStopped() }
                    }
                }
                val result = scan.startInitialScan(JapanIsdbScanPlan.isdbsBsBands().take(1))
                check((result.terminal.outcome == ChannelScanController.ScanTerminalOutcome.CANCELLED) == cancel)
                check(sdk.scanned.size == if (cancel) 1 else 2)
                check(sdk.scanStops == 1)
            }
        }
    }

    @Test
    fun cancellationDuringBsProgressSkipsFrontendAcquisition() {
        withSetupScan { scan, sdk ->
            val result = scan.startInitialScan(JapanIsdbScanPlan.isdbsBsBands()) { check(scan.requestCancelScan()) }
            check(result.terminal.outcome == ChannelScanController.ScanTerminalOutcome.CANCELLED)
            check(sdk.applied.isEmpty() && sdk.scanned.isEmpty() && sdk.requested.isEmpty())
        }
    }

    @Test
    fun cancellationDuringBsFrontendAcquisitionSkipsStreamDiscovery() {
        withSetupScan { scan, sdk ->
            sdk.frontendCapabilities = mapOf(7 to intArrayOf(FrontendStatus.FRONTEND_STATUS_TYPE_STREAM_IDS))
            sdk.applyResult = {
                check(scan.requestCancelScan())
                Tuner.RESULT_SUCCESS
            }
            val result = scan.startInitialScan(JapanIsdbScanPlan.isdbsBsBands())
            check(result.terminal.outcome == ChannelScanController.ScanTerminalOutcome.CANCELLED)
            check(sdk.applied.size == 1 && sdk.scanned.isEmpty() && sdk.requested.isEmpty())
        }
    }

    @Test
    fun bsCancellationDuringListingOrUnavailableFrontendStopsBeforeNextApply() {
        for (duringListing in listOf(true, false)) {
            withSetupScan { scan, sdk ->
                val attempts = mutableListOf<Int>()
                val dynamic = intArrayOf(FrontendStatus.FRONTEND_STATUS_TYPE_STREAM_IDS)
                sdk.frontendCapabilities = mapOf(7 to dynamic, 8 to intArrayOf())
                if (duringListing) sdk.onFrontendList = { check(scan.requestCancelScan()) }
                sdk.applyResult = { id ->
                    attempts += id
                    check(scan.requestCancelScan())
                    Tuner.RESULT_UNAVAILABLE
                }
                val result = scan.startInitialScan(JapanIsdbScanPlan.isdbsBsBands())
                check(result.terminal.outcome == ChannelScanController.ScanTerminalOutcome.CANCELLED)
                check(attempts == if (duringListing) emptyList() else listOf(7))
                check(sdk.scanned.isEmpty() && sdk.requested.isEmpty())
            }
        }
    }

    @Test
    fun bsRetriesDynamicFrontendsBeforeFallingBackToStaticCandidates() {
        val dynamic = intArrayOf(FrontendStatus.FRONTEND_STATUS_TYPE_STREAM_IDS)
        for (dynamicAvailable in listOf(true, false)) {
            withSetupScan { scan, sdk ->
                val attempts = mutableListOf<Int>()
                sdk.frontendCapabilities = mapOf(7 to dynamic, 8 to intArrayOf(), 9 to dynamic)
                sdk.applyResult = { id ->
                    attempts += id
                    if (id == 8 || (id == 9 && dynamicAvailable)) Tuner.RESULT_SUCCESS else Tuner.RESULT_UNAVAILABLE
                }
                scan.startInitialScan(JapanIsdbScanPlan.isdbsBsBands().take(1))
                check(attempts == if (dynamicAvailable) listOf(7, 9) else listOf(7, 9, 8))
                check(sdk.scanned.isNotEmpty() == dynamicAvailable)
                check(sdk.requested.isNotEmpty() != dynamicAvailable)
            }
        }
    }

    @Test
    fun bsProgressCountsPhysicalCandidatesBeforeStreamExpansion() {
        val context = RuntimeEnvironment.getApplication()
        val candidates = JapanIsdbScanPlan.isdbsBsBands().filter { it.physicalChannel in setOf(7, 9) }
        val updates = mutableListOf<SetupScanProgress>()
        // BS07の固定候補は空、BS09には複数のTSがある。最初の明示選局で拒否させる。
        NativeTuner.successfulTunes = false
        AribSiEngine(context).use { engine ->
            ChannelScanController(context, "test", engine, ScanPurpose.SETUP_SCAN).use { scan ->
                val result = scan.startInitialScan(candidates) { updates += it }
                check(result.terminal.outcome == ChannelScanController.ScanTerminalOutcome.TUNE_REJECTED)
                val first = SetupScanProgress(0, 2, candidates[0])
                val second = SetupScanProgress(1, 2, candidates[1])
                check(updates == listOf(first, second, SetupScanProgress(1, 2, null, rollingBack = true)))
                check(second.candidate?.displayChannel == "BS09")
                check(checkNotNull(NativeTuner.current).applied.size == 1)
            }
        }
    }
}

internal fun registerSetupInput(available: () -> Boolean = { true }): TvInputInfo {
    val context = RuntimeEnvironment.getApplication()
    val input = TvInputInfo.Builder(context, ComponentName(context, MaleicacidTvInputService::class.java)).build()
    val manager =
        TvInputManager(
            object : ITvInputManager.Default() {
                override fun getTvInputList(userId: Int) = if (available()) listOf(input) else emptyList()
            },
            0,
        )
    shadowOf(context).setSystemService(Context.TV_INPUT_SERVICE, manager)
    return input
}

internal fun ActivityController<SetupActivity>.awaitInput() = apply { get().awaitInput() }

internal fun SetupActivity.awaitInput() {
    val main = shadowOf(Looper.getMainLooper())
    main.idle()
    val worker = ReflectionHelpers.getField<ExecutorService>(this, "inputWorker")
    // 復帰時の購読で公開成功を検出した場合、もう一度入力を照合する。
    repeat(2) {
        worker.submit {}.get(5, TimeUnit.SECONDS)
        main.idle()
    }
}
