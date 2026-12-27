// 試験の入力・期待値を本体定数から独立した具体値で固定する。
@file:Suppress("MagicNumber")

package com.maleicacid.tvinput.tis

import com.maleicacid.tvinput.common.TsPid
import com.maleicacid.tvinput.tis.ControllerSerialExecutor.LiveSection
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import org.robolectric.util.ReflectionHelpers
import java.util.concurrent.CancellationException
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Semaphore
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong
import java.util.concurrent.atomic.AtomicReference

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class ControllerSerialExecutorReviewBoundaryTest {
    @Test
    fun replacementWorkerReentersControllerWithoutSelfQueueWait() {
        val executor = ControllerSerialExecutor("交換worker試験")
        val previous = AtomicReference<Thread>()
        val controller = controllerForRelease(executor)
        val dataCall =
            TunerController::class.java
                .getDeclaredMethod(
                    "postOnControllerData",
                    sectionAdmissionHandleClass(),
                    LiveSection::class.java,
                    Function0::class.java,
                    sectionAdmissionTimingClass(),
                    Function0::class.java,
                ).apply { isAccessible = true }
        try {
            executor.executeControl {
                previous.set(Thread.currentThread())
                error("worker交換を起こす試験用例外")
            }
            val result =
                executor
                    .submitControl {
                        check(Thread.currentThread() !== previous.get())
                        check(executor.isOwnerThread())
                        check(controller.currentGeneration() == 0L)
                        val handle = sectionAdmissionHandle(controller, 0L)
                        dataCall.invoke(controller, handle, LiveSection.OTHER, { Unit }, null, { Unit })
                        7
                    }.get(WAIT_SECONDS, TimeUnit.SECONDS)
            check(result == 7)
        } finally {
            executor.shutdownNow()
        }
    }

    @Test
    fun controllerExecutorOwnerUsesThreadIdentityNotName() {
        val executor = ControllerSerialExecutor("owner-identity-test")
        try {
            check(executor.submitControl { executor.isOwnerThread() }.get(WAIT_SECONDS, TimeUnit.SECONDS))
            val sameNameOtherThreadResult = arrayOf(false)
            val thread =
                Thread(
                    { sameNameOtherThreadResult[0] = executor.isOwnerThread() },
                    "owner-identity-test",
                )
            thread.start()
            thread.join(JOIN_WAIT_MS)
            check(!sameNameOtherThreadResult[0])
        } finally {
            executor.shutdownNow()
        }
    }

    @Test
    fun aSecondActualCanUseSharedCapacityInEitherOrder() {
        val orders =
            listOf(
                LiveSection.NIT_ACTUAL to LiveSection.SDT_ACTUAL,
                LiveSection.SDT_ACTUAL to LiveSection.NIT_ACTUAL,
            )
        for ((first, other) in orders) {
            val executor = ControllerSerialExecutor("actual-shared-boundary", maxPendingDataTasks = 16)
            val started = CountDownLatch(1)
            val release = CountDownLatch(1)
            try {
                executor.executeControl {
                    started.countDown()
                    runCatching { release.await() }
                }
                check(started.await(WAIT_SECONDS, TimeUnit.SECONDS))
                repeat(2) { executor.executeData(first) {} }
                repeat(13) { executor.executeData(LiveSection.OTHER) {} }
                check(runCatching { executor.executeData(first) {} }.exceptionOrNull() is DataCapacityExceededException)
                executor.executeData(other) {}
                check(executor.shutdownNow().size == 16)
            } finally {
                executor.shutdownNow()
                release.countDown()
            }
        }
    }

    @Test
    fun controllerSectionBurstAdmissionRemainsBoundedWithoutHardwareCapacityHeuristic() {
        val executor = ControllerSerialExecutor("section-admission-boundary", maxPendingDataTasks = 16)
        val started = CountDownLatch(1)
        val releaseControl = CountDownLatch(1)
        val slots = ReflectionHelpers.getField<Semaphore>(executor, "pendingDataSlots")
        val shared = ReflectionHelpers.getField<Semaphore>(executor, "sharedSlots")
        try {
            executor.executeControl {
                started.countDown()
                runCatching { releaseControl.await() }
            }
            check(started.await(WAIT_SECONDS, TimeUnit.SECONDS))
            repeat(14) { executor.executeData(LiveSection.OTHER) { error("通常入力が実行されました") } }
            val rejected = runCatching { executor.executeData(LiveSection.OTHER) {} }
            check(rejected.exceptionOrNull() is DataCapacityExceededException)
            check(slots.availablePermits() == 2 && shared.availablePermits() == 0)
            executor.executeData(LiveSection.NIT_ACTUAL) { error("NITが実行されました") }
            val duplicate = runCatching { executor.executeData(LiveSection.NIT_ACTUAL) {} }
            check(duplicate.exceptionOrNull() is DataCapacityExceededException)
            executor.executeData(LiveSection.SDT_ACTUAL) { error("予約入力が実行されました") }
            check(slots.availablePermits() == 0)
            check(runCatching { executor.executeData {} }.exceptionOrNull() is DataCapacityExceededException)
            check(executor.shutdownNow().size == 16)
            check(slots.availablePermits() == 16 && shared.availablePermits() == 14)
            // shutdown後は投入自体に失敗する。この場合もどちらの枠も消費しない。
            check(runCatching { executor.executeData(LiveSection.OTHER) {} }.isFailure)
            check(slots.availablePermits() == 16 && shared.availablePermits() == 14)
        } finally {
            releaseControl.countDown()
            executor.shutdownNow()
        }
    }

    @Test
    fun changingTuneRetiresFullLiveSectionQueueBeforeFirstNewSection() {
        checkFullQueueRetirement(oldLive = true)
    }

    @Test
    fun changingTuneRetiresFullScanSectionQueueBeforeFirstNewSection() {
        checkFullQueueRetirement(oldLive = false)
    }

    private fun checkFullQueueRetirement(oldLive: Boolean) {
        val executor = ControllerSerialExecutor("section-generation-boundary", maxPendingDataTasks = 16)
        val controller = controllerForRelease(executor)
        val started = CountDownLatch(1)
        val retune = CountDownLatch(1)
        val finished = CountDownLatch(16)
        val delivered = mutableListOf<Int>()
        val drops = AtomicLong()
        val slots = ReflectionHelpers.getField<Semaphore>(executor, "pendingDataSlots")
        val shared = ReflectionHelpers.getField<Semaphore>(executor, "sharedSlots")

        fun begin(
            generation: Long,
            live: Boolean,
        ) {
            ReflectionHelpers.callInstanceMethod<Unit>(
                controller,
                "beginTuneSectionAdmission",
                ReflectionHelpers.ClassParameter.from(Long::class.javaPrimitiveType, generation),
                ReflectionHelpers.ClassParameter.from(Boolean::class.javaPrimitiveType, live),
            )
        }

        fun post(
            generation: Long,
            section: LiveSection,
            item: Int,
        ) {
            val rejected: () -> Unit = { drops.incrementAndGet() }
            val consume: () -> Unit = {
                delivered += item
                if (item >= 0) finished.countDown()
            }
            val handle = sectionAdmissionHandle(controller, generation)
            ReflectionHelpers.callInstanceMethod<Unit>(
                controller,
                "postOnControllerData",
                ReflectionHelpers.ClassParameter.from(sectionAdmissionHandleClass(), handle),
                ReflectionHelpers.ClassParameter.from(LiveSection::class.java, section),
                ReflectionHelpers.ClassParameter.from(Function0::class.java, rejected),
                ReflectionHelpers.ClassParameter.from(sectionAdmissionTimingClass(), null),
                ReflectionHelpers.ClassParameter.from(Function0::class.java, consume),
            )
        }

        try {
            val result =
                executor.submitControl {
                    begin(7L, oldLive)
                    started.countDown()
                    check(retune.await(WAIT_SECONDS, TimeUnit.SECONDS))
                    begin(8L, live = true)
                    check(slots.availablePermits() == 16 && shared.availablePermits() == 14)
                    // 後着した旧callbackも、予約枠を含む新世代のqueueに入れない。
                    post(7L, LiveSection.SDT_ACTUAL, item = -2)
                    post(8L, LiveSection.SDT_ACTUAL, item = 0)
                    for (item in 1..14) post(8L, LiveSection.OTHER, item = item)
                    post(8L, LiveSection.NIT_ACTUAL, item = 15)
                    post(8L, LiveSection.SDT_ACTUAL, item = 16)
                    post(8L, LiveSection.OTHER, item = 17)
                }
            check(started.await(WAIT_SECONDS, TimeUnit.SECONDS))
            repeat(14) { post(7L, LiveSection.OTHER, item = -1) }
            post(7L, LiveSection.SDT_ACTUAL, item = -1)
            post(7L, LiveSection.NIT_ACTUAL, item = -1)
            check(drops.get() == 0L && slots.availablePermits() == 0)
            check(shared.availablePermits() == if (oldLive) 0 else 14)
            retune.countDown()
            result.get(WAIT_SECONDS, TimeUnit.SECONDS)
            check(finished.await(WAIT_SECONDS, TimeUnit.SECONDS))
            executor
                .submitControl {
                    check(delivered == (0..15).toList())
                    check(slots.availablePermits() == 16 && shared.availablePermits() == 14)
                }.get(WAIT_SECONDS, TimeUnit.SECONDS)
            check(drops.get() == 2L)
        } finally {
            retune.countDown()
            executor.shutdownNow()
        }
    }

    @Test
    fun sectionExecutorMetricsTrackRealAdmissionWithoutChangingCapacity() {
        val executor = ControllerSerialExecutor("section-metrics-boundary", maxPendingDataTasks = 2)
        val started = CountDownLatch(1)
        val releaseControl = CountDownLatch(1)
        val finishedData = CountDownLatch(2)
        try {
            executor.executeControl {
                started.countDown()
                releaseControl.await()
            }
            check(started.await(WAIT_SECONDS, TimeUnit.SECONDS))
            repeat(2) { executor.executeData { finishedData.countDown() } }
            check(runCatching { executor.executeData {} }.exceptionOrNull() is DataCapacityExceededException)
            check(executor.metricsSnapshot().contains("dataInFlightPeakSampled=2 dataCapacityRejections=1"))
            releaseControl.countDown()
            check(finishedData.await(WAIT_SECONDS, TimeUnit.SECONDS))
            val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(WAIT_SECONDS)
            var metrics = executor.metricsSnapshot()
            while (!metrics.contains("dataTasksFinished=2") && System.nanoTime() < deadline) {
                Thread.yield()
                metrics = executor.metricsSnapshot()
            }
            check(metrics.contains("dataTasksFinished=2"))
            check(metrics.contains("controlTasksFinished=1"))
            check(metrics.contains("dataOwnerTotalUs="))
            check(metrics.contains("controlOwnerMaxUs="))
        } finally {
            releaseControl.countDown()
            executor.shutdownNow()
        }
    }

    @Test
    fun scanWindowPeakDoesNotLeakIntoNextCandidate() {
        val executor = ControllerSerialExecutor("区間別Section試験", maxPendingDataTasks = 2)
        val controlStarted = CountDownLatch(1)
        val release = CountDownLatch(1)
        val completed = CountDownLatch(2)
        val resumeSecond = CountDownLatch(1)
        try {
            executor.executeControl {
                controlStarted.countDown()
                release.await()
            }
            check(controlStarted.await(WAIT_SECONDS, TimeUnit.SECONDS))
            val first = executor.beginMetricsWindow()
            repeat(2) { executor.executeData { completed.countDown() } }
            check(runCatching { executor.executeData {} }.exceptionOrNull() is DataCapacityExceededException)
            val firstResult = executor.finishMetricsWindow(first)
            check(firstResult.contains("inFlightPeakSampled=2 capacityRejectionsDelta=1"))
            release.countDown()
            check(completed.await(WAIT_SECONDS, TimeUnit.SECONDS))
            executor.submitControl {}.get(WAIT_SECONDS, TimeUnit.SECONDS)

            val second = executor.beginMetricsWindow()
            val secondStarted = CountDownLatch(1)
            executor.executeData {
                secondStarted.countDown()
                resumeSecond.await()
            }
            check(secondStarted.await(WAIT_SECONDS, TimeUnit.SECONDS))
            val secondResult = executor.finishMetricsWindow(second)
            check(secondResult.contains("inFlightPeakSampled=1 capacityRejectionsDelta=0"))
        } finally {
            resumeSecond.countDown()
            release.countDown()
            executor.shutdownNow()
        }
    }

    @Test
    fun cleanupTaskDoesNotIncreaseControlTaskCount() {
        val executor = ControllerSerialExecutor("cleanup分類試験")
        try {
            val window = executor.beginMetricsWindow()
            executor.submitControl(cleanup = true) { Unit }.get(WAIT_SECONDS, TimeUnit.SECONDS)
            val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(WAIT_SECONDS)
            while (!executor.metricsSnapshot().contains("cleanupTasksFinished=1") &&
                System.nanoTime() < deadline
            ) {
                Thread.yield()
            }
            val result = executor.finishMetricsWindow(window)
            check(result.contains("controlFinishedDelta=0"))
            check(result.contains("cleanupFinishedDelta=1"))
        } finally {
            executor.shutdownNow()
        }
    }

    // 取得と標本読取りの間へ解放を挟み、競合を確率や負荷に依存せず再現する。
    @Suppress("LongMethod")
    @Test
    fun sampledPeakCanMissReservationWhenOwnerReleasesBeforeSampling() {
        val executor = ControllerSerialExecutor("Section標本競合試験", maxPendingDataTasks = 2)
        val pauseSample = AtomicBoolean(false)
        val acquiredSecond = CountDownLatch(1)
        val resumeSample = CountDownLatch(1)
        val firstStarted = CountDownLatch(1)
        val releaseFirst = CountDownLatch(1)
        val secondFinished = CountDownLatch(1)
        val submitFailure = AtomicReference<Throwable>()
        val slots =
            object : Semaphore(2) {
                override fun availablePermits(): Int {
                    if (pauseSample.compareAndSet(true, false)) {
                        // 一つ目は未解放、二つ目は取得済みなので実占有は2。
                        check(super.availablePermits() == 0)
                        acquiredSecond.countDown()
                        check(resumeSample.await(WAIT_SECONDS, TimeUnit.SECONDS))
                    }
                    return super.availablePermits()
                }
            }
        ReflectionHelpers.setField(executor, "pendingDataSlots", slots)
        val submitter =
            Thread {
                submitFailure.set(
                    runCatching { executor.executeData { secondFinished.countDown() } }.exceptionOrNull(),
                )
            }
        try {
            executor.executeData {
                firstStarted.countDown()
                releaseFirst.await()
            }
            check(firstStarted.await(WAIT_SECONDS, TimeUnit.SECONDS))
            pauseSample.set(true)
            submitter.start()
            check(acquiredSecond.await(WAIT_SECONDS, TimeUnit.SECONDS))
            releaseFirst.countDown()
            executor.submitControl {}.get(WAIT_SECONDS, TimeUnit.SECONDS)
            check(slots.availablePermits() == 1)
            resumeSample.countDown()
            submitter.join(JOIN_WAIT_MS)
            check(!submitter.isAlive && submitFailure.get() == null)
            check(secondFinished.await(WAIT_SECONDS, TimeUnit.SECONDS))
            executor.submitControl {}.get(WAIT_SECONDS, TimeUnit.SECONDS)
            check(slots.availablePermits() == 2)
            check(executor.metricsSnapshot().contains("dataInFlightPeakSampled=1 dataCapacityRejections=0"))
        } finally {
            releaseFirst.countDown()
            resumeSample.countDown()
            submitter.interrupt()
            submitter.join(JOIN_WAIT_MS)
            executor.shutdownNow()
        }
    }

    @Test
    fun controllerExecutorShutdownReturnsDiscardedDataPermit() {
        val executor = ControllerSerialExecutor("shutdown-permit-test", maxPendingDataTasks = 1)
        val controlStarted = CountDownLatch(1)
        val releaseControl = CountDownLatch(1)
        val slots =
            generateSequence<Class<*>>(executor.javaClass) { it.superclass }
                .mapNotNull { type -> type.declaredFields.singleOrNull { it.name == "pendingDataSlots" } }
                .first()
                .apply { isAccessible = true }
                .get(executor) as Semaphore
        try {
            executor.executeControl {
                controlStarted.countDown()
                runCatching { releaseControl.await() }
            }
            check(controlStarted.await(WAIT_SECONDS, TimeUnit.SECONDS))
            executor.executeData { error("破棄対象data taskが実行されました") }
            check(slots.availablePermits() == 0)
            check(runCatching { executor.executeData {} }.isFailure)
            check(slots.availablePermits() == 0)
            check(executor.shutdownNow().size == 1)
            check(slots.availablePermits() == 1)
        } finally {
            releaseControl.countDown()
            executor.shutdownNow()
        }
    }

    // 採番境界と本番releaseの失敗・再試行を同じownerで検査する。
    @Suppress("LongMethod")
    @Test
    fun controllerReleaseRetriesCleanupAfterNormalSequenceExhaustion() {
        val executor = ControllerSerialExecutor("枯渇後controller解放試験")
        var cleanupCalls = 0
        val controller =
            controllerForRelease(executor) {
                cleanupCalls++
                check(cleanupCalls != 1) { "解放境界の試験用失敗" }
            }
        val sequence =
            PrioritySerialExecutor::class.java
                .getDeclaredField("nextSequence")
                .apply { isAccessible = true }
                .get(executor) as AtomicLong
        val released = TunerController::class.java.getDeclaredField("released").apply { isAccessible = true }
        try {
            sequence.set(Long.MAX_VALUE)
            executor.submitControl {}.get(WAIT_SECONDS, TimeUnit.SECONDS)
            check(sequence.get() == Long.MIN_VALUE)
            check(runCatching { executor.submitControl {} }.isFailure)
            val failure = runCatching { controller.release() }.exceptionOrNull()
            check(failure?.message == "解放境界の試験用失敗")
            check(cleanupCalls == 1 && !released.getBoolean(controller) && !executor.isShutdown)
            controller.release()
            check(cleanupCalls == 2 && released.getBoolean(controller) && executor.isShutdown)
            controller.release()
            check(cleanupCalls == 2)
        } finally {
            executor.shutdownNow()
        }
    }

    // 優先releaseが受理済みcontrolを破棄したとき、同期callerを待機中のまま残さない。
    @Suppress("LongMethod")
    @Test
    fun priorityReleaseFinishesDiscardedCurrentGenerationCaller() {
        val executor = ControllerSerialExecutor("優先release終了通知試験")
        val controller = controllerForRelease(executor)
        val ownerStarted = CountDownLatch(1)
        val resumeOwner = CountDownLatch(1)
        val resumeNormal = CountDownLatch(1)
        val currentDone = CountDownLatch(1)
        val releaseDone = CountDownLatch(1)
        val currentFailure = AtomicReference<Throwable>()
        val releaseFailure = AtomicReference<Throwable>()
        val currentCaller =
            Thread {
                currentFailure.set(runCatching { controller.currentGeneration() }.exceptionOrNull())
                currentDone.countDown()
            }
        val releaseCaller =
            Thread {
                releaseFailure.set(runCatching { controller.release() }.exceptionOrNull())
                releaseDone.countDown()
            }
        try {
            executor.executeControl {
                ownerStarted.countDown()
                runCatching { resumeOwner.await() }
            }
            check(ownerStarted.await(WAIT_SECONDS, TimeUnit.SECONDS))
            executor.submitControl {
                runCatching { resumeNormal.await() }
                Unit
            }
            currentCaller.start()
            awaitQueuedTasks(executor, 2)
            releaseCaller.start()
            awaitQueuedTasks(executor, 3)
            resumeOwner.countDown()
            check(releaseDone.await(WAIT_SECONDS, TimeUnit.SECONDS))
            check(releaseFailure.get() == null && executor.isShutdown)
            check(currentDone.await(WAIT_SECONDS, TimeUnit.SECONDS))
            check(currentFailure.get() is CancellationException)
        } finally {
            resumeOwner.countDown()
            resumeNormal.countDown()
            executor.shutdownNow()
            currentCaller.interrupt()
            releaseCaller.interrupt()
            currentCaller.join(JOIN_WAIT_MS)
            releaseCaller.join(JOIN_WAIT_MS)
        }
    }

    @Test
    fun controllerShutdownCompletesUnstartedNormalAndCleanupFutures() {
        val executor = ControllerSerialExecutor("control Future破棄試験")
        val started = CountDownLatch(1)
        val resume = CountDownLatch(1)
        try {
            executor.executeControl {
                started.countDown()
                runCatching { resume.await() }
            }
            check(started.await(WAIT_SECONDS, TimeUnit.SECONDS))
            val normal = executor.submitControl<Unit> { error("破棄対象の通常controlが実行されました") }
            val cleanup = executor.submitControl<Unit>(cleanup = true) { error("破棄対象のcleanupが実行されました") }
            check(executor.shutdownNow().size == 2)
            listOf(normal, cleanup).forEach { task ->
                check(task.isDone && task.isCancelled)
                val failure = runCatching { task.get(WAIT_SECONDS, TimeUnit.SECONDS) }.exceptionOrNull()
                check(failure is CancellationException)
            }
        } finally {
            resume.countDown()
            executor.shutdownNow()
        }
    }

    private fun awaitQueuedTasks(
        executor: ControllerSerialExecutor,
        count: Int,
    ) {
        val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(WAIT_SECONDS)
        while (executor.queue.size != count && System.nanoTime() < deadline) Thread.yield()
        check(executor.queue.size == count)
    }

    // 正規生成・停止済みPipelineを保持し、Controllerの投入・終了境界へ失敗を注入する。
    private fun controllerForRelease(
        executor: ControllerSerialExecutor,
        onClear: () -> Unit = {},
    ): TunerController {
        val controller = TunerController(RuntimeEnvironment.getApplication(), "controller-boundary-test")
        ReflectionHelpers.getField<ControllerSerialExecutor>(controller, "sectionExecutor").shutdownNow()
        ReflectionHelpers.setField(controller, "sectionExecutor", executor)
        ReflectionHelpers.getField<PlaybackPipeline>(controller, "playbackPipeline").close()
        val inputs =
            object : ConcurrentHashMap<TsPid, PlaybackPipeline.CaptionInput>() {
                override fun clear() {
                    onClear()
                    super.clear()
                }
            }
        ReflectionHelpers.setField(controller, "captionInputs", inputs)
        return controller
    }

    private companion object {
        const val WAIT_SECONDS = 1L
        const val JOIN_WAIT_MS = 1_000L
    }
}

internal fun sectionAdmissionTimingClass(): Class<Any> =
    Class.forName("com.maleicacid.tvinput.tis.TunerController\$EcmDeliveryTiming").let {
        @Suppress("UNCHECKED_CAST")
        it as Class<Any>
    }

internal fun sectionAdmissionHandleClass(): Class<Any> =
    Class.forName("com.maleicacid.tvinput.tis.TunerController\$TunerSectionFilterHandle").let {
        @Suppress("UNCHECKED_CAST")
        it as Class<Any>
    }

internal fun sectionAdmissionHandle(
    controller: TunerController,
    generation: Long,
): Any =
    sectionAdmissionHandleClass()
        .declaredConstructors
        .single { it.parameterCount == 5 }
        .apply { isAccessible = true }
        .newInstance(controller, TsPid.PAT.value, mutableListOf<Any>(), generation, false)
