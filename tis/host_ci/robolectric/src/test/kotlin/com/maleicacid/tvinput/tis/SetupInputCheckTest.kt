// 走査の世代と試験中の待ち時間を固定する。
@file:Suppress("MagicNumber")

package com.maleicacid.tvinput.tis

import android.app.Activity
import android.content.Context
import android.os.Looper
import android.os.TransactionTooLargeException
import android.widget.Button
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
import org.robolectric.util.ReflectionHelpers
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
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
@Config(sdk = [35])
class SetupInputCheckTest : SetupActivityTest() {
    @Test
    fun failedInputLookupDeniesActionsAndPreservesThePublishedRequest() {
        val fail = { throw TransactionTooLargeException("一覧取得失敗") }
        lookup = fail
        publish(ScanState.Idle)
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
    fun pendingCancelLookupAllowsFailureRenderingAndCannotCancelTheNextScan() {
        publish(running)
        owner.set(ActiveScanTask(7, running.purpose, context))
        openSetup().use { controller ->
            val activity = controller.get()
            val cancel = ReflectionHelpers.getField<Button>(activity, "cancelButton")
            val status = ReflectionHelpers.getField<TextView>(activity, "statusView")
            val entered = CountDownLatch(1)
            val release = CountDownLatch(1)
            val next = ActiveScanTask(8, running.purpose, context)
            lookup = {
                check(Looper.myLooper() !== Looper.getMainLooper())
                entered.countDown()
                release.await(5, TimeUnit.SECONDS)
            }
            try {
                check(cancel.performClick() && entered.await(5, TimeUnit.SECONDS))
                Thread { publish(ScanState.Failed("選局拒否", 7, running.purpose)) }.apply { start() }.join()
                shadowOf(Looper.getMainLooper()).idle()
                check("選局拒否" in status.text && !cancel.isEnabled)
                owner.set(next)
                publish(running.copy(generation = 8))
                check(cancel.isEnabled)
            } finally {
                release.countDown()
            }
            activity.awaitInput()
            check(!next.cancelRequested.get())
            cancel.performClick()
            activity.awaitInput()
            check(next.cancelRequested.get())
        }
    }

    @Test
    fun startCheckCannotOutliveTheDisplayedStateOrTheResumedScreen() {
        publish(ScanState.Idle)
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
