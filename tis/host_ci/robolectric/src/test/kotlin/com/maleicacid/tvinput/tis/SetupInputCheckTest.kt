// 走査の世代と試験中の待ち時間を固定する。
@file:Suppress("MagicNumber")

package com.maleicacid.tvinput.tis

import android.app.Activity
import android.app.Application
import android.app.job.JobParameters
import android.content.Context
import android.content.OperationApplicationException
import android.graphics.Rect
import android.media.tv.ITvInputManager
import android.media.tv.TvInputInfo
import android.media.tv.TvInputManager
import android.media.tv.tuner.Tuner
import android.os.Looper
import android.os.SystemClock
import android.os.TransactionTooLargeException
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup
import android.widget.Button
import android.widget.ProgressBar
import android.widget.TextView
import com.maleicacid.tvinput.tis.ChannelScanManager.ActiveScanTask
import org.junit.After
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import org.robolectric.shadow.api.Shadow
import org.robolectric.shadows.ShadowJobService
import org.robolectric.util.ReflectionHelpers
import java.util.concurrent.CountDownLatch
import java.util.concurrent.ExecutorService
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference

abstract class SetupActivityTest {
    protected val context = RuntimeEnvironment.getApplication()
    protected var inputAvailable = true
    protected var lookup: () -> Boolean = { inputAvailable }
    protected val intent = registerSetupInput { lookup() }.createSetupIntent()
    private val previous = ChannelScanManager.currentState()
    internal val owner = ReflectionHelpers.getField<AtomicReference<ActiveScanTask?>>(ChannelScanManager, "activeTask")
    protected val running = ScanState.Running(0L, 7, ScanPurpose.SETUP_SCAN)

    protected fun openSetup() = Robolectric.buildActivity(SetupActivity::class.java, intent).setup().awaitInput()

    @After
    fun restoreManager() {
        owner.set(null)
        ReflectionHelpers.setField(ChannelScanManager, "state", previous)
        shadowOf(context).removeSystemService(Context.TV_INPUT_SERVICE)
    }

    protected fun publish(state: ScanState) {
        ReflectionHelpers.callInstanceMethod<Unit>(
            ChannelScanManager,
            "setState",
            ReflectionHelpers.ClassParameter.from(ScanState::class.java, state),
        )
    }

    internal fun startRequest(
        activity: SetupActivity,
        generation: Int,
    ): SetupScanRequest {
        val task = ActiveScanTask(generation, ScanPurpose.SETUP_SCAN, context)
        owner.set(task)
        val request = checkNotNull(task.setupRequest)
        ReflectionHelpers.setField(activity, "setupRequest", request)
        return request
    }
}

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "w960dp-h540dp-land-television-xhdpi")
class SetupInputCheckTest : SetupActivityTest() {
    class InitialLookupFailure : Application() {
        var failOnCreate = false
        val calls = AtomicInteger()

        override fun getSystemService(name: String): Any? {
            if (name != TV_INPUT_SERVICE || !failOnCreate) return super.getSystemService(name)
            return TvInputManager(
                object : ITvInputManager.Default() {
                    override fun getTvInputList(userId: Int): List<TvInputInfo> {
                        calls.incrementAndGet()
                        throw TransactionTooLargeException("初回の入力一覧取得失敗")
                    }
                },
                0,
            )
        }
    }

    @Test
    @Config(application = InitialLookupFailure::class)
    fun setupLeavesCheckingStateWhenTvInputManagerConstructionFails() {
        val app = context as InitialLookupFailure
        app.failOnCreate = true
        openSetup().use { controller ->
            val activity = controller.get()
            val start = ReflectionHelpers.getField<Button>(activity, "scanButton")
            val status = ReflectionHelpers.getField<TextView>(activity, "statusView")
            check(app.calls.get() == 1 && !start.isEnabled && "不正な設定要求" in status.text)
            app.failOnCreate = false
            controller.pause().resume().awaitInput()
            check(start.isEnabled)
        }
    }

    @Test
    @Config(application = InitialLookupFailure::class)
    fun periodicJobFinishesWhenTvInputManagerConstructionFails() {
        val app = context as InitialLookupFailure
        val job = Robolectric.buildService(PeriodicEpgRefreshJobService::class.java).create().get()
        val drained = CountDownLatch(1)
        app.failOnCreate = true
        check(job.onStartJob(Shadow.newInstanceOf(JobParameters::class.java)))
        ChannelScanManager.prepareEpgRefresh { drained.countDown() }
        check(drained.await(5, TimeUnit.SECONDS))
        shadowOf(Looper.getMainLooper()).idle()
        check(app.calls.get() == 1 && Shadow.extract<ShadowJobService>(job).getIsJobFinished())
    }

    @Test
    fun resumeWaitsForTheSameInputBeforeShowingNewProgress() {
        publish(running)
        openSetup().use { controller ->
            val activity = controller.get()
            val cancel = ReflectionHelpers.getField<Button>(activity, "cancelButton")
            val status = ReflectionHelpers.getField<TextView>(activity, "statusView")
            val bar = ReflectionHelpers.getField<ProgressBar>(activity, "progressBar")
            val targets = ReflectionHelpers.getField<DailyEpgSchedule.TargetSelection>(activity, "epgTargets").button
            val progress = SetupScanProgress(44, 125, JapanIsdbScanPlan.isdbtUhf13To62().first())
            val entered = CountDownLatch(1)
            val release = CountDownLatch(1)
            controller.pause()
            lookup = {
                entered.countDown()
                check(release.await(5, TimeUnit.SECONDS))
                false
            }
            try {
                controller.resume()
                check(entered.await(5, TimeUnit.SECONDS))
                publish(running.copy(generation = 8, progress = progress))
                check("UHF" !in status.text && bar.visibility == View.GONE)
                check(!cancel.isEnabled && !targets.isShown)
            } finally {
                release.countDown()
            }
            activity.awaitInput()
            check("確認できません" in status.text && !cancel.isEnabled)
            lookup = { true }
            controller.pause().resume().awaitInput()
            check("44 / 125" in status.text && cancel.isEnabled && targets.isShown)
        }
    }

    @Test
    fun failedInputLookupDeniesActionsAndPreservesThePublishedRequest() {
        val fail = { throw TransactionTooLargeException("一覧取得失敗") }
        lookup = fail
        publish(ScanState.Idle())
        openSetup().use { controller ->
            val activity = controller.get()
            val start = ReflectionHelpers.getField<Button>(activity, "scanButton")
            val cancel = ReflectionHelpers.getField<Button>(activity, "cancelButton")
            check(!start.isEnabled && !cancel.isEnabled)
            check(ReflectionHelpers.getField<String?>(activity, "inputId") == null)
            lookup = { true }
            controller.pause().resume().awaitInput()
            check(start.isEnabled)
            lookup = fail
            start.performClick()
            activity.awaitInput()
            check(owner.get() == null && "再確認" in start.text)
            lookup = { true }
            start.performClick()
            activity.awaitInput()
            val request = startRequest(activity, 7)
            publish(running)
            shadowOf(Looper.getMainLooper()).idle()
            check(cancel.isEnabled)
            lookup = fail
            cancel.performClick()
            activity.awaitInput()
            check(!cancel.isEnabled && !checkNotNull(owner.get()).cancelRequested.get())
            lookup = { true }
            controller.pause().resume().awaitInput()
            check(cancel.isEnabled)
            lookup = fail
            publish(ScanState.Completed(ChannelScanController.ScanResult(1, 1, emptyList()), 7, ScanPurpose.SETUP_SCAN))
            shadowOf(Looper.getMainLooper()).runOneTask()
            check("公開数=1" in ReflectionHelpers.getField<TextView>(activity, "statusView").text)
            check(!activity.isFinishing && !start.isEnabled && !cancel.isEnabled)
            activity.awaitInput()
            check(request.published && !activity.isFinishing && "再確認" in start.text)
            controller.pause().resume().awaitInput()
            check(!activity.isFinishing && shadowOf(activity).resultCode == Activity.RESULT_CANCELED)
            lookup = { true }
            controller.pause().resume().awaitInput()
            check(activity.isFinishing && shadowOf(activity).resultCode == Activity.RESULT_OK)
        }
    }

    @Test
    fun publicationDuringUnsubscribeStillTriggersFinalLookup() {
        publish(running)
        openSetup().use { controller ->
            val activity = controller.get()
            val request = startRequest(activity, running.generation)
            val cancel = ReflectionHelpers.getField<Button>(activity, "cancelButton")
            val targets = ReflectionHelpers.getField<DailyEpgSchedule.TargetSelection>(activity, "epgTargets").button
            val listeners: List<ChannelScanManager.Listener> =
                ReflectionHelpers.getField(ChannelScanManager, "listeners")
            check(cancel.isEnabled && targets.requestFocus())
            targets.onFocusChangeListener =
                View.OnFocusChangeListener { _, focused ->
                    if (!focused) {
                        check(activity in listeners && !request.published)
                        val published = CountDownLatch(1)
                        ChannelScanManager.prepareEpgRefresh {
                            val result = ChannelScanController.ScanResult(1, 1, emptyList())
                            publish(ScanState.Completed(result, running.generation, ScanPurpose.SETUP_SCAN))
                            published.countDown()
                        }
                        check(published.await(5, TimeUnit.SECONDS))
                        check(activity in listeners && request.published)
                    }
                }
            val calls = AtomicInteger()
            lookup = { calls.incrementAndGet() != 1 }
            cancel.performClick()
            activity.awaitInput()
            check(activity.isFinishing && shadowOf(activity).resultCode == Activity.RESULT_OK)
            check(calls.get() == 2)
        }
    }

    @Test
    fun manualRetryAfterPublicationFinishesWithOneFreshLookup() {
        publish(ScanState.Idle())
        openSetup().use { controller ->
            val activity = controller.get()
            val start = ReflectionHelpers.getField<Button>(activity, "scanButton")
            val request = startRequest(activity, 7)
            lookup = { false }
            publish(ScanState.Completed(ChannelScanController.ScanResult(1, 1, emptyList()), 7, ScanPurpose.SETUP_SCAN))
            activity.awaitInput()
            check(request.published && !activity.isFinishing && "再確認" in start.text)
            start.performClick()
            activity.awaitInput()
            check(!activity.isFinishing && shadowOf(activity).resultCode == Activity.RESULT_CANCELED)
            var calls = 0
            lookup = { ++calls == 1 }
            start.performClick()
            activity.awaitInput()
            check(calls == 1 && activity.isFinishing && shadowOf(activity).resultCode == Activity.RESULT_OK)
        }
    }

    @Test
    fun pendingCancelLookupAllowsFailureRenderingAndCannotCancelTheNextScan() {
        verifyCancelAcrossScans(pressAgain = false)
    }

    @Test
    fun newCancelDuringPreviousLookupStillTargetsTheNewScan() {
        verifyCancelAcrossScans(pressAgain = true)
        verifyCancelAcrossScans(pressAgain = true, failAt = 1)
        verifyCancelAcrossScans(pressAgain = true, failAt = 2)
        verifyCancelAcrossScans(pressAgain = true, failAt = 1, lastGeneration = 9)
    }

    private fun verifyCancelAcrossScans(
        pressAgain: Boolean,
        failAt: Int? = null,
        lastGeneration: Int = 8,
    ) {
        lookup = { true }
        publish(running)
        owner.set(ActiveScanTask(7, running.purpose, context))
        openSetup().use { controller ->
            val activity = controller.get()
            val cancel = ReflectionHelpers.getField<Button>(activity, "cancelButton")
            val status = ReflectionHelpers.getField<TextView>(activity, "statusView")
            val entered = CountDownLatch(1)
            val release = CountDownLatch(1)
            val lookups = AtomicInteger()
            val main = shadowOf(Looper.getMainLooper())
            lookup = {
                check(Looper.myLooper() !== Looper.getMainLooper())
                val call = lookups.incrementAndGet()
                if (call == 1) {
                    entered.countDown()
                    check(release.await(5, TimeUnit.SECONDS))
                }
                if (call == failAt) throw TransactionTooLargeException()
                true
            }
            try {
                check(cancel.performClick() && entered.await(5, TimeUnit.SECONDS))
                Thread { publish(ScanState.Failed("選局拒否", 7, running.purpose)) }.apply { start() }.join()
                main.idle()
                check("選局拒否" in status.text && !cancel.isEnabled)
                replaceScansWhileLookupIsPending(cancel, 8..lastGeneration, pressAgain)
            } finally {
                release.countDown()
            }
            activity.awaitInput()
            check(checkNotNull(owner.get()).cancelRequested.get() == (pressAgain && failAt != 2))
            check(("テレビ入力を確認できません" in status.text) == (failAt == 2))
            check(lookups.get() == if (pressAgain) 2 else 1)
        }
    }

    private fun replaceScansWhileLookupIsPending(
        cancel: Button,
        generations: IntRange,
        pressAgain: Boolean,
    ) {
        val main = shadowOf(Looper.getMainLooper())
        for (generation in generations) {
            owner.set(ActiveScanTask(generation, running.purpose, context))
            publish(running.copy(generation = generation))
            main.idle()
            check(cancel.isEnabled)
            if (pressAgain) {
                check(cancel.requestFocus())
                check(cancel.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_ENTER)))
                check(cancel.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_UP, KeyEvent.KEYCODE_ENTER)))
                main.idle()
            }
        }
    }

    @Test
    fun startPressExpiresWhenTheInterveningScanWasNeverDrawn() {
        val boot = running.copy(purpose = ScanPurpose.BOOT_EPG_SYNC)
        val result = ChannelScanController.ScanResult(1, 0, emptyList())
        verifyPressAcrossUnrenderedScan(boot, ScanState.Completed(result, boot.generation, boot.purpose))
        verifyPressAcrossUnrenderedScan(boot, ScanState.Idle(boot.generation))
    }

    private fun verifyPressAcrossUnrenderedScan(
        running: ScanState.Running,
        terminal: ScanState,
    ) {
        for (key in listOf(null, KeyEvent.KEYCODE_ENTER, KeyEvent.KEYCODE_DPAD_CENTER)) {
            publish(ScanState.Idle())
            openSetup().use { controller ->
                val activity = controller.get()
                val start = ReflectionHelpers.getField<Button>(activity, "scanButton")
                check(start.requestFocus())
                val location = IntArray(2)
                start.getLocationInWindow(location)
                val x = location[0] + start.width / 2f
                val y = location[1] + start.height / 2f
                val down = SystemClock.uptimeMillis()

                fun send(action: Int) {
                    if (key == null) {
                        val event = MotionEvent.obtain(down, SystemClock.uptimeMillis(), action, x, y, 0)
                        check(activity.dispatchTouchEvent(event))
                        event.recycle()
                    } else {
                        check(start.dispatchKeyEvent(KeyEvent(action, key)))
                    }
                }
                send(KeyEvent.ACTION_DOWN)
                Thread {
                    publish(running)
                    publish(terminal)
                }.apply { start() }.join()
                check("開始できます" in ReflectionHelpers.getField<TextView>(activity, "statusView").text)
                send(KeyEvent.ACTION_UP)
                controller.awaitInput()
                check(start.isEnabled && ChannelScanManager.currentState() === terminal && owner.get() == null)
                check(ReflectionHelpers.getField<SetupScanRequest?>(activity, "setupRequest") == null)
            }
        }
    }

    @Test
    fun returningToIdleDuringInputLookupInvalidatesStart() {
        publish(ScanState.Idle())
        openSetup().use { controller ->
            val activity = controller.get()
            val start = ReflectionHelpers.getField<Button>(activity, "scanButton")
            val entered = CountDownLatch(1)
            val release = CountDownLatch(1)
            lookup = {
                entered.countDown()
                check(release.await(5, TimeUnit.SECONDS))
                true
            }
            check(start.performClick())
            val idle = ScanState.Idle(running.generation)
            try {
                check(entered.await(5, TimeUnit.SECONDS))
                Thread {
                    publish(running.copy(purpose = ScanPurpose.BOOT_EPG_SYNC))
                    publish(idle)
                }.apply { start() }.join()
            } finally {
                release.countDown()
            }
            controller.awaitInput()
            check(start.isEnabled && ChannelScanManager.currentState() === idle && owner.get() == null)
            val retire = CountDownLatch(1)
            ChannelScanManager.prepareEpgRefresh { check(retire.await(5, TimeUnit.SECONDS)) }
            try {
                check(start.performClick())
                controller.awaitInput()
                val started = ChannelScanManager.currentState() as ScanState.Running
                check(started.purpose == ScanPurpose.SETUP_SCAN)
                check(ChannelScanManager.cancelIfCurrent(started.generation, started.purpose))
            } finally {
                retire.countDown()
            }
            val done = CountDownLatch(1)
            ChannelScanManager.prepareEpgRefresh { done.countDown() }
            check(done.await(5, TimeUnit.SECONDS))
        }
    }

    @Test
    fun resumeRestoresOnlyTheOriginalAction() {
        publish(ScanState.Idle())
        openSetup().use { controller ->
            val activity = controller.get()
            val start = ReflectionHelpers.getField<Button>(activity, "scanButton")
            val cancel = ReflectionHelpers.getField<Button>(activity, "cancelButton")
            val targets = ReflectionHelpers.getField<DailyEpgSchedule.TargetSelection>(activity, "epgTargets").button
            for (button in listOf(start, targets, cancel)) {
                if (button === cancel) {
                    publish(running)
                    shadowOf(Looper.getMainLooper()).idle()
                }
                check(button.requestFocus())
                controller.pause().resume().awaitInput()
                check(button.isFocused) { "復帰後の操作先が変わった ${button.text}" }
            }
            controller.pause()
            publish(running.copy(generation = 8))
            controller.resume().awaitInput()
            check(cancel.isEnabled && !cancel.isFocused)
            check(ReflectionHelpers.getField<TextView>(activity, "statusView").isFocused)
        }
    }

    @Test
    fun resumeRestoresRetryFocusOnlyWhileTheSameInputIsUnavailable() {
        for (published in listOf(false, true)) {
            publish(ScanState.Idle())
            openSetup().use { controller ->
                val activity = controller.get()
                val start = ReflectionHelpers.getField<Button>(activity, "scanButton")
                lookup = { false }
                if (published) {
                    startRequest(activity, 7)
                    val result = ChannelScanController.ScanResult(1, 1, emptyList())
                    publish(ScanState.Completed(result, 7, running.purpose))
                } else {
                    check(start.performClick())
                }
                controller.awaitInput()
                check("再確認" in start.text && start.requestFocus())
                controller.pause().resume().awaitInput()
                check("再確認" in start.text && start.isEnabled && start.isFocused)
                lookup = { true }
                controller.pause().resume().awaitInput()
                if (published) {
                    check(activity.isFinishing && shadowOf(activity).resultCode == Activity.RESULT_OK)
                } else {
                    check("開始" in start.text && start.isEnabled && !start.isFocused)
                }
            }
            owner.set(null)
        }
    }

    @Test
    fun manualRetryKeepsFocusOnlyWhileTheInputIsUnavailable() {
        for (moveFocus in listOf(false, true)) {
            publish(ScanState.Idle())
            openSetup().use { controller ->
                val activity = controller.get()
                val start = ReflectionHelpers.getField<Button>(activity, "scanButton")
                val status = ReflectionHelpers.getField<TextView>(activity, "statusView")
                val targets = ReflectionHelpers.getField<DailyEpgSchedule.TargetSelection>(activity, "epgTargets")
                check(start.requestFocus())
                lookup = { false }
                check(start.performClick())
                controller.awaitInput()
                check("再確認" in start.text && start.isFocused)
                check(start.performClick())
                controller.awaitInput()
                check("再確認" in start.text && start.isFocused)
                lookup = { true }
                check(start.performClick())
                if (moveFocus) check(targets.clock.requestFocus())
                controller.awaitInput()
                check(start.isEnabled && !start.isFocused)
                check(if (moveFocus) targets.clock.isFocused else status.isFocused)
            }
        }
    }

    @Test
    fun resumeKeepsTheFocusChosenDuringRevalidation() {
        publish(ScanState.Idle())
        openSetup().use { controller ->
            val activity = controller.get()
            val start = ReflectionHelpers.getField<Button>(activity, "scanButton")
            val layout = start.parent as ViewGroup
            val clock = layout.getChildAt(layout.indexOfChild(start) + 2)
            check(start.requestFocus())
            controller.pause().resume()
            check(!start.isEnabled && clock.requestFocus())
            controller.awaitInput()
            check(start.isEnabled && clock.isFocused)
        }
    }

    @Test
    fun resumeRefreshesThePendingBootNoticeExactlyOnce() {
        publish(ScanState.Idle())
        DirectBootGuard.markBootEpgSyncRequested(context, "test")
        val controller = openSetup()
        try {
            val status = ReflectionHelpers.getField<TextView>(controller.get(), "statusView")
            val notice = Regex("起動後EPG同期は保留中です")
            check(notice.findAll(status.text).count() == 1)
            val candidate = JapanIsdbScanPlan.isdbtUhf13To62().first()
            for (completed in listOf(0, 1, 2, 125)) {
                val current = candidate.takeIf { completed < 125 }
                publish(running.copy(progress = SetupScanProgress(completed, 125, current)))
                shadowOf(Looper.getMainLooper()).idle()
                check(notice.findAll(status.text).count() == 1)
            }
            DirectBootGuard.clearPending(context)
            publish(ScanState.Idle())
            shadowOf(Looper.getMainLooper()).idle()
            check(notice.findAll(status.text).count() == 0)
            for (pending in listOf(true, false, true)) {
                controller.pause()
                if (pending) {
                    DirectBootGuard.markBootEpgSyncRequested(context, "test")
                } else {
                    DirectBootGuard.clearPending(context)
                }
                controller.resume().awaitInput()
                check(notice.findAll(status.text).count() == if (pending) 1 else 0)
            }
        } finally {
            controller.close()
            DirectBootGuard.clearPending(context)
        }
    }

    @Test
    fun resumeSkipsQueuedLookupsFromObsoleteScreens() {
        publish(running)
        openSetup().use { controller ->
            val cancel = ReflectionHelpers.getField<Button>(controller.get(), "cancelButton")
            val calls = AtomicInteger()
            val entered = CountDownLatch(1)
            val release = CountDownLatch(1)
            lookup = {
                calls.incrementAndGet()
                entered.countDown()
                release.await(5, TimeUnit.SECONDS)
            }
            try {
                controller.pause().resume()
                check(entered.await(5, TimeUnit.SECONDS))
                repeat(5) { controller.pause().resume() }
                check(!cancel.isEnabled)
            } finally {
                release.countDown()
            }
            controller.awaitInput()
            check(calls.get() == 2 && cancel.isEnabled)
        }
    }

    @Test
    fun longDiagnosticsLeaveCompletionAndReleaseWarningVisibleAboveTheControls() {
        val candidate = JapanIsdbScanPlan.isdbtUhf13To62().first()
        for (rows in listOf(0, 30, 60)) {
            publish(running.copy(progress = SetupScanProgress(1, 1, null)))
            val task = ActiveScanTask(7, running.purpose, context)
            task.controller = AutoCloseable { throw TunerOneShotCloseFailure(IllegalStateException("close")) }
            owner.set(task)
            openSetup().use { controller ->
                val activity = controller.get()
                val status = ReflectionHelpers.getField<TextView>(activity, "statusView")
                val diagnostics = ReflectionHelpers.getField<TextView>(activity, "diagnosticsView")
                val start = ReflectionHelpers.getField<Button>(activity, "scanButton")
                val layout = start.parent as ViewGroup
                val clock = layout.getChildAt(layout.indexOfChild(start) + 2)
                check(clock.requestFocus())
                val messages = List(rows) { ChannelScanController.ScanDiagnostic(candidate, "受信できません") }
                publish(ScanState.Completed(ChannelScanController.ScanResult(rows, 0, messages), 7, running.purpose))
                shadowOf(Looper.getMainLooper()).idle()
                check("公開数=0" in status.text && status.fullyVisible() && start.isEnabled)
                check(clock.isFocused && clock.fullyVisible())
                check(diagnostics.text.lines().count { it.isNotBlank() } == rows)
                check(!finishScan(7))
                shadowOf(Looper.getMainLooper()).idle()
                check("公開数=0" in status.text && "端末を再起動" in status.text && !start.isEnabled)
                check(status.fullyVisible() && clock.isFocused && clock.fullyVisible())
            }
        }
    }

    @Test
    fun providerFailureSummaryAndReleaseWarningRemainVisibleWithLongDetails() {
        val failures = (1..12).map { TvProviderWriter.Diagnostic(null, "update", "provider更新対象行なし id=$it") }
        val terminal =
            ReflectionHelpers.callInstanceMethod<ChannelScanController.ScanTerminal>(
                ChannelScanController.Companion,
                "setupPublicationFailureTerminal",
                ReflectionHelpers.ClassParameter.from(List::class.java, failures),
            )
        val failure = ScanState.Failed(terminal.detail, 7, running.purpose, terminal.publicationFailures)
        verifyLongProviderFailure(failure, "登録に失敗", failures.map { "${it.operation}: ${it.message}" })
    }

    @Test
    @GraphicsMode(GraphicsMode.Mode.NATIVE)
    fun scanFailuresKeepTheReleaseWarningAboveTheLongDetails() {
        val details = List(25) { "SDK error line ${it + 1}" }
        val message = details.joinToString("\n")
        val failures =
            listOf(
                ChannelScanController.setupVisibilityCommitFailure(OperationApplicationException(message)),
                ChannelScanController.setupTuneFailure("選局に失敗しました", Tuner.RESULT_UNAVAILABLE, message),
                ChannelScanController.setupScanInternalFailure(IllegalStateException(message)),
            )
        for (terminal in failures) {
            val result = ChannelScanController.ScanResult(1, 3, emptyList(), terminal = terminal)
            val failure = ChannelScanManager.setupScanState(7, result) as ScanState.Failed
            verifyLongProviderFailure(failure, terminal.detail, details)
        }
    }

    private fun verifyLongProviderFailure(
        failure: ScanState.Failed,
        summary: String,
        details: List<String>,
    ) {
        for (releaseFails in listOf(false, true)) {
            publish(running.copy(progress = SetupScanProgress(1, 1, null, rollingBack = true)))
            val task = ActiveScanTask(7, running.purpose, context)
            if (releaseFails) {
                task.controller = AutoCloseable { throw TunerOneShotCloseFailure(IllegalStateException("close")) }
            }
            owner.set(task)
            openSetup().use { controller ->
                val activity = controller.get()
                val status = ReflectionHelpers.getField<TextView>(activity, "statusView")
                val diagnostics = ReflectionHelpers.getField<TextView>(activity, "diagnosticsView")
                val start = ReflectionHelpers.getField<Button>(activity, "scanButton")
                val layout = start.parent as ViewGroup
                val clock = layout.getChildAt(layout.indexOfChild(start) + 2)
                check(clock.requestFocus() || clock.requestFocusFromTouch())
                publish(failure)
                check(finishScan(7) == !releaseFails)
                shadowOf(Looper.getMainLooper()).idle()
                check("設定スキャン 失敗" in status.text && summary in status.text)
                check(("端末を再起動" in status.text) == releaseFails && start.isEnabled == !releaseFails)
                check(status.fullyVisible() && clock.isFocused && clock.fullyVisible())
                check(diagnostics.text.lines() == details)
            }
        }
    }

    private fun finishScan(generation: Int): Boolean =
        ReflectionHelpers.callInstanceMethod(
            ChannelScanManager,
            "finishScanIfCurrent",
            ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, generation),
        )

    private fun View.fullyVisible(): Boolean {
        val visible = Rect()
        return getLocalVisibleRect(visible) && visible.height() == height
    }

    @Test
    fun startCheckCannotOutliveTheDisplayedStateOrTheResumedScreen() {
        publish(ScanState.Idle())
        openSetup().use { controller ->
            val activity = controller.get()
            val start = ReflectionHelpers.getField<Button>(activity, "scanButton")
            check(start.performClick())
            publish(running)
            publish(ScanState.Failed("選局拒否", 7, running.purpose))
            activity.awaitInput()
            check(start.isEnabled && owner.get() == null)
            check(start.performClick())
            controller.pause().resume().awaitInput()
            check(start.isEnabled && owner.get() == null)
        }
    }
}

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "w960dp-h540dp-land-television-xhdpi")
class SetupInputExpiryTest : SetupActivityTest() {
    @Test
    fun expiredCancelLookupKeepsTheFinalScanResultVisible() {
        for (rollingBack in listOf(false, true)) {
            lookup = { true }
            publish(running)
            openSetup().use { controller ->
                val activity = controller.get()
                startRequest(activity, running.generation)
                val cancel = ReflectionHelpers.getField<Button>(activity, "cancelButton")
                val status = ReflectionHelpers.getField<TextView>(activity, "statusView")
                val entered = CountDownLatch(1)
                val release = CountDownLatch(1)
                val calls = AtomicInteger()
                lookup = {
                    if (calls.incrementAndGet() == 1) {
                        entered.countDown()
                        check(release.await(5, TimeUnit.SECONDS))
                        throw TransactionTooLargeException()
                    }
                    true
                }
                try {
                    check(cancel.performClick() && entered.await(5, TimeUnit.SECONDS))
                    val finalizing = SetupScanProgress(125, 125, null, rollingBack = rollingBack)
                    publish(running.copy(progress = finalizing))
                    shadowOf(Looper.getMainLooper()).idle()
                    check(!cancel.isEnabled)
                } finally {
                    release.countDown()
                }
                activity.awaitInput()
                if (rollingBack) {
                    publish(ScanState.Failed("選局拒否", running.generation, running.purpose))
                    activity.awaitInput()
                    check("選局拒否" in status.text && !activity.isFinishing && calls.get() == 1)
                } else {
                    val result = ChannelScanController.ScanResult(1, 1, emptyList())
                    publish(ScanState.Completed(result, running.generation, running.purpose))
                    activity.awaitInput()
                    check(activity.isFinishing && shadowOf(activity).resultCode == Activity.RESULT_OK)
                    check(calls.get() == 2)
                }
            }
            owner.set(null)
        }
    }

    @Test
    fun blockedReleaseExpiresTheDisplayedStart() {
        val empty = ChannelScanController.ScanResult(1, 0, emptyList())
        val states =
            listOf(
                ScanState.Failed("選局拒否", running.generation, running.purpose),
                ScanState.Cancelled(running.generation, running.purpose),
                ScanState.Completed(empty, running.generation, running.purpose),
            )
        for (state in states) {
            verifyBlockedStart(state, lookupStarted = false)
            verifyBlockedStart(state, lookupStarted = true)
        }
    }

    private fun verifyBlockedStart(
        state: ScanState,
        lookupStarted: Boolean,
    ) {
        lookup = { true }
        val manager = ChannelScanManager
        val task = ActiveScanTask(running.generation, running.purpose, context)
        val closes = AtomicInteger()
        task.closing = true
        task.controller =
            AutoCloseable {
                closes.incrementAndGet()
                throw TunerOneShotCloseFailure(IllegalStateException("解放不能"))
            }
        owner.set(task)
        publish(state)
        openSetup().use { controller ->
            val activity = controller.get()
            val start = ReflectionHelpers.getField<Button>(activity, "scanButton")
            val status = ReflectionHelpers.getField<TextView>(activity, "statusView")
            val entered = CountDownLatch(1)
            val release = CountDownLatch(1)
            val calls = AtomicInteger()
            val worker = ReflectionHelpers.getField<ExecutorService>(activity, "inputWorker")
            if (!lookupStarted) worker.execute { check(release.await(5, TimeUnit.SECONDS)) }
            lookup = {
                calls.incrementAndGet()
                entered.countDown()
                check(release.await(5, TimeUnit.SECONDS))
                throw TransactionTooLargeException()
            }
            try {
                check(start.performClick())
                if (lookupStarted) check(entered.await(5, TimeUnit.SECONDS))
                check(!finishRelease(task.generation))
                shadowOf(Looper.getMainLooper()).idle()
                check(!start.isEnabled && "端末を再起動" in status.text)
                verifyBlockedAdmission(state)
            } finally {
                release.countDown()
            }
            activity.awaitInput()
            check(!start.isEnabled && "端末を再起動" in status.text)
            check(calls.get() == if (lookupStarted) 1 else 0)
            check(owner.get() === task && manager.currentState() === state && closes.get() == 1)
        }
        owner.set(null)
    }

    private fun verifyBlockedAdmission(state: ScanState) {
        val manager = ChannelScanManager
        var rejected = 0
        val done = CountDownLatch(1)
        check(
            manager.startIfIdle(context, "test", state) {
                check(it == null && !Thread.holdsLock(manager))
                rejected++
            } == null,
        )
        check(rejected == 1)
        manager.prepareEpgRefresh { done.countDown() }
        check(done.await(5, TimeUnit.SECONDS))
    }

    private fun finishRelease(generation: Int): Boolean =
        ReflectionHelpers.callInstanceMethod(
            ChannelScanManager,
            "finishScanIfCurrent",
            ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, generation),
        )

    @Test
    fun startRemainsValidWhenPendingReleaseSucceeds() {
        val manager = ChannelScanManager
        val task = ActiveScanTask(running.generation, running.purpose, context)
        val failed = ScanState.Failed("選局拒否", task.generation, task.purpose)
        owner.set(task)
        publish(failed)
        val shown = manager.currentSnapshot()
        check(shown.releaseStatus == ChannelScanManager.ReleaseStatus.PENDING && shown.canStartFrom())
        check(finishRelease(task.generation))
        val release = CountDownLatch(1)
        val drained = CountDownLatch(1)
        manager.prepareEpgRefresh { check(release.await(5, TimeUnit.SECONDS)) }
        try {
            checkNotNull(manager.startIfIdle(context, "test", shown.state))
            val next = manager.currentState() as ScanState.Running
            check(manager.cancelIfCurrent(next.generation, next.purpose))
        } finally {
            release.countDown()
            manager.prepareEpgRefresh { drained.countDown() }
            check(drained.await(5, TimeUnit.SECONDS))
        }
        check(owner.get() == null)
    }

    @Test
    fun liveAdmissionRetriesOnlyTheRemainingEngineAfterBlockedTunerRelease() {
        val manager = ChannelScanManager
        val task = ActiveScanTask(running.generation, running.purpose, context)
        val terminal = ScanState.Cancelled(task.generation, task.purpose)
        val tunerCloses = AtomicInteger()
        val engineCloses = AtomicInteger()
        task.controller =
            AutoCloseable {
                tunerCloses.incrementAndGet()
                throw TunerOneShotCloseFailure(IllegalStateException("チューナー解放不能"))
            }
        task.engine =
            AutoCloseable {
                check(engineCloses.incrementAndGet() > 1) { "一時的なSIエンジン解放失敗" }
            }
        owner.set(task)
        publish(terminal)
        check(!finishRelease(task.generation))
        check(tunerCloses.get() == 1 && engineCloses.get() == 1 && task.engine != null)
        repeat(2) {
            val drained = CountDownLatch(1)
            manager.beginLiveSessionCreation()
            try {
                manager.prepareEpgRefresh { drained.countDown() }
                check(drained.await(5, TimeUnit.SECONDS))
            } finally {
                manager.finishLiveSessionCreation(context)
            }
            check(tunerCloses.get() == 1 && engineCloses.get() == 2 && task.engine == null)
            check(owner.get() === task && task.controller != null)
            val snapshot = manager.currentSnapshot()
            check(snapshot.state === terminal && snapshot.releaseStatus == ChannelScanManager.ReleaseStatus.BLOCKED)
        }
    }

    @Test
    fun manualInputRetryRestoresTheLatestScanState() {
        val states =
            listOf(
                running.copy(generation = 8, purpose = ScanPurpose.BOOT_EPG_SYNC),
                ScanState.Idle(8),
                ScanState.Failed("選局拒否", 8, running.purpose),
            )
        for (state in states) {
            lookup = { true }
            publish(ScanState.Idle())
            openSetup().use { controller ->
                val activity = controller.get()
                val start = ReflectionHelpers.getField<Button>(activity, "scanButton")
                val cancel = ReflectionHelpers.getField<Button>(activity, "cancelButton")
                val status = ReflectionHelpers.getField<TextView>(activity, "statusView")
                lookup = { false }
                check(start.performClick())
                activity.awaitInput()
                check("再確認" in start.text)
                val entered = CountDownLatch(1)
                val release = CountDownLatch(1)
                lookup = {
                    entered.countDown()
                    check(release.await(5, TimeUnit.SECONDS))
                    true
                }
                try {
                    check(start.performClick() && entered.await(5, TimeUnit.SECONDS))
                    publish(state)
                } finally {
                    release.countDown()
                }
                activity.awaitInput()
                check("再確認" !in start.text && owner.get() == null)
                check(cancel.isEnabled == (state is ScanState.Running))
                if (state is ScanState.Failed) check(state.message in status.text)
            }
        }
    }
}
