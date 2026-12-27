// SDKとSIの既存Shadowを共有し、旧Filterが現行診断へ混入しないことを検査する。
@file:Suppress("MagicNumber")

package com.maleicacid.tvinput.tis

import android.media.tv.tuner.filter.Filter
import android.media.tv.tuner.filter.FilterEvent
import android.media.tv.tuner.filter.SectionEvent
import com.maleicacid.tvinput.aribsi.AribSiEngine
import com.maleicacid.tvinput.aribsi.SectionIngestController
import com.maleicacid.tvinput.aribsi.WellKnownSectionPid
import com.maleicacid.tvinput.common.FrequencyHz
import com.maleicacid.tvinput.common.TsPid
import com.maleicacid.tvinput.db.ChannelRecord
import com.maleicacid.tvinput.tis.TunerController.SectionFilterHandle
import com.maleicacid.tvinput.tis.TunerFrontendLeaseTransitionTest.NativeTuner
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import org.robolectric.shadow.api.Shadow
import org.robolectric.util.ReflectionHelpers
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Semaphore
import java.util.concurrent.TimeUnit

@RunWith(RobolectricTestRunner::class)
@Config(
    sdk = [35],
    instrumentedPackages = ["com.maleicacid.tvinput.aribsi"],
    shadows = [
        NativeTuner::class,
        TunerFrontendLeaseTransitionTest.NativeTrm::class,
        TunerFrontendLeaseTransitionTest.NativeFilter::class,
        TunerFrontendLeaseTransitionTest.SiEngineBoundary::class,
    ],
)
class TunerSectionSourceDiagnosticTest {
    @Test
    fun replacedFilterCannotIncrementMalformedOrOversizedDiagnostics() = checkEvents(retune = false)

    @Test
    fun oldGenerationCannotIncrementMalformedOrOversizedDiagnostics() = checkEvents(retune = true)

    @Test
    fun replacedFilterCannotIncrementInputDeliveryLoss() = checkDeliveryLoss(retune = false)

    @Test
    fun oldGenerationCannotIncrementInputDeliveryLoss() = checkDeliveryLoss(retune = true)

    @Test
    fun queuedSdkDeliveryFromReplacedFilterCannotReachSi() = checkQueuedSdkDelivery(retune = false)

    @Test
    fun queuedSdkDeliveryFromOldGenerationCannotReachSi() = checkQueuedSdkDelivery(retune = true)

    private fun checkQueuedSdkDelivery(retune: Boolean) {
        Fixture(retune).use { fixture ->
            fixture.replaceAfterQueuedSdkDelivery(retune)
            fixture.awaitData()
            check("sdtActualRead=0" in fixture.ingest.sdtDeliveryDiagnostic())
            check(fixture.ingest.inputDeliveryLossCount == 0)
            fixture.sdkCurrentDelivery()
            fixture.awaitData()
            check("sdtActualRead=1" in fixture.ingest.sdtDeliveryDiagnostic())
        }
    }

    private fun checkEvents(retune: Boolean) {
        Fixture(retune).use { fixture ->
            fixture.event(fixture.stale, 0L)
            fixture.event(fixture.stale, 4097L)
            fixture.awaitData()
            fixture.checkCounters(0)
            fixture.event(fixture.current, 0L)
            fixture.event(fixture.current, 4097L)
            fixture.awaitData()
            // payloadなしの過大eventはdrain不足も一度記録する。
            fixture.checkCounters(1)
        }
    }

    private fun checkDeliveryLoss(retune: Boolean) {
        Fixture(retune).use { fixture ->
            // 診断用controlは実行できる状態で、配送用のdata枠だけを埋める。
            val slots: Semaphore = ReflectionHelpers.getField(fixture.executor, "pendingDataSlots")
            val permits = slots.availablePermits()
            check(permits > 0 && slots.tryAcquire(permits))
            try {
                // close前に読み出し済みで、配送だけが後着するcallbackを再現する。
                fixture.deliver(fixture.stale)
                fixture.executor.submitControl {}.get(5, TimeUnit.SECONDS)
                check(fixture.ingest.inputDeliveryLossCount == 0)
                fixture.deliver(fixture.current)
                fixture.executor.submitControl {}.get(5, TimeUnit.SECONDS)
                check(fixture.ingest.inputDeliveryLossCount == 1)
                for (read in listOf(-1, 0, 20)) fixture.deliver(fixture.current, read, expected = 40)
                fixture.executor.submitControl {}.get(5, TimeUnit.SECONDS)
                check(fixture.ingest.inputDeliveryLossCount == 4)
                fixture.checkReadCounts(errors = 2, short = 1)
            } finally {
                slots.release(permits)
            }
            for (read in listOf(-1, 0, 20)) fixture.deliver(fixture.current, read, expected = 40)
            fixture.awaitData()
            check(fixture.ingest.inputDeliveryLossCount == 4)
            fixture.checkReadCounts(errors = 4, short = 2)
        }
    }

    private data class Source(
        val filter: Filter,
        val handle: SectionFilterHandle,
        val generation: Long,
    )

    private class Fixture(
        retune: Boolean,
    ) : AutoCloseable {
        private val pid = WellKnownSectionPid.SDT_BAT
        private val engine = AribSiEngine(RuntimeEnvironment.getApplication())
        val ingest = SectionIngestController(engine)
        private val controller: TunerController
        val executor: ControllerSerialExecutor
        val stale: Source
        val current: Source

        init {
            NativeTuner.instances.clear()
            NativeTuner.current = null
            NativeTuner.successfulTunes = true
            NativeTuner.failNextConstruction = false
            controller = TunerController(RuntimeEnvironment.getApplication(), "section-source-test")
            executor = ReflectionHelpers.getField(controller, "sectionExecutor")
            controller.setSectionIngestController(ingest)
            val candidate =
                ScanCandidate(ChannelRecord.DELIVERY_SYSTEM_ISDB_T, FrequencyHz(473_142_857L), displayChannel = "13")
            check(controller.tuneForScan(candidate).success)
            stale = source()
            if (retune) {
                check(controller.tuneForScan(candidate).success)
            } else {
                controller.closeSectionFilter(pid)
                check(controller.openSectionFilter(pid).isOpen)
            }
            current = source()
            check(stale.filter !== current.filter)
            check((stale.generation != current.generation) == retune)
        }

        fun replaceAfterQueuedSdkDelivery(retune: Boolean) {
            executor
                .submitControl {
                    val queuedBefore = executor.queue.size
                    sdkDelivery(source())
                    check(executor.queue.size == queuedBefore + 1)
                    if (retune) {
                        val candidate =
                            ScanCandidate(
                                ChannelRecord.DELIVERY_SYSTEM_ISDB_T,
                                FrequencyHz(473_142_857L),
                                displayChannel = "13",
                            )
                        check(controller.tuneForScan(candidate).success)
                    } else {
                        controller.closeSectionFilter(pid)
                        check(controller.openSectionFilter(pid).isOpen)
                    }
                }.get(5, TimeUnit.SECONDS)
        }

        fun sdkCurrentDelivery() = sdkDelivery(source())

        private fun sdkDelivery(source: Source) {
            val bytes = byteArrayOf(0x42, 0, 0)
            Shadow.extract<TunerFrontendLeaseTransitionTest.NativeFilter>(source.filter).offer(bytes)
            val event =
                ReflectionHelpers.callConstructor(
                    SectionEvent::class.java,
                    ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, 0),
                    ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, 0),
                    ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, 0),
                    ReflectionHelpers.ClassParameter.from(Long::class.javaPrimitiveType, bytes.size.toLong()),
                )
            ReflectionHelpers.callInstanceMethod<Unit>(
                source.filter,
                "onFilterEvent",
                ReflectionHelpers.ClassParameter.from(Array<FilterEvent>::class.java, arrayOf<FilterEvent>(event)),
            )
        }

        private fun source(): Source {
            val filters = ReflectionHelpers.getField<Map<TsPid, List<Filter>>>(controller, "sectionFilters")
            val handles =
                ReflectionHelpers.getField<Map<TsPid, SectionFilterHandle>>(controller, "sectionFilterHandles")
            return Source(
                filters.getValue(pid).single(),
                handles.getValue(pid),
                ReflectionHelpers.getField(controller, "tuneGeneration"),
            )
        }

        fun event(
            source: Source,
            length: Long,
        ) {
            val event =
                ReflectionHelpers.callConstructor(
                    SectionEvent::class.java,
                    ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, 0),
                    ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, 0),
                    ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, 0),
                    ReflectionHelpers.ClassParameter.from(Long::class.javaPrimitiveType, length),
                )
            invoke("handleSectionFilterEvent", source.filter, event, source.handle)
        }

        fun deliver(
            source: Source,
            read: Int = 1,
            expected: Int = 1,
        ) {
            val data = ByteArray(expected).apply { this[0] = 0x42 }
            invoke("deliverSectionRead", source.filter, data, read, source.handle)
        }

        fun checkReadCounts(
            errors: Int,
            short: Int,
        ) {
            val errorCounts = ReflectionHelpers.getField<Map<TsPid, Int>>(controller, "sectionReadErrorCounters")
            val shortCounts = ReflectionHelpers.getField<Map<TsPid, Int>>(controller, "sectionShortReadCounters")
            check(errorCounts[pid] == errors)
            check(shortCounts[pid] == short)
        }

        private fun invoke(
            name: String,
            vararg args: Any,
        ) {
            val method = TunerController::class.java.declaredMethods.single { it.name.startsWith(name) }
            method.isAccessible = true
            method.invoke(controller, *args)
        }

        fun awaitData() {
            val finished = CountDownLatch(1)
            executor.executeData { finished.countDown() }
            check(finished.await(5, TimeUnit.SECONDS))
        }

        fun checkCounters(expected: Int) {
            val names = listOf("sectionMalformedCounters", "sectionOversizedCounters", "sectionReadErrorCounters")
            for (name in names) {
                val counters = ReflectionHelpers.getField<Map<TsPid, Int>>(controller, name)
                check((counters[pid] ?: 0) == expected) { "$name=$counters expected=$expected" }
            }
        }

        override fun close() {
            controller.release()
            engine.close()
        }
    }
}
