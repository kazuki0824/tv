package com.maleicacid.tvinput.tis

import android.app.Activity
import android.content.Context
import android.content.DialogInterface
import android.os.Looper
import android.os.TransactionTooLargeException
import android.view.View
import android.widget.Button
import android.widget.LinearLayout
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.fakes.BaseCursor
import org.robolectric.shadows.ShadowAlertDialog
import org.robolectric.util.ReflectionHelpers
import java.util.concurrent.CompletableFuture
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class DailyEpgScheduleTest {
    @Test
    fun repeatedTargetClicksShareOneDialogUntilDismissalAndCanRetryFailedQueries() {
        Robolectric.buildActivity(Activity::class.java).setup().use { controller ->
            val activity = controller.get()
            val layout = LinearLayout(activity)
            DailyEpgSchedule.addSettings(activity, layout) { it("input.test") }
            val button = layout.getChildAt(1) as Button
            val resolver = shadowOf(activity.applicationContext.contentResolver)
            val main = shadowOf(Looper.getMainLooper())
            for (failQuery in listOf(false, true)) {
                val queryThread = CompletableFuture<Thread>()
                resolver.setCursor(
                    object : BaseCursor() {
                        override fun moveToNext(): Boolean {
                            check(queryThread.complete(Thread.currentThread()))
                            check(!failQuery)
                            return false
                        }

                        override fun close() = Unit
                    },
                )
                button.performClick()
                check(!button.isEnabled)
                button.performClick()
                val worker = queryThread.get(5, TimeUnit.SECONDS)
                worker.join(TimeUnit.SECONDS.toMillis(5))
                check(!worker.isAlive)
                main.idle()
                if (!failQuery) {
                    check(!button.isEnabled)
                    val dialog = ShadowAlertDialog.getLatestAlertDialog()
                    check(dialog.isShowing)
                    dialog.dismiss()
                    main.idle()
                }
                check(button.isEnabled)
            }
        }
    }

    @Test
    fun lostInputDiscardsPendingResultAndCannotChangeSavedServices() {
        Robolectric.buildActivity(Activity::class.java).setup().use { controller ->
            val activity = controller.get()
            val context = activity.createDeviceProtectedStorageContext()
            val prefs = context.getSharedPreferences("daily_epg", Context.MODE_PRIVATE)
            val saved = setOf("1/2/3")
            prefs.edit().putStringSet("services", saved).apply()
            var input: String? = "test"
            val selection = DailyEpgSchedule.addSettings(activity, LinearLayout(activity)) { it(input) }
            val main = shadowOf(Looper.getMainLooper())
            val button = selection.button
            queryEmptyChannels(activity, button)
            input = null
            main.idle()
            check(ShadowAlertDialog.getLatestAlertDialog()?.isShowing != true && button.isEnabled)
            input = "test"
            queryEmptyChannels(activity, button)
            selection.setInput(null)
            selection.setInput("test")
            main.idle()
            check(ShadowAlertDialog.getLatestAlertDialog()?.isShowing != true && button.isEnabled)
            for (action in listOf(DialogInterface.BUTTON_POSITIVE, DialogInterface.BUTTON_NEUTRAL)) {
                queryEmptyChannels(activity, button)
                main.idle()
                val dialog = ShadowAlertDialog.getLatestAlertDialog()
                check(dialog.isShowing)
                input = null
                dialog.getButton(action).performClick()
                main.idle()
                check(prefs.getStringSet("services", null) == saved && !dialog.isShowing && button.isEnabled)
                input = "test"
            }
            queryEmptyChannels(activity, button)
            main.idle()
            val old = ShadowAlertDialog.getLatestAlertDialog()
            check(old.isShowing)
            selection.setInput(null)
            main.idle()
            check(!old.isShowing && prefs.getStringSet("services", null) == saved)
            selection.setInput("test")
            queryEmptyChannels(activity, button)
            main.idle()
            val fresh = ShadowAlertDialog.getLatestAlertDialog()
            check(fresh !== old && fresh.isShowing)
            fresh.getButton(DialogInterface.BUTTON_NEUTRAL).performClick()
            main.idle()
            check(!prefs.contains("services"))
        }
    }

    @Test
    fun failedInputLookupCannotShowOrSaveChannelSelection() {
        val failAt = AtomicInteger()
        val input =
            registerSetupInput {
                if (failAt.decrementAndGet() == 0) throw TransactionTooLargeException("入力一覧取得失敗")
                true
            }
        val controller = Robolectric.buildActivity(SetupActivity::class.java, input.createSetupIntent())
        try {
            val activity = controller.setup().awaitInput().get()
            val button = ReflectionHelpers.getField<DailyEpgSchedule.TargetSelection>(activity, "epgTargets").button
            val prefs = activity.createDeviceProtectedStorageContext().getSharedPreferences("daily_epg", 0)
            val saved = setOf("1/2/3")
            prefs.edit().putStringSet("services", saved).apply()
            for (attempt in 1..2) {
                failAt.set(attempt)
                if (attempt == 1) button.performClick() else queryEmptyChannels(activity, button)
                activity.awaitInput()
                check(button.visibility == View.GONE && ShadowAlertDialog.getLatestAlertDialog()?.isShowing != true)
                controller.pause().resume().awaitInput()
                check(button.isShown && button.isEnabled)
            }
            for (action in listOf(DialogInterface.BUTTON_POSITIVE, DialogInterface.BUTTON_NEUTRAL)) {
                queryEmptyChannels(activity, button)
                activity.awaitInput()
                val dialog = ShadowAlertDialog.getLatestAlertDialog()
                check(dialog.isShowing)
                failAt.set(1)
                dialog.getButton(action).performClick()
                activity.awaitInput()
                check(!dialog.isShowing && button.visibility == View.GONE)
                check(prefs.getStringSet("services", null) == saved)
                controller.pause().resume().awaitInput()
                check(button.isShown && button.isEnabled)
            }
            queryEmptyChannels(activity, button)
            activity.awaitInput()
            ShadowAlertDialog.getLatestAlertDialog().getButton(DialogInterface.BUTTON_POSITIVE).performClick()
            activity.awaitInput()
            check(prefs.getStringSet("services", null) == emptySet<String>())
        } finally {
            controller.close()
            shadowOf(RuntimeEnvironment.getApplication()).removeSystemService(Context.TV_INPUT_SERVICE)
        }
    }

    @Test
    fun confirmedSelectionSurvivesPauseOnlyWithTheSameInputOnResume() {
        try {
            for (action in listOf(DialogInterface.BUTTON_POSITIVE, DialogInterface.BUTTON_NEUTRAL)) {
                checkPausedSave(action, restored = true)
                checkPausedSave(action, restored = false)
            }
        } finally {
            shadowOf(RuntimeEnvironment.getApplication()).removeSystemService(Context.TV_INPUT_SERVICE)
        }
    }

    private fun checkPausedSave(
        action: Int,
        restored: Boolean,
    ) {
        val entered = CountDownLatch(1)
        val release = CountDownLatch(1)
        var saving = false
        var available = true
        val input =
            registerSetupInput {
                if (saving) {
                    entered.countDown()
                    check(release.await(5, TimeUnit.SECONDS))
                }
                available
            }
        val controller = Robolectric.buildActivity(SetupActivity::class.java, input.createSetupIntent())
        try {
            val activity = controller.setup().awaitInput().get()
            val targets = ReflectionHelpers.getField<DailyEpgSchedule.TargetSelection>(activity, "epgTargets").button
            val prefs = activity.createDeviceProtectedStorageContext().getSharedPreferences("daily_epg", 0)
            val saved = setOf("1/2/3")
            prefs.edit().putStringSet("services", saved).apply()
            queryEmptyChannels(activity, targets)
            activity.awaitInput()
            saving = true
            ShadowAlertDialog.getLatestAlertDialog().getButton(action).performClick()
            shadowOf(Looper.getMainLooper()).idle()
            check(entered.await(5, TimeUnit.SECONDS))
            controller.pause()
            release.countDown()
            activity.awaitInput()
            check(prefs.getStringSet("services", null) == saved)
            available = restored
            controller.resume().awaitInput()
            val expected =
                when {
                    !restored -> saved
                    action == DialogInterface.BUTTON_POSITIVE -> emptySet()
                    else -> null
                }
            check(prefs.getStringSet("services", null) == expected)
        } finally {
            release.countDown()
            controller.close()
        }
    }

    @Test
    fun lostAndRestoredInputCannotStartOverlappingChannelQueries() {
        Robolectric.buildActivity(Activity::class.java).setup().use { controller ->
            val activity = controller.get()
            val selection = DailyEpgSchedule.addSettings(activity, LinearLayout(activity)) { it("input.test") }
            val button = selection.button
            val calls = AtomicInteger()
            val started = CompletableFuture<Thread>()
            val release = CountDownLatch(1)
            shadowOf(activity.applicationContext.contentResolver).setCursor(
                object : BaseCursor() {
                    override fun moveToNext(): Boolean {
                        calls.incrementAndGet()
                        started.complete(Thread.currentThread())
                        check(release.await(5, TimeUnit.SECONDS))
                        return false
                    }

                    override fun close() = Unit
                },
            )
            button.performClick()
            val worker = started.get(5, TimeUnit.SECONDS)
            try {
                repeat(3) {
                    selection.setInput(null)
                    selection.setInput("input.test")
                    button.performClick()
                    check(!button.isEnabled)
                }
            } finally {
                release.countDown()
                worker.join(TimeUnit.SECONDS.toMillis(5))
            }
            shadowOf(Looper.getMainLooper()).idle()
            check(!worker.isAlive && calls.get() == 1 && button.isEnabled)
            check(ShadowAlertDialog.getLatestAlertDialog()?.isShowing != true)
            queryEmptyChannels(activity, button)
            shadowOf(Looper.getMainLooper()).idle()
            check(ShadowAlertDialog.getLatestAlertDialog().isShowing)
        }
    }

    private fun queryEmptyChannels(
        activity: Activity,
        button: Button,
    ) {
        val started = CompletableFuture<Thread>()
        shadowOf(activity.applicationContext.contentResolver).setCursor(
            object : BaseCursor() {
                override fun moveToNext(): Boolean {
                    started.complete(Thread.currentThread())
                    return false
                }

                override fun close() = Unit
            },
        )
        button.performClick()
        if (activity is SetupActivity) activity.awaitInput()
        val worker = started.get(5, TimeUnit.SECONDS)
        worker.join(TimeUnit.SECONDS.toMillis(5))
        check(!worker.isAlive)
    }
}
