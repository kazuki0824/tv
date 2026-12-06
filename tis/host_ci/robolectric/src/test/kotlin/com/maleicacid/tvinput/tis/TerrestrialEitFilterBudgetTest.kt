@file:Suppress("MagicNumber")

package com.maleicacid.tvinput.tis

import android.media.tv.tuner.filter.Filter
import android.media.tv.tuner.filter.FilterEvent
import android.media.tv.tuner.filter.SectionEvent
import com.maleicacid.tvinput.aribsi.AribSiEngine
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.common.TsPid
import com.maleicacid.tvinput.tis.TunerFrontendLeaseTransitionTest.Companion.terrestrial
import com.maleicacid.tvinput.tis.TunerFrontendLeaseTransitionTest.NativeFilter
import com.maleicacid.tvinput.tis.TunerFrontendLeaseTransitionTest.NativeTrm
import com.maleicacid.tvinput.tis.TunerFrontendLeaseTransitionTest.NativeTuner
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import org.robolectric.shadow.api.Shadow
import org.robolectric.util.ReflectionHelpers
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], shadows = [NativeTuner::class, NativeFilter::class, NativeTrm::class])
class TerrestrialEitFilterBudgetTest {
    @Test
    fun scanKeepsNineProgramMapsAndReopensEitLayersWhenCapacityReturns() {
        val context = RuntimeEnvironment.getApplication()
        AribSiEngine(context).use { engine ->
            ChannelScanController(context, "filter-budget", engine, ScanPurpose.SETUP_SCAN).use { scan ->
                val tuner = ReflectionHelpers.getField<TunerController>(scan, "tunerController")
                NativeTuner.successfulTunes = true
                try {
                    check(tuner.tuneForScan(terrestrial(), eitPfActualOnly = true) { engine.reset() }.success)
                    val sdk = checkNotNull(NativeTuner.current)
                    sdk.sectionFilterCount = 16

                    fun filters(): Map<TsPid, List<Filter>> = ReflectionHelpers.getField(tuner, "sectionFilters")
                    val initial = filters().values.sumOf { it.size }
                    check(initial == 7)
                    deliver(tuner, filters().getValue(TsPid.SDT_BAT).single(), SDT_ALL)
                    check(filters().keys.containsAll(listOf(TsPid.M_EIT, TsPid.L_EIT)))
                    deliver(tuner, filters().getValue(TsPid.PAT).single(), PAT_NINE)
                    val maps = (0x101..0x109).map(::TsPid)
                    check(filters().keys.containsAll(maps))
                    check(filters().values.sumOf { it.size } == 16)
                    check(TsPid.M_EIT !in filters() && TsPid.L_EIT !in filters())
                    deliver(tuner, filters().getValue(TsPid.PAT).single(), PAT_TWO)
                    check(filters().keys.containsAll(listOf(TsPid.M_EIT, TsPid.L_EIT)))
                    check(filters().values.sumOf { it.size } == initial + 4)
                } finally {
                    NativeTuner.successfulTunes = false
                }
            }
        }
    }

    @Test
    fun bootReceivesMiddleLayerAtFullCapacity() {
        val target = ServiceKey(0x22, 0x11, 1)
        withBootAtCapacity(setOf(target)) { tuner, filters, engine ->
            deliver(tuner, filters.getValue(TsPid.SDT_BAT).single(), SDT_MIDDLE)
            check(TsPid.EIT !in filters && TsPid.L_EIT !in filters && TsPid.M_EIT in filters)
            check(filters.values.sumOf { it.size } == 16)
            deliver(tuner, filters.getValue(TsPid.M_EIT).single(), PF_SERVICE_ONE)
            check(
                engine
                    .serviceRegistrationSnapshot()
                    .eitInstances
                    .single()
                    .serviceKey == target,
            )
        }
    }

    @Test
    fun bootCollectsBothFixedTargetsWithOneEitSlot() {
        val targets = setOf(ServiceKey(0x22, 0x11, 1), ServiceKey(0x22, 0x11, 2))
        // SDTに現れない登録済みの局も同じTSに残っている。
        withBootAtCapacity(targets + ServiceKey(0x22, 0x11, 3)) { tuner, filters, engine ->
            val sdt = filters.getValue(TsPid.SDT_BAT).single()
            deliver(tuner, sdt, SDT_HIGH_AND_MIDDLE)
            deliver(tuner, filters.getValue(TsPid.EIT).single(), PF_SERVICE_ONE)
            deliver(tuner, sdt, SDT_HIGH_AND_MIDDLE)
            check(TsPid.EIT !in filters && TsPid.M_EIT in filters)
            deliver(tuner, filters.getValue(TsPid.M_EIT).single(), PF_SERVICE_TWO)
            check(
                engine
                    .serviceRegistrationSnapshot()
                    .eitInstances
                    .map { it.serviceKey }
                    .toSet() == targets,
            )
            deliver(tuner, sdt, SDT_HIGH_AND_MIDDLE)
            check(TsPid.EIT in filters && TsPid.M_EIT !in filters)
            check(filters.values.sumOf { it.size } == 16)
        }
    }

    private fun withBootAtCapacity(
        targets: Set<ServiceKey>,
        block: (TunerController, Map<TsPid, List<Filter>>, AribSiEngine) -> Unit,
    ) {
        val context = RuntimeEnvironment.getApplication()
        AribSiEngine(context).use { engine ->
            ChannelScanController(context, "middle-layer", engine, ScanPurpose.BOOT_EPG_SYNC).use { scan ->
                val tuner = ReflectionHelpers.getField<TunerController>(scan, "tunerController")
                NativeTuner.successfulTunes = true
                try {
                    check(tuner.tuneForScan(terrestrial(), epgTargets = targets) { engine.reset() }.success)
                    checkNotNull(NativeTuner.current).sectionFilterCount = 16
                    val filters = ReflectionHelpers.getField<Map<TsPid, List<Filter>>>(tuner, "sectionFilters")
                    deliver(tuner, filters.getValue(TsPid.PAT).single(), PAT_NINE)
                    block(tuner, filters, engine)
                } finally {
                    NativeTuner.successfulTunes = false
                }
            }
        }
    }

    private fun deliver(
        tuner: TunerController,
        filter: Filter,
        hex: String,
    ) {
        val bytes = hex.chunked(2).map { it.toInt(16).toByte() }.toByteArray()
        Shadow.extract<NativeFilter>(filter).offer(bytes)
        val event =
            ReflectionHelpers.callConstructor(
                SectionEvent::class.java,
                ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, bytes.first().toInt()),
                ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, 0),
                ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, 0),
                ReflectionHelpers.ClassParameter.from(Long::class.javaPrimitiveType, bytes.size.toLong()),
            )
        val callback = checkNotNull(NativeTuner.current).filterCallbacks.getValue(filter)
        callback.onFilterEvent(filter, arrayOf<FilterEvent>(event))
        val drained = CountDownLatch(1)
        val executor = ReflectionHelpers.getField<ControllerSerialExecutor>(tuner, "sectionExecutor")
        executor.executeData { drained.countDown() }
        check(drained.await(5, TimeUnit.SECONDS))
    }

    companion object {
        private const val PAT_NINE =
            "00b02d0011c100000001e1010002e1020003e1030004e1040005e105" +
                "0006e1060007e1070008e1080009e109579f4b87"
        private const val PAT_TWO = "00b0110011c300000001e1010002e102831b8492"
        private const val SDT_ALL = "42f0110011c100000022ff0001ff8000d36a5513"
        private const val SDT_MIDDLE = "42f0110011c300000022ff0001e980003dab641a"
        private const val SDT_HIGH_AND_MIDDLE = "42f0160011c100000022ff0001f180000002e980008d188f01"
        private const val PF_SERVICE_TWO = "4ef00f0002c1000000110022004e21fc2bf3"
        private const val PF_SERVICE_ONE = "4ef00f0001c1000000110022004ea48cd6ed"
    }
}
