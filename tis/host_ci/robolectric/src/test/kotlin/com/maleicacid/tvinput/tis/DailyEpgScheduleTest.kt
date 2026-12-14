package com.maleicacid.tvinput.tis

import android.app.Activity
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
import java.util.concurrent.TimeUnit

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
}
