// 画面の寸法、走査の世代、BSの物理チャンネルは各再現条件の固定値。
@file:Suppress("MagicNumber")

package com.maleicacid.tvinput.tis

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.graphics.Insets
import android.graphics.Rect
import android.os.Looper
import android.view.KeyEvent
import android.view.View
import android.view.ViewGroup
import android.view.WindowInsets
import android.widget.Button
import android.widget.ProgressBar
import android.widget.ScrollView
import android.widget.TextView
import com.maleicacid.tvinput.aribsi.AribSiEngine
import com.maleicacid.tvinput.tis.ChannelScanManager.ActiveScanTask
import org.junit.After
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowToast
import org.robolectric.util.ReflectionHelpers
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicReference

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
class SetupScanInteractionTest {
    private val context = RuntimeEnvironment.getApplication()
    private val intent = registerSetupInput().createSetupIntent()
    private val previous = ChannelScanManager.currentState()
    private val owner = ReflectionHelpers.getField<AtomicReference<ActiveScanTask?>>(ChannelScanManager, "activeTask")
    private val running = ScanState.Running(0L, 7, ScanPurpose.SETUP_SCAN)

    @After
    fun restoreManager() {
        owner.set(null)
        ReflectionHelpers.setField(ChannelScanManager, "state", previous)
        shadowOf(context).removeSystemService(Context.TV_INPUT_SERVICE)
    }

    private fun publish(state: ScanState) {
        ReflectionHelpers.callInstanceMethod<Unit>(
            ChannelScanManager,
            "setState",
            ReflectionHelpers.ClassParameter.from(ScanState::class.java, state),
        )
    }

    @Test
    fun missingAndForeignInputCannotObserveOrCancelAnActiveScan() {
        val task = ActiveScanTask(7, ScanPurpose.SETUP_SCAN, context)
        owner.set(task)
        val progress = SetupScanProgress(50, 125, JapanIsdbScanPlan.isdbtCatvC13ToC63().first())
        publish(running.copy(progress = progress))
        val foreign = Intent().putExtra("android.media.tv.extra.INPUT_ID", "other.input")
        for (request in listOf(Intent(), foreign)) {
            Robolectric.buildActivity(SetupActivity::class.java, request).setup().use { controller ->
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
        Robolectric.buildActivity(SetupActivity::class.java, intent).setup().use { controller ->
            val cancel = ReflectionHelpers.getField<Button>(controller.get(), "cancelButton")
            check(cancel.isEnabled)
            val next = ActiveScanTask(8, ScanPurpose.BACKGROUND_MAINTENANCE, context)
            owner.set(next)
            val maintenance = ScanState.Running(0L, 8, next.purpose)
            Thread { publish(maintenance) }.apply { start() }.join()
            check(cancel.performClick() && !next.cancelRequested.get())
            shadowOf(Looper.getMainLooper()).idle()
            check(cancel.performClick() && next.cancelRequested.get())
        }
    }

    @Test
    fun emptyBsBandsCloseCancellationBeforeReportingFullProgress() {
        val task = ActiveScanTask(7, ScanPurpose.SETUP_SCAN, context)
        owner.set(task)
        publish(running)
        Robolectric.buildActivity(SetupActivity::class.java, intent).setup().use { controller ->
            val activity = controller.get()
            val cancel = ReflectionHelpers.getField<Button>(activity, "cancelButton")
            check(cancel.isEnabled)
            val result = scanEmptyBands(task, cancel)
            check(result.scanned == 0 && result.published == 0)
            publish(ScanState.Completed(result, 7, ScanPurpose.SETUP_SCAN))
            val status = ReflectionHelpers.getField<TextView>(activity, "statusView")
            check("選局候補数（BSはTSごと）=0" in status.text && !activity.isFinishing)
        }
    }

    private fun scanEmptyBands(
        task: ActiveScanTask,
        cancel: Button,
    ): ChannelScanController.ScanResult {
        val bands = JapanIsdbScanPlan.isdbsBsBands().filter { it.physicalChannel in setOf(7, 11, 17) }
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
            Robolectric.buildActivity(SetupActivity::class.java, intent).setup().use { controller ->
                val activity = controller.get()
                ReflectionHelpers.setField(activity, "setupGeneration", 7)
                val result = ChannelScanController.ScanResult(1, 1, emptyList())
                val completed = ScanState.Completed(result, 7, ScanPurpose.SETUP_SCAN)
                Thread { publish(completed) }.apply { start() }.join()
                if (finishFirst) shadowOf(Looper.getMainLooper()).idle()
                check(activity.isFinishing == finishFirst)
                repeat(2) {
                    ReflectionHelpers.callInstanceMethod<Boolean>(
                        ChannelScanManager,
                        "finishScanIfCurrent",
                        ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, 7),
                    )
                }
                shadowOf(Looper.getMainLooper()).idle()
                check(activity.isFinishing && shadowOf(activity).resultCode == Activity.RESULT_OK)
                check(ChannelScanManager.currentState() === completed && owner.get() === task)
                check(ShadowToast.shownToastCount() == 1 && "端末を再起動" in ShadowToast.getTextOfLatestToast())
            }
            owner.set(null)
        }
    }

    @Test
    fun dpadFocusStaysInsideBothSystemBarsAfterLongDiagnostics() {
        val candidate = JapanIsdbScanPlan.isdbtUhf13To62().first()
        val diagnostics = List(30) { ChannelScanController.ScanDiagnostic(candidate, "受信できません") }
        publish(ScanState.Completed(ChannelScanController.ScanResult(30, 0, diagnostics), 7, ScanPurpose.SETUP_SCAN))
        Robolectric.buildActivity(SetupActivity::class.java, intent).setup().use { controller ->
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
            val time = layout.getChildAt(layout.childCount - 2)
            val target = layout.getChildAt(layout.childCount - 1)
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
