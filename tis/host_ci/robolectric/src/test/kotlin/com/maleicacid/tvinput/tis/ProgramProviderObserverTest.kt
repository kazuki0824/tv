@file:Suppress("MagicNumber")

package com.maleicacid.tvinput.tis

import android.content.ContentValues
import com.maleicacid.tvinput.aribsi.AribRatingMapper
import com.maleicacid.tvinput.aribsi.ProgramPublishSnapshot
import com.maleicacid.tvinput.aribsi.ServicePolicyEvaluator
import com.maleicacid.tvinput.common.ServiceKey
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import org.robolectric.util.ReflectionHelpers
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger

@RunWith(RobolectricTestRunner::class)
@Config(
    sdk = [35],
    instrumentedPackages = ["com.maleicacid.tvinput.aribsi"],
    shadows = [TunerFrontendLeaseTransitionTest.SiEngineBoundary::class],
)
class ProgramProviderObserverTest {
    // 実Session observerとowner占有を通し、通知数がtask数へ増幅しないことを検査する。
    @Suppress("LongMethod")
    @Test
    fun providerBurstMarksOneDirtyStateWithoutReleasingSession() {
        val context = RuntimeEnvironment.getApplication()
        val session = MaleicacidLiveSession(context, context, "provider-burst-test", "provider-burst-test")
        val executor = ReflectionHelpers.getField<LifecycleSerialExecutor>(session, "sessionExecutor")
        val released = ReflectionHelpers.getField<AtomicBoolean>(session, "releaseOnce")
        val dirty = ReflectionHelpers.getField<AtomicBoolean>(session, "programProviderDirty")
        val service = ServiceKey(4, 1, 1)
        val reads = AtomicInteger()
        val store =
            object : TvProviderWriter.ChannelStore {
                override fun indexExistingChannelIds(
                    keys: Set<ServiceKey>,
                    satelliteServices: MutableSet<ServiceKey>?,
                ): Result<Map<ServiceKey, Long>> = Result.success(mapOf(service to 1L).filterKeys { it in keys })

                override fun indexExistingProgramsForService(channelId: Long): Result<Map<String, Long>> {
                    check(channelId == 1L)
                    reads.incrementAndGet()
                    return Result.success(emptyMap())
                }

                override fun upsertProgramsBatch(
                    requests: List<TvProviderWriter.ProgramUpsertRequest>,
                ): Result<List<TvProviderWriter.ProgramUpsertOutcome>> {
                    check(requests.isEmpty())
                    return Result.success(emptyList())
                }

                override fun insertChannel(values: ContentValues): Result<Long?> = error("予期しないチャンネル追加")

                override fun updateChannel(
                    channelId: Long,
                    values: ContentValues,
                ): Result<Int> = error("予期しないチャンネル更新")
            }
        val coordinator = ProgramPublishCoordinator(TvProviderWriter("provider-burst-test", store, testOnly = true))
        val publisher = ReflectionHelpers.getField<LiveProgramPublisher>(session, "programPublisher")
        ReflectionHelpers.setField(publisher, "coordinator", coordinator)
        val snapshot =
            ProgramPublishSnapshot(
                discoveryProfile = 0,
                ingestSequence = 0L,
                events = emptyList(),
                updateWindows = emptyList(),
                semanticFactsByServiceKey = emptyMap(),
                descriptorDiagnostics = emptyList(),
                parserDiagnostics = emptyList(),
            )

        fun checkVerifiedEmptyProgram(): ProgramPublishCoordinator.ProgramPublishResult =
            coordinator.publishWithUpdates(
                ChannelScanController.PublishMode.LIVE_TUNE_REFRESH,
                emptyList(),
                emptyList(),
                setOf(service),
                verifiedEmptyServiceKeys = setOf(service),
            )

        fun consumeProviderNotification() {
            publisher.submit(
                LiveProgramPublisher.Input(
                    snapshot,
                    service,
                    AribRatingMapper.BroadcastProfile.UNRESOLVED,
                    ServicePolicyEvaluator.evaluateLive(null, service),
                    emptyMap(),
                ),
            )
            awaitLivePublication()
        }
        consumeProviderNotification()

        val observer = ReflectionHelpers.getField<android.database.ContentObserver>(session, "programProviderObserver")
        val entered = CountDownLatch(1)
        val unblock = CountDownLatch(1)
        try {
            executor.callControl(5_000L) {
                check(checkVerifiedEmptyProgram().hasCommittedTarget)
                check(checkVerifiedEmptyProgram().skippedUnchanged == 1 && reads.get() == 1)
            }
            executor.executeControl {
                entered.countDown()
                check(unblock.await(5, TimeUnit.SECONDS))
            }
            check(entered.await(5, TimeUnit.SECONDS))
            val before = executor.queue.size
            repeat(128) { observer.onChange(false) }
            check(executor.queue.size == before + 1)
            check(!released.get() && dirty.get() && reads.get() == 1)
            unblock.countDown()
            executor.callControl(5_000L) {
                consumeProviderNotification()
                check(checkVerifiedEmptyProgram().hasCommittedTarget && reads.get() == 2)
                consumeProviderNotification()
                check(checkVerifiedEmptyProgram().skippedUnchanged == 1 && reads.get() == 2)
                check(!dirty.get() && !released.get())
            }
        } finally {
            unblock.countDown()
            session.onRelease()
            check(executor.awaitTermination(5, TimeUnit.SECONDS))
        }
    }
}
