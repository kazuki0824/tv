package com.maleicacid.tvinput.tis

import android.app.Activity
import android.content.Context
import android.content.DialogInterface
import android.os.Looper
import android.widget.Button
import android.widget.LinearLayout
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.fakes.BaseCursor
import org.robolectric.shadows.ShadowAlertDialog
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
            DailyEpgSchedule.addSettings(activity, layout) { "input.test" }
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
            val selection = DailyEpgSchedule.addSettings(activity, LinearLayout(activity)) { input }
            val main = shadowOf(Looper.getMainLooper())
            val button = selection.button
            queryEmptyChannels(activity, button)
            input = null
            main.idle()
            check(ShadowAlertDialog.getLatestAlertDialog()?.isShowing != true && button.isEnabled)
            input = "test"
            queryEmptyChannels(activity, button)
            selection.setAvailable(false)
            selection.setAvailable(true)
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
            selection.setAvailable(false)
            main.idle()
            check(!old.isShowing && prefs.getStringSet("services", null) == saved)
            selection.setAvailable(true)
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
    fun lostAndRestoredInputCannotStartOverlappingChannelQueries() {
        Robolectric.buildActivity(Activity::class.java).setup().use { controller ->
            val activity = controller.get()
            val selection = DailyEpgSchedule.addSettings(activity, LinearLayout(activity)) { "input.test" }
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
                    selection.setAvailable(false)
                    selection.setAvailable(true)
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
        val worker = started.get(5, TimeUnit.SECONDS)
        worker.join(TimeUnit.SECONDS.toMillis(5))
        check(!worker.isAlive)
    }
}
