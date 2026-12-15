package com.maleicacid.tvinput.tis

import android.app.Activity
import android.app.TimePickerDialog
import android.content.Context
import android.content.DialogInterface
import android.os.Handler
import android.os.Looper
import android.os.TransactionTooLargeException
import android.view.KeyEvent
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
import java.util.concurrent.ExecutorService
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
            DailyEpgSchedule
                .addSettings(activity, layout) { _, verified ->
                    verified("input.test")
                }.setInput("input.test")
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
            val selection =
                DailyEpgSchedule.addSettings(activity, LinearLayout(activity)) { _, verified -> verified(input) }
            selection.setInput("test")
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
    fun publishedSetupClosesSelectionAndKeepsDecisionsAlreadyAccepted() {
        for (all in listOf(false, true)) {
            verifySelectionDuringCompletion(all, confirmBeforeCompletion = false)
            for (key in listOf(KeyEvent.KEYCODE_ENTER, KeyEvent.KEYCODE_DPAD_CENTER)) {
                verifySelectionDuringCompletion(all, confirmBeforeCompletion = true, key = key)
            }
            for (failedLookups in listOf(setOf(1), setOf(2), setOf(1, 2))) {
                verifySelectionDuringCompletion(all, confirmBeforeCompletion = true, failedLookups = failedLookups)
            }
        }
    }

    private fun verifySelectionDuringCompletion(
        all: Boolean,
        confirmBeforeCompletion: Boolean,
        key: Int = KeyEvent.KEYCODE_ENTER,
        failedLookups: Set<Int> = emptySet(),
    ) {
        val entered = CountDownLatch(1)
        val release = CountDownLatch(1)
        val calls = AtomicInteger()
        var hold = false
        val input =
            registerSetupInput {
                if (hold) {
                    val call = calls.incrementAndGet()
                    if (call == 1) {
                        entered.countDown()
                        check(release.await(5, TimeUnit.SECONDS))
                    }
                    if (call in failedLookups) throw TransactionTooLargeException()
                }
                true
            }
        val setup = Robolectric.buildActivity(SetupActivity::class.java, input.createSetupIntent()).setup().awaitInput()
        setup.use { controller ->
            val activity = controller.get()
            val saved = setOf("1/2/3")
            val prefs = activity.createDeviceProtectedStorageContext().getSharedPreferences("daily_epg", 0)
            prefs.edit().putStringSet("services", saved).apply()
            val decision = selectionButton(activity, all)
            val dialog = ShadowAlertDialog.getLatestAlertDialog()
            hold = true
            try {
                if (confirmBeforeCompletion) {
                    check(decision.requestFocus())
                    check(decision.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, key)))
                    val handler = Handler(Looper.getMainLooper())
                    handler.post { check(decision.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_UP, key))) }
                    handler.post { publishSetupResult(activity) }
                    shadowOf(Looper.getMainLooper()).idle()
                } else {
                    publishSetupResult(activity)
                }
                check(entered.await(5, TimeUnit.SECONDS))
                check(!dialog.isShowing && !activity.isFinishing)
                if (!confirmBeforeCompletion) {
                    decision.performClick()
                    shadowOf(Looper.getMainLooper()).idle()
                }
            } finally {
                release.countDown()
            }
            activity.awaitInput()
            val finished = 2 !in failedLookups
            check(activity.isFinishing == finished)
            check(shadowOf(activity).resultCode == if (finished) Activity.RESULT_OK else Activity.RESULT_CANCELED)
            val choice = if (all) null else emptySet<String>()
            val expected = if (confirmBeforeCompletion && 1 !in failedLookups) choice else saved
            check(prefs.getStringSet("services", null) == expected)
            check(calls.get() == if (confirmBeforeCompletion) 2 else 1)
        }
    }

    @Test
    fun selectionLookupFailureChecksPublicationBeforeRemovingTheListener() {
        for (all in listOf(false, true)) {
            val calls = AtomicInteger()
            var saving = false
            val input =
                registerSetupInput {
                    if (saving && calls.incrementAndGet() == 1) throw TransactionTooLargeException()
                    true
                }
            Robolectric.buildActivity(SetupActivity::class.java, input.createSetupIntent()).setup().awaitInput().use {
                val activity = it.get()
                val prefs = activity.createDeviceProtectedStorageContext().getSharedPreferences("daily_epg", 0)
                val saved = setOf("1/2/3")
                prefs.edit().putStringSet("services", saved).apply()
                val decision = selectionButton(activity, all)
                saving = true
                decision.performClick()
                val worker = ReflectionHelpers.getField<ExecutorService>(activity, "inputWorker")
                worker.submit {}.get(5, TimeUnit.SECONDS)
                val completed = recordSetupResult(activity)
                val snapshot = ChannelScanManager.Snapshot(completed, ChannelScanManager.ReleaseStatus.NONE)
                Handler(Looper.getMainLooper()).post { activity.onScanStateChanged(snapshot) }
                activity.awaitInput()
                check(calls.get() == 2 && activity.isFinishing)
                check(shadowOf(activity).resultCode == Activity.RESULT_OK)
                check(prefs.getStringSet("services", null) == saved)
            }
        }
    }

    @Test
    fun expiredListingLookupCannotPreventFinishingSetup() {
        for (blockedLookup in 1..2) verifyExpiredListingLookup(blockedLookup)
    }

    private fun verifyExpiredListingLookup(blockedLookup: Int) {
        val entered = CountDownLatch(1)
        val release = CountDownLatch(1)
        val calls = AtomicInteger()
        var checkListing = false
        val input =
            registerSetupInput {
                if (checkListing && calls.incrementAndGet() == blockedLookup) {
                    entered.countDown()
                    check(release.await(5, TimeUnit.SECONDS))
                    throw TransactionTooLargeException()
                }
                true
            }
        val setup = Robolectric.buildActivity(SetupActivity::class.java, input.createSetupIntent()).setup().awaitInput()
        setup.use { controller ->
            val activity = controller.get()
            val targets = ReflectionHelpers.getField<DailyEpgSchedule.TargetSelection>(activity, "epgTargets")
            checkListing = true
            try {
                if (blockedLookup == 1) {
                    check(targets.button.performClick())
                } else {
                    queryEmptyChannels(activity, targets.button) {
                        val worker = ReflectionHelpers.getField<ExecutorService>(activity, "inputWorker")
                        worker.submit {}.get(5, TimeUnit.SECONDS)
                        shadowOf(Looper.getMainLooper()).idle()
                    }
                    shadowOf(Looper.getMainLooper()).idle()
                }
                check(entered.await(5, TimeUnit.SECONDS))
                publishSetupResult(activity)
            } finally {
                release.countDown()
            }
            activity.awaitInput()
            check(activity.isFinishing && shadowOf(activity).resultCode == Activity.RESULT_OK)
            check(calls.get() == blockedLookup + 1)
        }
    }

    @Test
    fun openingTimeSelectionDiscardsThePendingChannelSelection() {
        val entered = CountDownLatch(1)
        val release = CountDownLatch(1)
        var hold = false
        val input =
            registerSetupInput {
                if (hold) {
                    entered.countDown()
                    check(release.await(5, TimeUnit.SECONDS))
                }
                true
            }
        val setup = Robolectric.buildActivity(SetupActivity::class.java, input.createSetupIntent()).setup().awaitInput()
        setup.use { controller ->
            val activity = controller.get()
            val targets = ReflectionHelpers.getField<DailyEpgSchedule.TargetSelection>(activity, "epgTargets")
            hold = true
            try {
                check(targets.button.performClick())
                check(entered.await(5, TimeUnit.SECONDS) && !targets.button.isEnabled)
                check(targets.clock.performClick())
                val picker = ShadowAlertDialog.getLatestAlertDialog() as TimePickerDialog
                picker.updateTime(11, 22)
                release.countDown()
                controller.awaitInput()
                check(ShadowAlertDialog.getLatestAlertDialog() === picker && picker.isShowing)
                picker.getButton(DialogInterface.BUTTON_POSITIVE).performClick()
                shadowOf(Looper.getMainLooper()).idle()
                check("11:22" in targets.clock.text)
                hold = false
                selectionButton(activity, all = false)
            } finally {
                release.countDown()
            }
        }
    }

    @Test
    fun timeSelectionClosesOnSetupCompletionAndActivityDestruction() {
        val entered = CountDownLatch(1)
        val release = CountDownLatch(1)
        var hold = false
        val input =
            registerSetupInput {
                if (hold) {
                    entered.countDown()
                    check(release.await(5, TimeUnit.SECONDS))
                }
                true
            }
        val intent = input.createSetupIntent()
        Robolectric.buildActivity(SetupActivity::class.java, intent).setup().awaitInput().use { controller ->
            val activity = controller.get()
            val targets = ReflectionHelpers.getField<DailyEpgSchedule.TargetSelection>(activity, "epgTargets")
            targets.clock.performClick()
            val unfinished = ShadowAlertDialog.getLatestAlertDialog()
            check(unfinished.isShowing)
            hold = true
            try {
                publishSetupResult(activity)
                check(entered.await(5, TimeUnit.SECONDS))
                check(!unfinished.isShowing && !targets.clock.isEnabled)
                targets.clock.performClick()
                check(ShadowAlertDialog.getLatestAlertDialog() === unfinished && !unfinished.isShowing)
            } finally {
                release.countDown()
            }
            controller.awaitInput()
            check(activity.isFinishing && shadowOf(activity).resultCode == Activity.RESULT_OK)
        }
        hold = false
        val setup = Robolectric.buildActivity(SetupActivity::class.java, intent).setup().awaitInput()
        val targets = ReflectionHelpers.getField<DailyEpgSchedule.TargetSelection>(setup.get(), "epgTargets")
        targets.clock.performClick()
        val abandoned = ShadowAlertDialog.getLatestAlertDialog()
        check(abandoned.isShowing)
        setup.close()
        check(!abandoned.isShowing)
    }

    private fun publishSetupResult(activity: SetupActivity) {
        val completed = recordSetupResult(activity)
        activity.onScanStateChanged(ChannelScanManager.Snapshot(completed, ChannelScanManager.ReleaseStatus.NONE))
    }

    private fun recordSetupResult(activity: SetupActivity): ScanState.Completed {
        val request = SetupScanRequest(7)
        val published = ChannelScanController.ScanResult(1, 1, emptyList())
        val completed = ScanState.Completed(published, 7, ScanPurpose.SETUP_SCAN)
        ReflectionHelpers.setField(activity, "setupRequest", request)
        request.record(completed)
        return completed
    }

    @Test
    fun resumeRefreshesTheExistingClockAfterAnotherScreenChangesTime() {
        val intent = registerSetupInput { true }.createSetupIntent()

        fun clock(activity: SetupActivity): Button {
            val start = ReflectionHelpers.getField<Button>(activity, "scanButton")
            val layout = start.parent as LinearLayout
            return layout.getChildAt(layout.indexOfChild(start) + 2) as Button
        }

        Robolectric.buildActivity(SetupActivity::class.java, intent).setup().awaitInput().use { first ->
            val original = clock(first.get())
            check("23:00" in original.text)
            first.pause()
            Robolectric.buildActivity(SetupActivity::class.java, intent).setup().awaitInput().use { second ->
                clock(second.get()).performClick()
                val dialog = ShadowAlertDialog.getLatestAlertDialog() as TimePickerDialog
                dialog.updateTime(11, 22)
                dialog.getButton(DialogInterface.BUTTON_POSITIVE).performClick()
                shadowOf(Looper.getMainLooper()).idle()
                check("11:22" in clock(second.get()).text)
            }
            first.resume().awaitInput()
            check(clock(first.get()) === original && "11:22" in original.text)
        }
    }

    @Test
    fun newerSelectionSurvivesAnOlderScreenResumingForTheSameInput() {
        try {
            checkTwoScreens(allFirst = true)
            checkTwoScreens(allFirst = false)
        } finally {
            shadowOf(RuntimeEnvironment.getApplication()).removeSystemService(Context.TV_INPUT_SERVICE)
        }
    }

    private fun checkTwoScreens(allFirst: Boolean) {
        val entered = CountDownLatch(1)
        val release = CountDownLatch(1)
        var saving = false
        val input =
            registerSetupInput {
                if (saving) {
                    entered.countDown()
                    check(release.await(5, TimeUnit.SECONDS))
                }
                true
            }
        val intent = input.createSetupIntent()
        val first = Robolectric.buildActivity(SetupActivity::class.java, intent)
        try {
            val a = first.setup().awaitInput().get()
            val prefs = a.createDeviceProtectedStorageContext().getSharedPreferences("daily_epg", 0)
            prefs.edit().putStringSet("services", setOf("1/2/3")).apply()
            val decision = selectionButton(a, allFirst)
            saving = true
            decision.performClick()
            shadowOf(Looper.getMainLooper()).idle()
            check(entered.await(5, TimeUnit.SECONDS))
            first.pause()
            release.countDown()
            a.awaitInput()
            check(prefs.getStringSet("services", null) == setOf("1/2/3"))
            val expected = if (allFirst) emptySet<String>() else null
            Robolectric.buildActivity(SetupActivity::class.java, intent).setup().awaitInput().use { second ->
                selectionButton(second.get(), !allFirst).performClick()
                second.awaitInput()
                check(prefs.getStringSet("services", null) == expected)
            }
            first.resume().awaitInput()
            check(prefs.getStringSet("services", null) == expected)
        } finally {
            release.countDown()
            first.close()
        }
    }

    private fun selectionButton(
        activity: SetupActivity,
        all: Boolean,
    ): Button {
        val targets = ReflectionHelpers.getField<DailyEpgSchedule.TargetSelection>(activity, "epgTargets").button
        queryEmptyChannels(activity, targets)
        activity.awaitInput()
        val dialog = ShadowAlertDialog.getLatestAlertDialog()
        check(dialog.isShowing)
        return dialog.getButton(if (all) DialogInterface.BUTTON_NEUTRAL else DialogInterface.BUTTON_POSITIVE)
    }

    @Test
    fun lostAndRestoredInputCannotStartOverlappingChannelQueries() {
        Robolectric.buildActivity(Activity::class.java).setup().use { controller ->
            val activity = controller.get()
            val selection =
                DailyEpgSchedule.addSettings(activity, LinearLayout(activity)) { _, verified ->
                    verified("input.test")
                }
            selection.setInput("input.test")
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
        awaitLookup: () -> Unit = { if (activity is SetupActivity) activity.awaitInput() },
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
        awaitLookup()
        val worker = started.get(5, TimeUnit.SECONDS)
        worker.join(TimeUnit.SECONDS.toMillis(5))
        check(!worker.isAlive)
    }
}
