@file:Suppress("MagicNumber")

package com.maleicacid.tvinput.tis

import android.app.JobSchedulerImpl
import android.app.job.JobInfo
import android.app.job.JobParameters
import android.app.job.JobScheduler
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.ProviderInfo
import android.database.MatrixCursor
import android.media.tv.ITvInputManager
import android.media.tv.TvContract
import android.media.tv.TvInputInfo
import android.media.tv.TvInputManager
import android.net.Uri
import android.os.Looper
import android.os.TransactionTooLargeException
import android.os.UserManager
import com.maleicacid.tvinput.aribsi.AribSiEngine
import com.maleicacid.tvinput.aribsi.ProviderDataBridge
import com.maleicacid.tvinput.common.FrequencyHz
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.db.ChannelRecord
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.annotation.Implementation
import org.robolectric.annotation.Implements
import org.robolectric.shadow.api.Shadow
import org.robolectric.shadows.ShadowContentResolver
import org.robolectric.shadows.ShadowJobScheduler
import org.robolectric.shadows.ShadowJobService
import org.robolectric.util.ReflectionHelpers
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.FutureTask
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertTrue

@RunWith(RobolectricTestRunner::class)
@Config(
    sdk = [35],
    instrumentedPackages = ["com.maleicacid.tvinput.aribsi.AribSiEngine"],
    shadows = [TunerFrontendLeaseTransitionTest.SiEngineBoundary::class],
)
class ScanCancellationProviderTest {
    @Test
    fun stopWithoutPendingBootWorkDoesNotReschedule() {
        val service = Robolectric.buildService(BootEpgSyncJobService::class.java).create().get()
        DirectBootGuard.clearPending(service)
        val entered = CountDownLatch(1)
        val release = CountDownLatch(1)
        ChannelScanManager.prepareEpgRefresh {
            entered.countDown()
            check(release.await(5, TimeUnit.SECONDS))
        }
        try {
            assertTrue(entered.await(5, TimeUnit.SECONDS))
            val params = Shadow.newInstanceOf(JobParameters::class.java)
            assertFalse(service.onStartJob(params))
            assertFalse(service.onStopJob(params))
            assertFalse(DirectBootGuard.isPending(service))
        } finally {
            release.countDown()
        }
    }

    @Test
    @Config(application = TunerScanCleanupTest.FailingUserService::class)
    fun userUnlockLookupFailureKeepsBootWorkPendingAndFinishesTheJob() {
        val app = RuntimeEnvironment.getApplication() as TunerScanCleanupTest.FailingUserService
        val service = Robolectric.buildService(BootEpgSyncJobService::class.java).create().get()
        val scheduler = checkNotNull(app.getSystemService(JobScheduler::class.java))
        val params = Shadow.newInstanceOf(JobParameters::class.java)
        val unlockReceiver = UserUnlockDrainReceiver("TEST_USER_UNLOCKED")
        val unlock = Intent(Intent.ACTION_USER_UNLOCKED)
        app.failLookup = true
        try {
            unlockReceiver.onReceive(app, unlock)
            assertFalse(service.onStartJob(params))
            assertEquals(0, app.lookups.get())

            EpgBootSyncReceiver().onReceive(app, Intent(Intent.ACTION_BOOT_COMPLETED))
            unlockReceiver.onReceive(app, unlock)
            assertEquals(2, app.lookups.get())
            assertEquals(null, scheduler.getPendingJob(BootEpgSyncScheduler.JOB_ID))

            assertTrue(service.onStartJob(params))
            val drained = CountDownLatch(1)
            ChannelScanManager.prepareEpgRefresh { drained.countDown() }
            assertTrue(drained.await(5, TimeUnit.SECONDS))
            shadowOf(Looper.getMainLooper()).idle()
            val shadow = Shadow.extract<ShadowJobService>(service)
            assertTrue(shadow.getIsJobFinished())
            assertTrue(shadow.getIsRescheduleNeeded())
            assertEquals(3, app.lookups.get())
            assertTrue(DirectBootGuard.isPending(app))
            assertEquals("USER_STATE_UNAVAILABLE", DirectBootGuard.pendingState(app).lastSkippedReason)
        } finally {
            app.failLookup = false
        }
    }

    @Implements(value = JobSchedulerImpl::class, isInAndroidSdk = false)
    class RecordingBootScheduler : ShadowJobScheduler.ShadowJobSchedulerImpl() {
        val firstLookup = CountDownLatch(1)
        val registrations = AtomicInteger()
        private val emptyLookups = CountDownLatch(2)

        @Implementation
        override fun getPendingJob(jobId: Int): JobInfo? {
            val existing = super.getPendingJob(jobId)
            if (jobId == BootEpgSyncScheduler.JOB_ID && existing == null) {
                firstLookup.countDown()
                emptyLookups.countDown()
                // 排他がなければ、両方が未登録と読んでから登録へ進む。
                emptyLookups.await(3, TimeUnit.SECONDS)
            }
            return existing
        }

        @Implementation
        override fun schedule(job: JobInfo): Int {
            if (job.id == BootEpgSyncScheduler.JOB_ID) registrations.incrementAndGet()
            return super.schedule(job)
        }
    }

    @Test
    @Config(shadows = [RecordingBootScheduler::class])
    fun concurrentBootSchedulingKeepsTheFirstRegisteredJob() {
        val app = RuntimeEnvironment.getApplication()
        val scheduler = checkNotNull(app.getSystemService(JobScheduler::class.java))
        val recorder = Shadow.extract<RecordingBootScheduler>(scheduler)
        shadowOf(checkNotNull(app.getSystemService(UserManager::class.java))).setUserUnlocked(true)
        DirectBootGuard.deferPending(app, "TEST_BOOT_PENDING")
        val first = FutureTask { BootEpgSyncScheduler.scheduleIfEligible(app, "SCAN_RELEASED") }
        val second = FutureTask { BootEpgSyncScheduler.scheduleIfEligible(app, "USER_UNLOCKED") }
        Thread(first).start()
        check(recorder.firstLookup.await(5, TimeUnit.SECONDS))
        Thread(second).start()
        assertEquals(BootEpgSyncScheduler.ScheduleResult.SCHEDULED, first.get(5, TimeUnit.SECONDS))
        assertEquals(BootEpgSyncScheduler.ScheduleResult.ALREADY_SCHEDULED, second.get(5, TimeUnit.SECONDS))
        assertEquals(1, recorder.registrations.get())
        val existing = checkNotNull(scheduler.getPendingJob(BootEpgSyncScheduler.JOB_ID))
        val registered = BootEpgSyncScheduler.scheduleIfEligible(app, "BOOT")
        assertEquals(BootEpgSyncScheduler.ScheduleResult.ALREADY_SCHEDULED, registered)
        assertTrue(existing === scheduler.getPendingJob(BootEpgSyncScheduler.JOB_ID))
        assertEquals(1, recorder.registrations.get())
    }

    @Test
    fun stoppedBootJobDiscardsProviderReadinessResult() {
        for (available in listOf(true, false)) verifyStoppedReadiness(available)
    }

    private fun verifyStoppedReadiness(available: Boolean) {
        val service = Robolectric.buildService(BootEpgSyncJobService::class.java).create().get()
        shadowOf(checkNotNull(service.getSystemService(UserManager::class.java))).setUserUnlocked(true)
        DirectBootGuard.markBootEpgSyncRequested(service, "test")
        val entered = CountDownLatch(1)
        val release = CountDownLatch(1)
        val provider =
            object : TvProviderVisibilityTransactionTest.VisibilityProvider() {
                override fun query(
                    uri: Uri,
                    projection: Array<out String>?,
                    selection: String?,
                    selectionArgs: Array<out String>?,
                    sortOrder: String?,
                ): MatrixCursor {
                    check(Looper.myLooper() !== Looper.getMainLooper())
                    entered.countDown()
                    check(release.await(5, TimeUnit.SECONDS))
                    check(available) { "TvProvider unavailable" }
                    return MatrixCursor(checkNotNull(projection))
                }
            }
        provider.attachInfo(service, ProviderInfo().apply { authority = TvContract.AUTHORITY })
        ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
        val params = Shadow.newInstanceOf(JobParameters::class.java)
        try {
            assertTrue(service.onStartJob(params))
            assertTrue(entered.await(5, TimeUnit.SECONDS))
            assertTrue(service.onStopJob(params))
        } finally {
            release.countDown()
        }
        val drained = CountDownLatch(1)
        ChannelScanManager.prepareEpgRefresh { drained.countDown() }
        assertTrue(drained.await(5, TimeUnit.SECONDS))
        shadowOf(Looper.getMainLooper()).idle()
        assertTrue(DirectBootGuard.isPending(service))
        assertEquals("BOOT_EPG_JOB_STOPPED", DirectBootGuard.pendingState(service).lastSkippedReason)
        assertFalse(Shadow.extract<ShadowJobService>(service).getIsJobFinished())
        provider.database.close()
    }

    @Test
    fun dailyRequestReadsTargetsAndStartsOnce() {
        val service = Robolectric.buildService(PeriodicEpgRefreshJobService::class.java).create().get()
        val context = service.applicationContext
        val input = TvInputInfo.Builder(context, ComponentName(context, MaleicacidTvInputService::class.java)).build()
        val manager =
            TvInputManager(
                object : ITvInputManager.Default() {
                    override fun getTvInputList(userId: Int): List<TvInputInfo> = listOf(input)
                },
                0,
            )
        val app = shadowOf(RuntimeEnvironment.getApplication())
        val queries = AtomicInteger()
        val provider =
            object : TvProviderVisibilityTransactionTest.VisibilityProvider() {
                override fun query(
                    uri: Uri,
                    projection: Array<out String>?,
                    selection: String?,
                    selectionArgs: Array<out String>?,
                    sortOrder: String?,
                ): MatrixCursor {
                    queries.incrementAndGet()
                    val channel =
                        ChannelRecord(
                            ServiceKey(1, 2, 3),
                            1,
                            "011",
                            "試験局",
                            FrequencyHz(473142857),
                            casFactsCanonicalJson = testCasFacts(false),
                        )
                    val data = ProviderDataBridge.buildChannelProviderData(channel)
                    check(data is ProviderDataBridge.Success) { data.toString() }
                    val bytes = data.bytes
                    return MatrixCursor(checkNotNull(projection)).apply {
                        addRow(arrayOf(7L, 1, 2, 3, "011", "試験局", "1", TvContract.Channels.TYPE_ISDB_T, bytes))
                    }
                }
            }
        provider.attachInfo(context, ProviderInfo().apply { authority = TvContract.AUTHORITY })
        ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
        val generation = ReflectionHelpers.getField<AtomicInteger>(ChannelScanManager, "nextGeneration")
        val before = generation.get()
        val params = Shadow.newInstanceOf(JobParameters::class.java)
        try {
            app.setSystemService(Context.TV_INPUT_SERVICE, manager)
            assertTrue(service.onStartJob(params))
            val read = CountDownLatch(1)
            ChannelScanManager.prepareEpgRefresh { read.countDown() }
            assertTrue(read.await(5, TimeUnit.SECONDS))
            shadowOf(Looper.getMainLooper()).idle()
            assertEquals(1, queries.get())
            assertEquals(before + 1, generation.get())
        } finally {
            try {
                service.onStopJob(params)
                val released = CountDownLatch(1)
                ChannelScanManager.prepareEpgRefresh { released.countDown() }
                assertTrue(released.await(5, TimeUnit.SECONDS))
            } finally {
                app.removeSystemService(Context.TV_INPUT_SERVICE)
                provider.database.close()
            }
        }
    }

    @Test
    fun periodicJobCanStopWhileInputIdLookupIsBlocked() {
        verifyPeriodicLookup(stopDuringLookup = true, failLookup = false)
    }

    @Test
    fun periodicJobFinishesFailedInputIdLookup() {
        verifyPeriodicLookup(stopDuringLookup = false, failLookup = true)
    }

    @Test
    fun periodicJobDiscardsFailedInputIdLookupAfterStop() {
        verifyPeriodicLookup(stopDuringLookup = true, failLookup = true)
    }

    private fun verifyPeriodicLookup(
        stopDuringLookup: Boolean,
        failLookup: Boolean,
    ) {
        val service = Robolectric.buildService(PeriodicEpgRefreshJobService::class.java).create().get()
        val context = service.applicationContext
        val app = shadowOf(RuntimeEnvironment.getApplication())
        val input = TvInputInfo.Builder(context, ComponentName(context, MaleicacidTvInputService::class.java)).build()
        val entered = CountDownLatch(1)
        val release = CountDownLatch(1)
        val drained = CountDownLatch(1)
        val blockLookup = AtomicBoolean()
        val manager =
            TvInputManager(
                object : ITvInputManager.Default() {
                    override fun getTvInputList(userId: Int): List<TvInputInfo> {
                        if (blockLookup.get()) {
                            check(Looper.myLooper() !== Looper.getMainLooper())
                            entered.countDown()
                            check(release.await(5, TimeUnit.SECONDS))
                            if (failLookup) throw TransactionTooLargeException("試験用の入力一覧照会失敗")
                        }
                        return listOf(input)
                    }
                },
                0,
            )
        val params = Shadow.newInstanceOf(JobParameters::class.java)
        val generation = ReflectionHelpers.getField<AtomicInteger>(ChannelScanManager, "nextGeneration")
        val before = generation.get()
        app.setSystemService(Context.TV_INPUT_SERVICE, manager)
        try {
            try {
                // TvInputManagerの生成時にも一覧取得が走る。ジョブ開始後の呼出しを待たせる。
                blockLookup.set(true)
                assertTrue(service.onStartJob(params))
                assertTrue(entered.await(5, TimeUnit.SECONDS))
                if (stopDuringLookup) assertFalse(service.onStopJob(params))
            } finally {
                release.countDown()
            }
            ChannelScanManager.prepareEpgRefresh { drained.countDown() }
            assertTrue(drained.await(5, TimeUnit.SECONDS))
            shadowOf(Looper.getMainLooper()).idle()
            assertEquals(before, generation.get())
            assertEquals(!stopDuringLookup, Shadow.extract<ShadowJobService>(service).getIsJobFinished())
        } finally {
            app.removeSystemService(Context.TV_INPUT_SERVICE)
        }
    }

    @Test
    fun stopWithRedeliveredParametersCancelsOnlyTheCurrentPeriodicRun() {
        val service = Robolectric.buildService(PeriodicEpgRefreshJobService::class.java).create().get()

        fun params(id: Int): JobParameters {
            val value = Shadow.newInstanceOf(JobParameters::class.java)
            ReflectionHelpers.setField(value, "jobId", id)
            return value
        }
        val original = params(17)
        val stop = params(17)
        check(original !== stop)
        val task = ChannelScanManager.ActiveScanTask(9, ScanPurpose.PERIODIC_EPG_REFRESH, service)
        val taskOwner =
            ReflectionHelpers.getField<AtomicReference<ChannelScanManager.ActiveScanTask?>>(
                ChannelScanManager,
                "activeTask",
            )
        val previousState = ChannelScanManager.currentState()
        val runClass = BootEpgSyncJobService::class.java.declaredClasses.single { it.simpleName == "RunContext" }
        val ctor = runClass.declaredConstructors.single { it.parameterCount == 5 }.apply { isAccessible = true }
        val stopped = AtomicBoolean()
        val run =
            ctor.newInstance(
                original,
                AtomicBoolean(),
                stopped,
                AtomicInteger(task.generation),
                AtomicReference<Any?>(),
            )
        val owner = ReflectionHelpers.getField<AtomicReference<Any?>>(service, "activeRun")
        owner.set(run)
        check(taskOwner.compareAndSet(null, task))
        try {
            val running = ScanState.Running(0L, task.generation, task.purpose)
            ReflectionHelpers.setField(ChannelScanManager, "state", running)
            service.onStopJob(params(18))
            check(owner.get() === run && !task.cancelRequested.get())
            // 完了通知がメインスレッドに届く前に、同じジョブの停止が届く。
            val finish =
                BootEpgSyncJobService::class.java.getDeclaredMethod(
                    "finish",
                    runClass,
                    Boolean::class.javaPrimitiveType,
                )
            finish.isAccessible = true
            finish.invoke(service, run, false)
            stopDuringChannelRead(service, run, stop)
            check(stopped.get() && task.cancelRequested.get() && owner.get() == null)
            val next = ChannelScanManager.ActiveScanTask(10, ScanPurpose.PERIODIC_EPG_REFRESH, service)
            taskOwner.set(next)
            ReflectionHelpers.setField(ChannelScanManager, "state", running.copy(generation = next.generation))
            service.onStopJob(stop)
            shadowOf(Looper.getMainLooper()).idle()
            assertFalse(next.cancelRequested.get())
            assertFalse(Shadow.extract<ShadowJobService>(service).getIsJobFinished())
        } finally {
            taskOwner.set(null)
            ReflectionHelpers.setField(ChannelScanManager, "state", previousState)
        }
    }

    private fun stopDuringChannelRead(
        service: PeriodicEpgRefreshJobService,
        run: Any,
        stop: JobParameters,
    ) {
        val entered = CountDownLatch(1)
        val release = CountDownLatch(1)
        val drained = CountDownLatch(1)
        val consumed = AtomicBoolean()
        val channels =
            object : AbstractList<ChannelRecord>() {
                override val size: Int
                    get() {
                        consumed.set(true)
                        return 0
                    }

                override fun get(index: Int): ChannelRecord = throw IndexOutOfBoundsException()
            }
        val query: () -> Result<List<ChannelRecord>> = {
            check(Looper.myLooper() !== Looper.getMainLooper())
            entered.countDown()
            check(release.await(5, TimeUnit.SECONDS))
            Result.success(channels)
        }
        val readTargets = BootEpgSyncJobService::class.java.declaredMethods.single { it.name == "readTargets" }
        readTargets.isAccessible = true
        ChannelScanManager.prepareEpgRefresh { readTargets.invoke(service, run, "input.test", query) }
        try {
            assertTrue(entered.await(1, TimeUnit.SECONDS))
            assertFalse(service.onStopJob(stop))
        } finally {
            release.countDown()
        }
        ChannelScanManager.prepareEpgRefresh { drained.countDown() }
        assertTrue(drained.await(1, TimeUnit.SECONDS))
        shadowOf(Looper.getMainLooper()).idle()
        assertFalse(consumed.get())
    }

    @Test
    fun uiCancellationReturnsWhileProviderPublicationOrFinalCommitIsBlocked() {
        for (finalizing in listOf(false, true)) {
            val context = RuntimeEnvironment.getApplication()
            val task = ChannelScanManager.ActiveScanTask(1, ScanPurpose.SETUP_SCAN, context)
            val engine = AribSiEngine(context)
            val controller =
                ChannelScanController(
                    context,
                    "scan-cancellation-test",
                    engine,
                    ScanPurpose.SETUP_SCAN,
                    task.cancelRequested,
                    task.publicationLock,
                )
            val fence =
                ReflectionHelpers.getField<ChannelScanController.ScanGenerationFence>(controller, "scanGenerationFence")
            task.controller = controller
            val entered = CountDownLatch(1)
            val release = CountDownLatch(1)
            val workers = Executors.newFixedThreadPool(2)
            try {
                val publish =
                    workers.submit {
                        val blockedProvider = {
                            entered.countDown()
                            check(release.await(5, TimeUnit.SECONDS))
                        }
                        if (finalizing) {
                            fence.finishScan(blockedProvider)
                        } else {
                            fence.publishIfCurrent(1L, blockedProvider)
                        }
                    }
                assertTrue(entered.await(1, TimeUnit.SECONDS))
                val cancel = workers.submit<Boolean> { task.requestCancel() }
                assertEquals(!finalizing, cancel.get(1, TimeUnit.SECONDS))
                assertEquals(!finalizing, task.cancelRequested.get())
                release.countDown()
                publish.get(1, TimeUnit.SECONDS)
                if (!finalizing) {
                    assertEquals(null, fence.publishIfCurrent(1L) { error("取消し後に公開しました") })
                }
                fence.finishScan { Unit }
                assertFalse(task.requestCancel())
            } finally {
                release.countDown()
                workers.shutdownNow()
                controller.close()
                engine.close()
            }
        }
    }
}

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class BootEpgCompletionRaceTest {
    @Test
    fun releasingTheScanOnRetryRechecksPendingBootWorkForEveryPurpose() {
        val context = RuntimeEnvironment.getApplication()
        shadowOf(checkNotNull(context.getSystemService(UserManager::class.java))).setUserUnlocked(true)
        val scheduler = checkNotNull(context.getSystemService(JobScheduler::class.java))
        val manager = ChannelScanManager
        for (purpose in ScanPurpose.entries) {
            scheduler.cancel(BootEpgSyncScheduler.JOB_ID)
            withBootTask(context, purpose) { task ->
                val terminal = ScanState.Cancelled(task.generation, task.purpose)
                ReflectionHelpers.setField(manager, "state", terminal)
                var attempts = 0
                task.engine = AutoCloseable { check(++attempts == 2) { "一時的な解放失敗" } }
                val released =
                    ReflectionHelpers.callInstanceMethod<Boolean>(
                        manager,
                        "finishScanIfCurrent",
                        ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, task.generation),
                    )
                assertFalse(released)
                assertEquals(null, scheduler.getPendingJob(BootEpgSyncScheduler.JOB_ID))
                assertEquals(null, manager.startIfIdle(context, "test", terminal))
                val drained = CountDownLatch(1)
                manager.prepareEpgRefresh { drained.countDown() }
                check(drained.await(5, TimeUnit.SECONDS))
                assertEquals(2, attempts)
                assertEquals(ChannelScanManager.ReleaseStatus.NONE, manager.currentSnapshot().releaseStatus)
                checkNotNull(scheduler.getPendingJob(BootEpgSyncScheduler.JOB_ID))
            }
        }
        scheduler.cancel(BootEpgSyncScheduler.JOB_ID)
    }

    @Test
    fun liveStartOnlyDefersBootWorkWhenCancellationIsAccepted() {
        val context = RuntimeEnvironment.getApplication()
        for (completed in listOf(false, true)) {
            withBootTask(context) { task ->
                val manager = ChannelScanManager
                if (completed) completeBootScan(task, noEit = false)
                manager.beginLiveSessionCreation()
                try {
                    assertEquals(!completed, task.cancelRequested.get())
                    assertEquals(!completed, DirectBootGuard.isPending(context))
                } finally {
                    manager.finishLiveSessionCreation(context)
                }
            }
        }
    }

    @Test
    fun jobStopDoesNotRescheduleBootWorkCompletedWhileCancellationWaits() {
        for (noEit in listOf(false, true)) {
            val service = Robolectric.buildService(BootEpgSyncJobService::class.java).create().get()
            withBootTask(service.applicationContext) { task ->
                val params = Shadow.newInstanceOf(JobParameters::class.java)
                bindRunningJobFixture(service, params, task)
                val stop = FutureTask { service.onStopJob(params) }
                val worker = Thread(stop)
                synchronized(ChannelScanManager) {
                    worker.start()
                    val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(5)
                    while (worker.stackTrace.none { it.methodName == "cancelIfCurrent" }) {
                        check(System.nanoTime() < deadline)
                        Thread.yield()
                    }
                    completeBootScan(task, noEit)
                }
                assertFalse(stop.get(5, TimeUnit.SECONDS))
                assertFalse(DirectBootGuard.isPending(service))
                assertFalse(task.cancelRequested.get())
            }
        }
    }

    private fun completeBootScan(
        task: ChannelScanManager.ActiveScanTask,
        noEit: Boolean,
    ) {
        val targets = setOf(ServiceKey(1, 2, 3))
        val result =
            ChannelScanController.ScanResult(
                scanned = 1,
                published = if (noEit) 0 else 1,
                diagnostics = emptyList(),
                committedServiceKeys = if (noEit) emptySet() else targets,
                servicesWithoutRequestedEit = if (noEit) targets else emptySet(),
            )
        check(ChannelScanManager.finishBootTargets(task.context, targets, result))
        val completed = ScanState.Completed(result, task.generation, task.purpose)
        ReflectionHelpers.setField(ChannelScanManager, "state", completed)
    }

    private fun bindRunningJobFixture(
        service: BootEpgSyncJobService,
        params: JobParameters,
        task: ChannelScanManager.ActiveScanTask,
    ) {
        val cls = BootEpgSyncJobService::class.java.declaredClasses.single { it.simpleName == "RunContext" }
        val ctor = cls.declaredConstructors.single { it.parameterCount == 5 }.apply { isAccessible = true }
        val run =
            ctor.newInstance(
                params,
                AtomicBoolean(),
                AtomicBoolean(),
                AtomicInteger(task.generation),
                AtomicReference<Any?>(),
            )
        ReflectionHelpers.getField<AtomicReference<Any?>>(service, "activeRun").set(run)
    }

    private fun withBootTask(
        context: Context,
        purpose: ScanPurpose = ScanPurpose.BOOT_EPG_SYNC,
        verify: (ChannelScanManager.ActiveScanTask) -> Unit,
    ) {
        val manager = ChannelScanManager
        val owner =
            ReflectionHelpers.getField<AtomicReference<ChannelScanManager.ActiveScanTask?>>(manager, "activeTask")
        val previous = manager.currentState()
        val task = ChannelScanManager.ActiveScanTask(7, purpose, context)
        check(owner.compareAndSet(null, task))
        try {
            DirectBootGuard.markBootEpgSyncRequested(context, "test")
            ReflectionHelpers.setField(manager, "state", ScanState.Running(0L, task.generation, task.purpose))
            verify(task)
        } finally {
            owner.set(null)
            ReflectionHelpers.setField(manager, "state", previous)
            DirectBootGuard.clearPending(context)
        }
    }
}
