// 画面の寸法、走査の世代、BSの物理チャンネルは各再現条件の固定値。
@file:Suppress("MagicNumber")

package com.maleicacid.tvinput.tis

import android.app.Activity
import android.content.Intent
import android.graphics.Insets
import android.graphics.Rect
import android.os.Binder
import android.os.Bundle
import android.os.Looper
import android.os.Parcel
import android.os.SystemClock
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup
import android.view.WindowInsets
import android.widget.Button
import android.widget.ProgressBar
import android.widget.ScrollView
import android.widget.TextView
import com.maleicacid.tvinput.aribsi.AribSiEngine
import com.maleicacid.tvinput.tis.ChannelScanManager.ActiveScanTask
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowToast
import org.robolectric.util.ReflectionHelpers
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit

@RunWith(RobolectricTestRunner::class)
@Config(
    sdk = [35],
    qualifiers = "w960dp-h540dp-land-television-xhdpi",
    instrumentedPackages = ["com.maleicacid.tvinput.aribsi"],
    shadows = [
        TunerFrontendLeaseTransitionTest.NativeTuner::class,
        TunerFrontendLeaseTransitionTest.NativeTrm::class,
        TunerFrontendLeaseTransitionTest.NativeFilter::class,
        TunerFrontendLeaseTransitionTest.SiEngineBoundary::class,
    ],
)
class SetupScanInteractionTest : SetupActivityTest() {
    @Test
    fun missingAndForeignInputCannotObserveOrCancelAnActiveScan() {
        val task = ActiveScanTask(7, ScanPurpose.SETUP_SCAN, context)
        owner.set(task)
        val progress = SetupScanProgress(50, 125, JapanIsdbScanPlan.isdbtCatvC13ToC63().first())
        publish(running.copy(progress = progress))
        val foreign = Intent().putExtra("android.media.tv.extra.INPUT_ID", "other.input")
        for (request in listOf(Intent(), foreign)) {
            Robolectric.buildActivity(SetupActivity::class.java, request).setup().awaitInput().use { controller ->
                val activity = controller.get()
                val status = ReflectionHelpers.getField<TextView>(activity, "statusView")
                val start = ReflectionHelpers.getField<Button>(activity, "scanButton")
                val cancel = ReflectionHelpers.getField<Button>(activity, "cancelButton")
                val bar = ReflectionHelpers.getField<ProgressBar>(activity, "progressBar")
                publish(running.copy(progress = progress))
                check("不正な設定要求" in status.text && "CATV" !in status.text)
                check(!start.isEnabled && !cancel.isEnabled && bar.visibility == View.GONE)
                cancel.performClick()
                check(!task.cancelRequested.get() && owner.get() === task)
            }
        }
    }

    @Test
    fun cancelTargetsOnlyTheDisplayedGenerationAndPurpose() {
        publish(ScanState.Running(0L, 7, ScanPurpose.BOOT_EPG_SYNC))
        openSetup().use { controller ->
            val cancel = ReflectionHelpers.getField<Button>(controller.get(), "cancelButton")
            check(cancel.isEnabled)
            val next = ActiveScanTask(8, ScanPurpose.BACKGROUND_MAINTENANCE, context)
            owner.set(next)
            val maintenance = ScanState.Running(0L, 8, next.purpose)
            Thread { publish(maintenance) }.apply { start() }.join()
            check(cancel.performClick())
            controller.awaitInput()
            check(!next.cancelRequested.get())
            check(cancel.performClick())
            controller.awaitInput()
            check(next.cancelRequested.get())
        }
    }

    @Test
    fun staleTouchClickQueuedAfterMaintenanceNotificationCannotCancelIt() {
        val boot = running.copy(purpose = ScanPurpose.BOOT_EPG_SYNC)
        publish(boot)
        openSetup().use { controller ->
            val activity = controller.get()
            val cancel = ReflectionHelpers.getField<Button>(activity, "cancelButton")
            val next = ActiveScanTask(8, ScanPurpose.BACKGROUND_MAINTENANCE, context)
            val main = shadowOf(Looper.getMainLooper())
            main.idle()
            val location = IntArray(2)
            cancel.getLocationInWindow(location)
            val x = location[0] + cancel.width / 2f
            val y = location[1] + cancel.height / 2f
            val down = SystemClock.uptimeMillis()

            fun touch(action: Int) {
                val event = MotionEvent.obtain(down, SystemClock.uptimeMillis(), action, x, y, 0)
                check(activity.dispatchTouchEvent(event))
                event.recycle()
            }

            touch(MotionEvent.ACTION_DOWN)
            owner.set(next)
            Thread {
                publish(ScanState.Completed(ChannelScanController.ScanResult(0, 0, emptyList()), 7, boot.purpose))
                publish(ScanState.Running(0L, 8, next.purpose))
            }.apply { start() }.join()
            touch(MotionEvent.ACTION_UP)
            controller.awaitInput()
            check(!next.cancelRequested.get() && cancel.isEnabled)
            touch(MotionEvent.ACTION_DOWN)
            touch(MotionEvent.ACTION_UP)
            controller.awaitInput()
            check(next.cancelRequested.get())
        }
    }

    @Test
    fun heldConfirmKeySurvivesOnlyProgressOfTheSameScan() {
        for (key in listOf(KeyEvent.KEYCODE_ENTER, KeyEvent.KEYCODE_DPAD_CENTER)) {
            publish(running)
            openSetup().use { controller ->
                val cancel = ReflectionHelpers.getField<Button>(controller.get(), "cancelButton")
                check(cancel.requestFocus())
                for (next in listOf(running.copy(generation = 8), running.copy(purpose = ScanPurpose.BOOT_EPG_SYNC))) {
                    verifyHeldKey(cancel, key, next)
                }
            }
        }
    }

    private fun verifyHeldKey(
        cancel: Button,
        key: Int,
        next: ScanState.Running,
    ) {
        val candidate = JapanIsdbScanPlan.isdbtUhf13To62().first()
        publish(running)
        val main = shadowOf(Looper.getMainLooper())
        main.idle()
        check(cancel.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, key)) && cancel.isPressed)
        val task = ActiveScanTask(next.generation, next.purpose, context)
        owner.set(task)
        publish(next)
        main.idle()
        cancel.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_UP, key))
        (cancel.context as SetupActivity).awaitInput()
        check(!task.cancelRequested.get())
        check(cancel.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, key)))
        if (next.purpose == ScanPurpose.SETUP_SCAN) {
            publish(next.copy(progress = SetupScanProgress(0, 1, candidate)))
            main.idle()
        }
        check(cancel.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_UP, key)))
        (cancel.context as SetupActivity).awaitInput()
        check(task.cancelRequested.get())
    }

    @Test
    fun releasingEnterWhileEngineClosesKeepsTheCommittedFailure() {
        val task = ActiveScanTask(7, ScanPurpose.SETUP_SCAN, context)
        task.controller = AutoCloseable {}
        val closing = CountDownLatch(1)
        val release = CountDownLatch(1)
        task.engine =
            AutoCloseable {
                closing.countDown()
                check(release.await(10, TimeUnit.SECONDS))
            }
        owner.set(task)
        publish(running)
        val failure = ScanState.Failed("選局拒否", 7, task.purpose)
        openSetup().use { controller ->
            val activity = controller.get()
            val cancel = ReflectionHelpers.getField<Button>(activity, "cancelButton")
            check(cancel.requestFocus())
            check(cancel.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_ENTER)))
            val executor = Executors.newSingleThreadExecutor()
            val job =
                executor.submit<Boolean> {
                    ReflectionHelpers.callInstanceMethod<Unit>(
                        ChannelScanManager,
                        "setTerminalStateIfCurrent",
                        ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, task.generation),
                        ReflectionHelpers.ClassParameter.from(ScanState::class.java, failure),
                    )
                    ChannelScanManager.finishScanRelease(task, owner) { throw it }
                }
            try {
                check(closing.await(5, TimeUnit.SECONDS))
                check(task.controller == null && task.closing && cancel.isEnabled && cancel.isPressed)
                check(cancel.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_UP, KeyEvent.KEYCODE_ENTER)))
                activity.awaitInput()
                check(!task.cancelRequested.get() && ChannelScanManager.currentState() === failure)
            } finally {
                release.countDown()
                executor.shutdown()
            }
            check(job.get(5, TimeUnit.SECONDS) && owner.get() == null)
            shadowOf(Looper.getMainLooper()).idle()
            check(failure.message in ReflectionHelpers.getField<TextView>(activity, "statusView").text)
        }
    }

    @Test
    fun missingRegisteredInputSuspendsOperationsUntilTheSameInputReturns() {
        publish(ScanState.Idle())
        openSetup().use { controller ->
            val activity = controller.get()
            val status = ReflectionHelpers.getField<TextView>(activity, "statusView")
            val start = ReflectionHelpers.getField<Button>(activity, "scanButton")
            val cancel = ReflectionHelpers.getField<Button>(activity, "cancelButton")
            val targets = ReflectionHelpers.getField<DailyEpgSchedule.TargetSelection>(activity, "epgTargets").button
            val task = ActiveScanTask(7, ScanPurpose.SETUP_SCAN, context)
            inputAvailable = false
            start.performClick()
            activity.awaitInput()
            check(owner.get() == null && targets.visibility == View.GONE)
            owner.set(task)
            publish(running)
            targets.performClick()
            activity.awaitInput()
            cancel.performClick()
            check(!task.cancelRequested.get() && !cancel.isEnabled && "確認できません" in status.text)
            controller.pause().stop()
            inputAvailable = true
            controller
                .restart()
                .start()
                .resume()
                .awaitInput()
            check(!start.isEnabled && cancel.isEnabled && targets.isShown && "準備中" in status.text)
            publish(ScanState.Idle())
            owner.set(null)
            inputAvailable = false
            targets.performClick()
            activity.awaitInput()
            check(targets.visibility == View.GONE && "再確認" in start.text)
            inputAvailable = true
            start.performClick()
            activity.awaitInput()
            check(start.isEnabled && "スキャン開始" in start.text && targets.isShown && owner.get() == null)
            val tuned = CountDownLatch(1)
            TunerFrontendLeaseTransitionTest.NativeTuner.onTuneRequest = { tuned.countDown() }
            try {
                start.performClick()
                activity.awaitInput()
                check(tuned.await(5, TimeUnit.SECONDS))
            } finally {
                TunerFrontendLeaseTransitionTest.NativeTuner.onTuneRequest = null
                val drained = CountDownLatch(1)
                ChannelScanManager.prepareEpgRefresh { drained.countDown() }
                check(drained.await(5, TimeUnit.SECONDS))
            }
        }
    }

    @Test
    fun recreationRemembersOnlyTheVerifiedInputAndRequiresRevalidation() {
        publish(running)
        val saved = Bundle()
        openSetup().use { controller ->
            val request = startRequest(controller.get(), 7)
            inputAvailable = false
            controller
                .pause()
                .resume()
                .awaitInput()
                .recreate()
                .awaitInput()
            val activity = controller.get()
            val start = ReflectionHelpers.getField<Button>(activity, "scanButton")
            val cancel = ReflectionHelpers.getField<Button>(activity, "cancelButton")
            val status = ReflectionHelpers.getField<TextView>(activity, "statusView")
            val candidate = JapanIsdbScanPlan.isdbtUhf13To62().first()
            publish(running.copy(progress = SetupScanProgress(0, 1, candidate)))
            check("再確認" in start.text && "UHF" !in status.text && !cancel.isEnabled)
            controller.pause().saveInstanceState(saved)
            inputAvailable = true
            controller.resume().awaitInput()
            check("UHF" in status.text && cancel.isEnabled && !start.isEnabled)
            check(ReflectionHelpers.getField<SetupScanRequest>(activity, "setupRequest") === request)
        }
        val foreign = Intent().putExtra("android.media.tv.extra.INPUT_ID", "other.input")
        val reopened = Robolectric.buildActivity(SetupActivity::class.java, foreign)
        reopened.create(saved).start().resume().awaitInput().use { controller ->
            val activity = controller.get()
            check("不正な設定要求" in ReflectionHelpers.getField<TextView>(activity, "statusView").text)
            check(ReflectionHelpers.getField<SetupScanRequest?>(activity, "setupRequest") == null)
        }
    }

    @Test
    fun publicationRechecksInputBeforeReturningSuccess() {
        publish(running)
        openSetup().use { controller ->
            val activity = controller.get()
            startRequest(activity, 7)
            val result = ChannelScanController.ScanResult(1, 1, emptyList())
            val completed = ScanState.Completed(result, 7, ScanPurpose.SETUP_SCAN)
            Thread { publish(completed) }.apply { start() }.join()
            inputAvailable = false
            activity.awaitInput()
            check(!activity.isFinishing && shadowOf(activity).resultCode == Activity.RESULT_CANCELED)
            check("再確認" in ReflectionHelpers.getField<Button>(activity, "scanButton").text)
            inputAvailable = true
            controller.pause().resume().awaitInput()
            check(activity.isFinishing && shadowOf(activity).resultCode == Activity.RESULT_OK)
        }
    }

    @Test
    fun detachedScreenKeepsItsOwnPublicationAfterAnotherSetupSucceeds() {
        publish(running)
        val result = ChannelScanController.ScanResult(1, 1, emptyList())
        openSetup().use { first ->
            startRequest(first.get(), 7)
            inputAvailable = false
            first.pause().resume().awaitInput()
            publish(ScanState.Completed(result, 7, ScanPurpose.SETUP_SCAN))
            check(!first.get().isFinishing)
            inputAvailable = true
            publish(running.copy(generation = 8))
            openSetup().use { second ->
                check(!second.get().isFinishing)
                startRequest(second.get(), 8)
                publish(ScanState.Completed(result, 8, ScanPurpose.SETUP_SCAN))
                second.awaitInput()
                check(second.get().isFinishing && shadowOf(second.get()).resultCode == Activity.RESULT_OK)
            }
            first.pause().resume().awaitInput()
            check(first.get().isFinishing && shadowOf(first.get()).resultCode == Activity.RESULT_OK)
        }
    }

    @Test
    fun sameRequestSurvivesActivityDestructionBeforeOrAfterPublication() {
        for (publishFirst in listOf(false, true)) {
            publish(running)
            val saved = Bundle()
            val request =
                openSetup().use { original ->
                    val started = startRequest(original.get(), 7)
                    original.pause().stop().saveInstanceState(saved)
                    started
                }
            val parcel = Parcel.obtain()
            val restored =
                try {
                    parcel.writeBundle(saved)
                    parcel.setDataPosition(0)
                    checkNotNull(parcel.readBundle(javaClass.classLoader))
                } finally {
                    parcel.recycle()
                }
            val result = ChannelScanController.ScanResult(1, 1, emptyList())
            val completed = ScanState.Completed(result, 7, ScanPurpose.SETUP_SCAN)
            if (publishFirst) {
                publish(completed)
                owner.set(null)
            }
            val reopened = Robolectric.buildActivity(SetupActivity::class.java, intent)
            reopened.create(restored).start().resume().awaitInput().use { next ->
                val activity = next.get()
                check(ReflectionHelpers.getField<SetupScanRequest>(activity, "setupRequest") === request)
                if (!publishFirst) {
                    check(!activity.isFinishing)
                    publish(completed)
                    next.awaitInput()
                }
                check(activity.isFinishing && shadowOf(activity).resultCode == Activity.RESULT_OK)
            }
        }
    }

    @Test
    fun foreignBinderCannotClaimAnotherRequestWithReusedGeneration() {
        publish(running)
        val saved = Bundle()
        openSetup().use { original ->
            startRequest(original.get(), 7)
            original.pause().saveInstanceState(saved)
        }
        // プロセスをまたいだ場合は元のローカルBinderを取り出せない。
        val key = saved.keySet().single { saved.getBinder(it) != null }
        saved.putBinder(key, Binder())
        owner.set(ActiveScanTask(7, ScanPurpose.SETUP_SCAN, context))
        val result = ChannelScanController.ScanResult(1, 1, emptyList())
        publish(ScanState.Completed(result, 7, ScanPurpose.SETUP_SCAN))
        check(owner.get()?.setupRequest?.published == true)
        for (state in listOf(ChannelScanManager.currentState(), ScanState.Running(0L, 8, ScanPurpose.BOOT_EPG_SYNC))) {
            publish(state)
            val controller = Robolectric.buildActivity(SetupActivity::class.java, intent)
            controller.create(saved).start().resume().awaitInput().use { restored ->
                val activity = restored.get()
                check(!activity.isFinishing && shadowOf(activity).resultCode == Activity.RESULT_CANCELED)
                check(ReflectionHelpers.getField<SetupScanRequest?>(activity, "setupRequest") == null)
            }
        }
    }

    @Test
    fun ownPublicationSurvivesNextSyncWhileDetachedOrWaitingForMainThread() {
        for (detached in listOf(false, true)) {
            for ((generation, count) in listOf(8 to 1, 7 to 0, 7 to 1)) {
                verifyPublication(detached, generation, count)
            }
        }
    }

    private fun verifyPublication(
        detached: Boolean,
        generation: Int,
        count: Int,
    ) {
        publish(running)
        openSetup().use { controller ->
            val activity = controller.get()
            startRequest(activity, 7)
            if (detached) {
                inputAvailable = false
                controller.pause().resume().awaitInput()
            }
            Thread {
                val result = ChannelScanController.ScanResult(1, count, emptyList())
                publish(ScanState.Completed(result, generation, ScanPurpose.SETUP_SCAN))
                publish(ScanState.Running(0L, 10, ScanPurpose.BOOT_EPG_SYNC))
            }.apply { start() }.join()
            val main = shadowOf(Looper.getMainLooper())
            if (detached) {
                main.idle()
                check(!activity.isFinishing)
                inputAvailable = true
                controller.pause().resume().awaitInput()
            }
            activity.awaitInput()
            val success = generation == 7 && count > 0
            check(activity.isFinishing == success)
            check((shadowOf(activity).resultCode == Activity.RESULT_OK) == success)
            if (!success) check("起動後EPG同期" in ReflectionHelpers.getField<TextView>(activity, "statusView").text)
        }
    }

    @Test
    fun commitFailureKeepsFullCountWhileSwitchingToRollback() {
        val progress = SetupScanProgress(1, 1, null)
        publish(running.copy(progress = progress))
        openSetup().use { controller ->
            val activity = controller.get()
            val status = ReflectionHelpers.getField<TextView>(activity, "statusView")
            val cancel = ReflectionHelpers.getField<Button>(activity, "cancelButton")
            check("反映中" in status.text && !cancel.isEnabled)
            publish(running.copy(progress = progress.copy(rollingBack = true)))
            shadowOf(Looper.getMainLooper()).idle()
            check("取り消し" in status.text && "1 / 1" in status.text && !cancel.isEnabled)
        }
    }

    @Test
    fun emptyBsBandsCloseCancellationBeforeReportingFullProgress() {
        val task = ActiveScanTask(7, ScanPurpose.SETUP_SCAN, context)
        owner.set(task)
        publish(running)
        openSetup().use { controller ->
            val activity = controller.get()
            val cancel = ReflectionHelpers.getField<Button>(activity, "cancelButton")
            check(cancel.isEnabled)
            val result = finalizeBsBands(task, cancel, setOf(7, 11, 17))
            check(result.scanned == 0 && result.published == 0)
            publish(ScanState.Completed(result, 7, ScanPurpose.SETUP_SCAN))
            shadowOf(Looper.getMainLooper()).idle()
            val status = ReflectionHelpers.getField<TextView>(activity, "statusView")
            check("選局候補数（BSはTSごと）=0" in status.text && !activity.isFinishing)
        }
    }

    @Test
    fun failedScanShowsRollbackWithOnlyCompletedChannels() {
        val task = ActiveScanTask(7, ScanPurpose.SETUP_SCAN, context)
        owner.set(task)
        publish(running)
        openSetup().use { controller ->
            val activity = controller.get()
            val cancel = ReflectionHelpers.getField<Button>(activity, "cancelButton")
            val status = ReflectionHelpers.getField<TextView>(activity, "statusView")
            val result = finalizeBsBands(task, cancel, setOf(7, 9))
            check(result.terminal.outcome == ChannelScanController.ScanTerminalOutcome.TUNE_REJECTED)
            check("取り消し" in status.text && "1 / 2" in status.text && "BS09" !in status.text)
            check(!cancel.isEnabled)
        }
    }

    private fun finalizeBsBands(
        task: ActiveScanTask,
        cancel: Button,
        channels: Set<Int>,
    ): ChannelScanController.ScanResult {
        val bands = JapanIsdbScanPlan.isdbsBsBands().filter { it.physicalChannel in channels }
        val entered = CountDownLatch(1)
        val release = CountDownLatch(1)
        val executor = Executors.newSingleThreadExecutor()
        AribSiEngine(context).use { engine ->
            ChannelScanController(context, "test", engine, task.purpose, task.cancelRequested).use { scan ->
                task.controller = scan
                val job =
                    executor.submit<ChannelScanController.ScanResult> {
                        scan.startInitialScan(bands) { progress ->
                            publish(running.copy(progress = progress))
                            if (progress.candidate == null) {
                                entered.countDown()
                                check(release.await(5, TimeUnit.SECONDS))
                            }
                        }
                    }
                try {
                    check(entered.await(5, TimeUnit.SECONDS))
                    shadowOf(Looper.getMainLooper()).idle()
                    check(!cancel.isEnabled && !scan.requestCancelScan())
                    cancel.performClick()
                    check(!task.cancelRequested.get())
                } finally {
                    release.countDown()
                    executor.shutdown()
                }
                return job.get(5, TimeUnit.SECONDS)
            }
        }
    }

    @Test
    fun publishedSetupWarnsOnceBeforeOrAfterTheActivityFinishes() {
        for (finishFirst in listOf(true, false)) {
            ShadowToast.reset()
            publish(running)
            val task = ActiveScanTask(7, ScanPurpose.SETUP_SCAN, context)
            task.controller = AutoCloseable { throw TunerOneShotCloseFailure(IllegalStateException("close")) }
            owner.set(task)
            openSetup().use { controller ->
                val activity = controller.get()
                ReflectionHelpers.setField(activity, "setupRequest", task.setupRequest)
                val result = ChannelScanController.ScanResult(1, 1, emptyList())
                val completed = ScanState.Completed(result, 7, ScanPurpose.SETUP_SCAN)
                Thread { publish(completed) }.apply { start() }.join()
                if (finishFirst) activity.awaitInput()
                check(activity.isFinishing == finishFirst)
                repeat(2) {
                    ReflectionHelpers.callInstanceMethod<Boolean>(
                        ChannelScanManager,
                        "finishScanIfCurrent",
                        ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, 7),
                    )
                }
                activity.awaitInput()
                check(activity.isFinishing && shadowOf(activity).resultCode == Activity.RESULT_OK)
                check(ChannelScanManager.currentState() === completed && owner.get() === task)
                check(ShadowToast.shownToastCount() == 1 && "端末を再起動" in ShadowToast.getTextOfLatestToast())
            }
            owner.set(null)
        }
    }

    @Test
    fun diagnosticsKeepTheFocusedButtonVisibleWithoutAnotherKeyPress() {
        val candidate = JapanIsdbScanPlan.isdbtUhf13To62().first()
        for (rows in listOf(0, 30, 60)) {
            publish(running.copy(progress = SetupScanProgress(1, 1, null)))
            openSetup().use { controller ->
                val activity = controller.get()
                val start = ReflectionHelpers.getField<Button>(activity, "scanButton")
                val layout = start.parent as ViewGroup
                val time = layout.getChildAt(layout.childCount - 3)
                val diagnostics = List(rows) { ChannelScanController.ScanDiagnostic(candidate, "受信できません") }
                val result = ChannelScanController.ScanResult(rows, 0, diagnostics)
                val main = shadowOf(Looper.getMainLooper())
                val completed = ScanState.Completed(result, 7, ScanPurpose.SETUP_SCAN)
                // 状態通知を受け、ボタンが有効になってから次のレイアウトまでにフォーカスが移る。
                publish(completed)
                main.runOneTask()
                check(start.requestFocus())
                main.idle()
                checkVisibleButton(start, rows)
                publish(running)
                main.idle()
                check(time.requestFocus())
                publish(running.copy(progress = SetupScanProgress(1, 1, null)))
                main.idle()
                checkVisibleButton(time, 0)
                publish(completed)
                main.idle()
                checkVisibleButton(time, rows)
            }
        }
    }

    private fun checkVisibleButton(
        focused: View,
        rows: Int,
    ) {
        check(focused is Button && focused.isFocused)
        val visible = Rect()
        check(focused.getLocalVisibleRect(visible) && visible.height() == focused.height) {
            "診断${rows}行で決定先 ${focused.text} が画面外 $visible"
        }
    }

    @Test
    fun dpadFocusStaysInsideBothSystemBarsAfterLongDiagnostics() {
        val candidate = JapanIsdbScanPlan.isdbtUhf13To62().first()
        val diagnostics = List(30) { ChannelScanController.ScanDiagnostic(candidate, "受信できません") }
        publish(ScanState.Completed(ChannelScanController.ScanResult(30, 0, diagnostics), 7, ScanPurpose.SETUP_SCAN))
        openSetup().use { controller ->
            val root = controller.get().requireViewById<ViewGroup>(android.R.id.content).getChildAt(0) as ViewGroup
            val bars = Insets.of(0, 120, 0, 64)
            val insets = WindowInsets.Builder().setInsets(WindowInsets.Type.systemBars(), bars).build()
            root.dispatchApplyWindowInsets(insets)
            root.measure(
                View.MeasureSpec.makeMeasureSpec(1920, View.MeasureSpec.EXACTLY),
                View.MeasureSpec.makeMeasureSpec(1080, View.MeasureSpec.EXACTLY),
            )
            root.layout(0, 0, 1920, 1080)
            val scroll = root.getChildAt(0) as ScrollView
            scroll.isSmoothScrollingEnabled = false
            val layout = scroll.getChildAt(0) as ViewGroup
            val time = layout.getChildAt(layout.childCount - 3)
            val target = layout.getChildAt(layout.childCount - 2)
            check(time.requestFocus())
            for ((key, button) in listOf(KeyEvent.KEYCODE_DPAD_DOWN to target, KeyEvent.KEYCODE_DPAD_UP to time)) {
                check(scroll.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, key)))
                scroll.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_UP, key))
                val visible = Rect()
                check(button.isFocused && button.getLocalVisibleRect(visible) && visible.height() == button.height)
            }
        }
    }
}
