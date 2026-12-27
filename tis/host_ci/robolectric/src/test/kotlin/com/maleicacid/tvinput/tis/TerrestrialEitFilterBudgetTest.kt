@file:Suppress("MagicNumber")

package com.maleicacid.tvinput.tis

import android.media.tv.tuner.Tuner
import android.media.tv.tuner.filter.Filter
import android.media.tv.tuner.filter.FilterEvent
import android.media.tv.tuner.filter.SectionEvent
import android.media.tv.tuner.filter.TsFilterConfiguration
import android.net.Uri
import com.maleicacid.tvinput.aribsi.AribSiEngine
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.common.TsPid
import com.maleicacid.tvinput.tis.TunerFrontendLeaseTransitionTest.Companion.satellite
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
import org.robolectric.shadows.ShadowLog
import org.robolectric.util.ReflectionHelpers
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], shadows = [NativeTuner::class, NativeFilter::class, NativeTrm::class])
class TerrestrialEitFilterBudgetTest {
    @Test
    fun bootWithTenProgramMapsOpensOnlyTargetAndCollectsItsPf() {
        val target = ServiceKey(0x22, 0x11, 1)
        withScanController(ScanPurpose.BOOT_EPG_SYNC) { tuner, engine, _ ->
            for (patFirst in listOf(true, false)) {
                check(tuner.tuneForScan(terrestrial(), epgTargets = setOf(target)) { engine.reset() }.success)
                checkNotNull(NativeTuner.current).sectionFilterCount = 16
                val filters = ReflectionHelpers.getField<Map<TsPid, List<Filter>>>(tuner, "sectionFilters")
                val pat = filters.getValue(TsPid.PAT).single()
                val sdt = filters.getValue(TsPid.SDT_BAT).single()
                if (patFirst) deliver(tuner, pat, PAT_TEN)
                deliver(tuner, sdt, SDT_TEN)
                if (!patFirst) deliver(tuner, pat, PAT_TEN)
                check((0x101..0x10a).filter { TsPid(it) in filters } == listOf(0x101))
                deliver(tuner, filters.getValue(TsPid.EIT).single(), PF_SERVICE_ONE)
                check(
                    engine
                        .serviceRegistrationSnapshot()
                        .eitInstances
                        .single()
                        .serviceKey == target,
                )
            }
        }
    }

    @Test
    fun unavailableCapabilityQueryDoesNotPreventFilterAdmission() {
        val target = ServiceKey(0x22, 0x11, 1)
        withScanController(ScanPurpose.BOOT_EPG_SYNC) { tuner, engine, _ ->
            val sdk = checkNotNull(NativeTuner.current)
            sdk.demuxCapabilitiesAvailable = false
            check(tuner.tuneForScan(terrestrial(), epgTargets = setOf(target)) { engine.reset() }.success)
            val filters = ReflectionHelpers.getField<Map<TsPid, List<Filter>>>(tuner, "sectionFilters")
            deliver(tuner, filters.getValue(TsPid.PAT).single(), PAT_ONE)
            deliver(tuner, filters.getValue(TsPid.SDT_BAT).single(), SDT_HIGH_AND_LOW)
            check(TsPid(0x101) in filters && TsPid.EIT in filters && TsPid.L_EIT in filters)
        }
    }

    @Test
    fun fixedBootTargetKeepsAnnouncedScheduleWithoutPf() {
        val target = ServiceKey(0x22, 0x11, 1)
        withScanController(ScanPurpose.BOOT_EPG_SYNC) { tuner, engine, _ ->
            check(tuner.tuneForScan(terrestrial(), epgTargets = setOf(target)) { engine.reset() }.success)
            val sdk = checkNotNull(NativeTuner.current)
            sdk.sectionFilterCount = 16
            val filters = ReflectionHelpers.getField<Map<TsPid, List<Filter>>>(tuner, "sectionFilters")
            val pat = filters.getValue(TsPid.PAT).single()
            val sdt = filters.getValue(TsPid.SDT_BAT).single()
            deliver(tuner, pat, PAT_ONE)
            deliver(tuner, sdt, SDT_HIGH_AND_MIDDLE)
            val high = filters.getValue(TsPid.EIT).single()
            repeat(2) {
                check(TsPid.M_EIT !in filters && TsPid.L_EIT !in filters)
                check(filters.getValue(TsPid.EIT).single() === high)
                check(filters.values.sumOf { it.size } < sdk.sectionFilterCount)
                deliver(tuner, sdt, SDT_HIGH_AND_MIDDLE)
            }
            deliver(tuner, high, PF_SERVICE_ONE)
            check(
                engine
                    .serviceRegistrationSnapshot()
                    .eitInstances
                    .single()
                    .serviceKey == target,
            )
            deliver(tuner, sdt, SDT_SCHEDULE_ONLY)
            check(filters.getValue(TsPid.EIT).single() === high)
            check(TsPid.M_EIT !in filters && TsPid.L_EIT !in filters)
            deliver(tuner, high, SCHEDULE_SERVICE_ONE)
            check(
                engine.serviceRegistrationSnapshot().eitInstances.any {
                    it.serviceKey == target && it.tableId == 0x50
                },
            )
            deliver(tuner, sdt, SDT_NO_EIT)
            check(TsPid.EIT !in filters && TsPid.M_EIT !in filters && TsPid.L_EIT !in filters)
        }
    }

    @Test
    fun setupDoesNotSubscribeToScheduleOnlyServices() {
        withScanController(ScanPurpose.SETUP_SCAN) { tuner, engine, _ ->
            check(tuner.tuneForScan(terrestrial(), eitPfActualOnly = true) { engine.reset() }.success)
            val filters = ReflectionHelpers.getField<Map<TsPid, List<Filter>>>(tuner, "sectionFilters")
            deliver(tuner, filters.getValue(TsPid.SDT_BAT).single(), SDT_SCHEDULE_ONLY)
            check(TsPid.EIT !in filters && TsPid.M_EIT !in filters && TsPid.L_EIT !in filters)
        }
    }

    @Test
    fun setupContinuesAfterInitialEitOpenRejection() {
        withScanController(ScanPurpose.SETUP_SCAN) { tuner, engine, _ ->
            val sdk = checkNotNull(NativeTuner.current)
            sdk.sectionFilterCapacityReached = {
                sdk.filters.count { Shadow.extract<NativeFilter>(it).closes == 0 } >= 6
            }
            check(tuner.tuneForScan(terrestrial(), eitPfActualOnly = true) { engine.reset() }.success)
            val filters = ReflectionHelpers.getField<Map<TsPid, List<Filter>>>(tuner, "sectionFilters")
            check(TsPid.EIT !in filters && TsPid.PAT in filters && TsPid.TDT in filters)
            sdk.sectionFilterCapacityReached = {
                sdk.filters.count { Shadow.extract<NativeFilter>(it).closes == 0 } >= 7
            }
            deliver(tuner, filters.getValue(TsPid.PAT).single(), PAT_ONE)
            check(TsPid(0x101) in filters)
        }
    }

    @Test
    fun satelliteLiveContinuesWithoutInitialEitWhileEpgSyncRollsBack() {
        for (forLive in listOf(true, false)) {
            withScanController(ScanPurpose.BOOT_EPG_SYNC) { tuner, _, _ ->
                val initial = tuner.tuneForScan(satellite())
                check(initial.success)
                val channel =
                    checkNotNull(initial.channel).copy(
                        uri = if (forLive) Uri.parse("content://android.media.tv/channel/1") else null,
                    )
                val sdk = checkNotNull(NativeTuner.current)
                sdk.sectionFilterCapacityReached = {
                    sdk.filters.count { Shadow.extract<NativeFilter>(it).closes == 0 } >= 6
                }
                val result = runCatching { tuneResolved(tuner, channel) }
                val filters = ReflectionHelpers.getField<Map<TsPid, List<Filter>>>(tuner, "sectionFilters")
                check(ReflectionHelpers.getField<Boolean>(tuner, "tuneAccepted") == forLive)
                if (forLive) {
                    check(result.getOrThrow().success)
                    check(TsPid.EIT !in filters && filters.values.sumOf { it.size } == 6)
                    val sdt = filters.getValue(TsPid.SDT_BAT).single()
                    deliver(tuner, sdt, SDT_ALL)
                    check(TsPid.EIT !in filters)
                    sdk.sectionFilterCapacityReached = { false }
                    deliver(tuner, sdt, SDT_ALL)
                    val recovered = filters.getValue(TsPid.EIT).single()
                    deliver(tuner, sdt, SDT_ALL)
                    check(filters.getValue(TsPid.EIT).single() === recovered)
                } else {
                    val failure = checkNotNull(result.exceptionOrNull())
                    val cause = generateSequence(failure) { it.cause }.last()
                    check(cause is IllegalStateException && cause.message.orEmpty().contains("初期section filter"))
                    check(filters.isEmpty())
                }
            }
        }
    }

    @Test
    fun setupDoesNotRotateEitWhenAnOptionalLayerIsDenied() {
        withScanController(ScanPurpose.SETUP_SCAN) { tuner, engine, _ ->
            check(tuner.tuneForScan(terrestrial(), eitPfActualOnly = true) { engine.reset() }.success)
            val sdk = checkNotNull(NativeTuner.current)
            val filters = ReflectionHelpers.getField<Map<TsPid, List<Filter>>>(tuner, "sectionFilters")
            sdk.sectionFilterCapacityReached = { filters.values.sumOf { it.size } >= 8 }
            val sdt = filters.getValue(TsPid.SDT_BAT).single()
            deliver(tuner, sdt, SDT_ALL)
            val high = filters.getValue(TsPid.EIT).single()
            val middle = filters.getValue(TsPid.M_EIT).single()
            repeat(3) {
                deliver(tuner, sdt, SDT_ALL)
                check(filters.getValue(TsPid.EIT).single() === high)
                check(filters.getValue(TsPid.M_EIT).single() === middle)
                check(TsPid.L_EIT !in filters)
            }
        }
    }

    @Test
    fun scanRecoversRequiredPmtWhenOtherDemuxHoldsSevenSlots() {
        withScanController(ScanPurpose.SETUP_SCAN) { tuner, engine, _ ->
            check(tuner.tuneForScan(terrestrial(), eitPfActualOnly = true) { engine.reset() }.success)
            val sdk = checkNotNull(NativeTuner.current)
            sdk.sectionFilterCount = 16
            val filters = ReflectionHelpers.getField<Map<TsPid, List<Filter>>>(tuner, "sectionFilters")
            deliver(tuner, filters.getValue(TsPid.SDT_BAT).single(), SDT_ALL)
            check(filters.values.sumOf { it.size } == 9)
            var otherDemux = 7
            var denied = 0
            sdk.sectionFilterCapacityReached = {
                val full = otherDemux + filters.values.sumOf { it.size } >= sdk.sectionFilterCount
                if (full) denied++
                full
            }
            val pat = filters.getValue(TsPid.PAT).single()
            deliver(tuner, pat, PAT_ONE)
            val pmt = filters.getValue(TsPid(0x101)).single()
            check(denied > 0 && TsPid.L_EIT !in filters)
            check(otherDemux + filters.values.sumOf { it.size } == sdk.sectionFilterCount)
            otherDemux = 0
            deliver(tuner, pat, PAT_ONE)
            check(filters.getValue(TsPid(0x101)).single() === pmt)
        }
    }

    @Test
    fun livePmtRetriesAfterEitStopFailureWhenCloseReturnsTheSlot() {
        for (retryDenied in listOf(false, true)) {
            withScanController(ScanPurpose.BOOT_EPG_SYNC) { tuner, engine, _ ->
                val initial = tuner.tuneForScan(terrestrial()) { engine.reset() }
                check(initial.success)
                val channel =
                    checkNotNull(initial.channel).copy(
                        uri = Uri.parse("content://android.media.tv/channel/1"),
                        serviceKey = ServiceKey(0x22, 0x11, 1),
                    )
                check(tuneResolved(tuner, channel).success)
                val sdk = checkNotNull(NativeTuner.current)
                val filters = ReflectionHelpers.getField<Map<TsPid, List<Filter>>>(tuner, "sectionFilters")
                deliver(tuner, filters.getValue(TsPid.SDT_BAT).single(), SDT_HIGH)
                val evicted = Shadow.extract<NativeFilter>(filters.getValue(TsPid.EIT).single())
                evicted.stopResult = Tuner.RESULT_UNKNOWN_ERROR
                val capacity = sdk.filters.count { Shadow.extract<NativeFilter>(it).closes == 0 }
                var attempts = 0
                sdk.sectionFilterCapacityReached = {
                    attempts++
                    val occupied = sdk.filters.count { Shadow.extract<NativeFilter>(it).closes == 0 }
                    (retryDenied && attempts == 2) || occupied >= capacity
                }
                ShadowLog.clear()
                val pat = filters.getValue(TsPid.PAT).single()
                val pmtPid = TsPid(0x101)
                deliver(tuner, pat, PAT_ONE)
                check(evicted.closes == 1)
                if (retryDenied) {
                    check(pmtPid !in filters)
                    check(pmtPid in ReflectionHelpers.getField<Set<TsPid>>(tuner, "sectionPidsDeniedByTuner"))
                    // 2回目のSDK拒否も通常の一時拒否として次のPATへつなぐ。
                    deliver(tuner, pat, PAT_ONE)
                }
                val pmt = filters.getValue(pmtPid).single()
                check(pmtPid !in ReflectionHelpers.getField<Set<TsPid>>(tuner, "sectionPidsDeniedByTuner"))
                check(
                    ShadowLog.getLogs().any {
                        it.msg.contains("低優先EITのstopに失敗") &&
                            it.throwable
                                ?.message
                                .orEmpty()
                                .contains("stop")
                    },
                )
                repeat(2) {
                    deliver(tuner, pat, PAT_ONE)
                    check(filters.getValue(pmtPid).single() === pmt)
                }
            }
        }
    }

    @Test
    fun eitCloseFailureKeepsOwnedHandleAndDoesNotRetryMandatoryOpen() {
        withScanController(ScanPurpose.SETUP_SCAN) { tuner, engine, _ ->
            check(tuner.tuneForScan(terrestrial(), eitPfActualOnly = true) { engine.reset() }.success)
            val sdk = checkNotNull(NativeTuner.current)
            val handles =
                ReflectionHelpers.getField<Map<TsPid, TunerController.SectionFilterHandle>>(
                    tuner,
                    "sectionFilterHandles",
                )
            val filters = ReflectionHelpers.getField<Map<TsPid, List<Filter>>>(tuner, "sectionFilters")
            val owned = handles.getValue(TsPid.EIT)
            val evicted = Shadow.extract<NativeFilter>(filters.getValue(TsPid.EIT).single())
            evicted.stopResult = Tuner.RESULT_UNKNOWN_ERROR
            evicted.rejectClose = true
            var attempts = 0
            sdk.sectionFilterCapacityReached = { ++attempts == 1 }
            try {
                check(!tuner.openProgramMapFilter(TsPid(0x101)).isOpen)
                check(attempts == 1 && evicted.closes == 1)
                check(handles.getValue(TsPid.EIT) === owned && !owned.isOpen)
                check(TsPid.EIT !in filters)
            } finally {
                evicted.stopResult = Tuner.RESULT_SUCCESS
                evicted.rejectClose = false
                tuner.closeSectionFilter(TsPid.EIT)
            }
            check(TsPid.EIT !in handles && evicted.closes == 2)
        }
    }

    @Test
    fun setupCancellationStopsPmtAndHighEitRetriesAfterSharedCapacityDenial() {
        for (duringClose in listOf(false, true)) {
            verifyCancelledFilterRetry(highEit = false, duringClose = duringClose)
            if (!duringClose) verifyCancelledFilterRetry(highEit = true, duringClose = false)
        }
    }

    private fun verifyCancelledFilterRetry(
        highEit: Boolean,
        duringClose: Boolean,
    ) {
        lateinit var sdk: NativeTuner
        withScanController(ScanPurpose.SETUP_SCAN) { tuner, engine, scan ->
            check(tuner.tuneForScan(terrestrial(), eitPfActualOnly = true) { engine.reset() }.success)
            sdk = checkNotNull(NativeTuner.current)
            sdk.sectionFilterCount = 16
            val filters = ReflectionHelpers.getField<Map<TsPid, List<Filter>>>(tuner, "sectionFilters")
            val sdt = filters.getValue(TsPid.SDT_BAT).single()
            deliver(tuner, sdt, if (highEit) SDT_MIDDLE else SDT_ALL)
            val (requested, lower) = if (highEit) TsPid.EIT to TsPid.M_EIT else TsPid(0x101) to TsPid.L_EIT
            check(requested !in filters)
            val evicted = Shadow.extract<NativeFilter>(filters.getValue(lower).single())
            val priorCount = sdk.filters.size
            val otherDemux = sdk.sectionFilterCount - filters.values.sumOf { it.size }
            var attempts = 0
            sdk.sectionFilterCapacityReached = {
                if (++attempts == 1 && !duringClose) check(scan.requestCancelScan())
                otherDemux + filters.values.sumOf { it.size } >= sdk.sectionFilterCount
            }
            if (duringClose) evicted.onClose = { check(scan.requestCancelScan()) }
            try {
                if (highEit) {
                    deliver(tuner, sdt, SDT_ALL_NEW_VERSION)
                } else {
                    deliver(tuner, filters.getValue(TsPid.PAT).single(), PAT_ONE)
                }
                check(attempts == 1 && requested !in filters && sdk.filters.size == priorCount)
                check(evicted.closes == if (duringClose && !highEit) 1 else 0)
            } finally {
                evicted.onClose = null
            }
        }
        check(sdk.fullClosed == 1 && sdk.filters.all { Shadow.extract<NativeFilter>(it).closes == 1 })
    }

    @Test
    fun setupCancellationSkipsRemainingFilterOpensAndUnstartedEviction() {
        for (cancelInRejectedOpen in listOf(false, true)) {
            withScanController(ScanPurpose.SETUP_SCAN) { tuner, engine, scan ->
                check(tuner.tuneForScan(terrestrial(), eitPfActualOnly = true) { engine.reset() }.success)
                val sdk = checkNotNull(NativeTuner.current)
                sdk.sectionFilterCount = 16
                val filters = ReflectionHelpers.getField<Map<TsPid, List<Filter>>>(tuner, "sectionFilters")
                deliver(tuner, filters.getValue(TsPid.SDT_BAT).single(), SDT_ALL)
                var count = 0
                val expected = if (cancelInRejectedOpen) 8 else 1
                sdk.sectionFilterCapacityReached = {
                    count++
                    if (count == expected) check(scan.requestCancelScan())
                    cancelInRejectedOpen && count == expected
                }
                deliver(tuner, filters.getValue(TsPid.PAT).single(), PAT_TEN)
                check(count == expected)
                check(TsPid.L_EIT in filters)
            }
        }
    }

    @Test
    fun scanRetriesOnlyDeniedPmtOnPatAfterOtherDemuxCloses() {
        withScanController(ScanPurpose.SETUP_SCAN) { tuner, engine, _ ->
            check(tuner.tuneForScan(terrestrial(), eitPfActualOnly = true) { engine.reset() }.success)
            val sdk = checkNotNull(NativeTuner.current)
            sdk.sectionFilterCount = 16
            val filters = ReflectionHelpers.getField<Map<TsPid, List<Filter>>>(tuner, "sectionFilters")
            var otherDemux = 9
            sdk.sectionFilterCapacityReached = {
                otherDemux + filters.values.sumOf { it.size } >= sdk.sectionFilterCount
            }
            val pat = filters.getValue(TsPid.PAT).single()
            deliver(tuner, pat, PAT_TWO)
            val first = filters.getValue(TsPid(0x101)).single()
            check(TsPid(0x102) !in filters)
            otherDemux = 0
            deliver(tuner, pat, PAT_TWO)
            check(filters.getValue(TsPid(0x101)).single() === first)
            check(TsPid(0x102) in filters)
        }
    }

    @Test
    fun satelliteScanRetriesOnlyDeniedPmtOnPatAfterOtherDemuxCloses() {
        withScanController(ScanPurpose.SETUP_SCAN) { tuner, engine, _ ->
            check(tuner.tuneForScan(satellite(), eitPfActualOnly = true) { engine.reset() }.success)
            val sdk = checkNotNull(NativeTuner.current)
            sdk.sectionFilterCount = 16
            val filters = ReflectionHelpers.getField<Map<TsPid, List<Filter>>>(tuner, "sectionFilters")
            var otherDemux = sdk.sectionFilterCount - filters.values.sumOf { it.size }
            var openAttempts = 0
            sdk.sectionFilterCapacityReached = {
                openAttempts++
                otherDemux + filters.values.sumOf { it.size } >= sdk.sectionFilterCount
            }
            val pat = filters.getValue(TsPid.PAT).single()
            deliver(tuner, pat, PAT_TWO)
            val first = filters.getValue(TsPid(0x101)).single()
            check(TsPid(0x102) !in filters && TsPid.EIT !in filters)
            val attemptsBeforeRecovery = openAttempts
            otherDemux = 0
            deliver(tuner, pat, PAT_TWO)
            check(openAttempts == attemptsBeforeRecovery + 1)
            check(filters.getValue(TsPid(0x101)).single() === first)
            val second = filters.getValue(TsPid(0x102)).single()
            val attemptsAfterRecovery = openAttempts
            deliver(tuner, pat, PAT_TWO)
            check(filters.getValue(TsPid(0x102)).single() === second)
            check(openAttempts == attemptsAfterRecovery)
        }
    }

    @Test
    fun satellitePmtStartFailureDoesNotRetryOnPat() {
        withScanController(ScanPurpose.SETUP_SCAN) { tuner, engine, _ ->
            check(tuner.tuneForScan(satellite(), eitPfActualOnly = true) { engine.reset() }.success)
            val filters = ReflectionHelpers.getField<Map<TsPid, List<Filter>>>(tuner, "sectionFilters")
            val pat = filters.getValue(TsPid.PAT).single()
            var starts = 0
            NativeFilter.onStart = {
                starts++
                error("PMTの開始失敗")
            }
            try {
                deliver(tuner, pat, PAT_ONE)
                check(starts == 1 && TsPid(0x101) !in filters)
                deliver(tuner, pat, PAT_ONE)
                check(starts == 1 && TsPid(0x101) !in filters)
            } finally {
                NativeFilter.onStart = null
            }
        }
    }

    @Test
    fun sharedLastSlotVisitsLowAndRestoresBothLayersAfterOtherDemuxCloses() {
        val target = ServiceKey(0x22, 0x11, 1)
        withScanController(ScanPurpose.BOOT_EPG_SYNC) { tuner, engine, _ ->
            check(tuner.tuneForScan(terrestrial(), epgTargets = setOf(target)) { engine.reset() }.success)
            val sdk = checkNotNull(NativeTuner.current)
            val filters = ReflectionHelpers.getField<Map<TsPid, List<Filter>>>(tuner, "sectionFilters")
            sdk.sectionFilterCount = 16
            var otherDemux = 8
            var denied = 0
            sdk.sectionFilterCapacityReached = {
                val full = otherDemux + filters.values.sumOf { it.size } >= sdk.sectionFilterCount
                if (full) denied++
                full
            }
            val pat = filters.getValue(TsPid.PAT).single()
            val sdt = filters.getValue(TsPid.SDT_BAT).single()
            deliver(tuner, pat, PAT_ONE)
            deliver(tuner, sdt, SDT_HIGH_AND_LOW)
            check(TsPid.EIT in filters && TsPid.L_EIT !in filters && TsPid(0x101) in filters)
            val deniedAtSdt = denied
            deliver(tuner, pat, PAT_ONE)
            check(deniedAtSdt > 0 && denied == deniedAtSdt)
            deliver(tuner, sdt, SDT_HIGH_AND_LOW)
            val low = filters.getValue(TsPid.L_EIT).single()
            check(TsPid.EIT !in filters)
            deliver(tuner, low, PF_SERVICE_ONE)
            otherDemux = 0
            deliver(tuner, sdt, SDT_HIGH_AND_LOW)
            check(filters.getValue(TsPid.L_EIT).single() === low)
            deliver(tuner, filters.getValue(TsPid.EIT).single(), PF_SERVICE_ONE)
            val sources = engine.serviceRegistrationSnapshot().eitInstances.filter { it.serviceKey == target }
            check(sources.map { it.pid }.toSet() == setOf(TsPid.EIT, TsPid.L_EIT))
        }
    }

    @Test
    fun scanKeepsNineProgramMapsAndReopensEitLayersWhenCapacityReturns() {
        withScanController(ScanPurpose.SETUP_SCAN) { tuner, engine, _ ->
            check(tuner.tuneForScan(terrestrial(), eitPfActualOnly = true) { engine.reset() }.success)
            val sdk = checkNotNull(NativeTuner.current)
            sdk.sectionFilterCount = 16

            fun filters(): Map<TsPid, List<Filter>> = ReflectionHelpers.getField(tuner, "sectionFilters")
            sdk.sectionFilterCapacityReached = { filters().values.sumOf { it.size } >= sdk.sectionFilterCount }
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
        }
    }

    @Test
    fun bootReceivesMiddleLayerAtFullCapacity() {
        val target = ServiceKey(0x22, 0x11, 1)
        withBootAtCapacity(setOf(target), declaredTargetCount = 1) { tuner, filters, engine ->
            deliver(tuner, filters.getValue(TsPid.SDT_BAT).single(), SDT_MIDDLE)
            check(TsPid.EIT !in filters && TsPid.L_EIT !in filters && TsPid.M_EIT in filters)
            check(filters.values.sumOf { it.size } == checkNotNull(NativeTuner.current).sectionFilterCount)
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
        val registered = targets + ServiceKey(0x22, 0x11, 3)
        withBootAtCapacity(registered, declaredTargetCount = targets.size) { tuner, filters, engine ->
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
            check(filters.values.sumOf { it.size } == checkNotNull(NativeTuner.current).sectionFilterCount)
        }
    }

    @Test
    fun oneSlotVisitsBothLayersOfOneServiceEvenWhenHighIsSilent() {
        val target = ServiceKey(0x22, 0x11, 1)
        for (receiveHigh in listOf(true, false)) {
            withBootAtCapacity(setOf(target), declaredTargetCount = 1) { tuner, filters, engine ->
                val sdt = filters.getValue(TsPid.SDT_BAT).single()
                deliver(tuner, sdt, SDT_HIGH_AND_LOW)
                val high = filters.getValue(TsPid.EIT).single()
                if (receiveHigh) deliver(tuner, high, PF_SERVICE_ONE)
                deliver(tuner, sdt, SDT_HIGH_AND_LOW)
                check(TsPid.EIT !in filters)
                deliver(tuner, filters.getValue(TsPid.L_EIT).single(), PF_SERVICE_ONE)
                val sources = engine.serviceRegistrationSnapshot().eitInstances.filter { it.serviceKey == target }
                val expected = if (receiveHigh) setOf(TsPid.EIT, TsPid.L_EIT) else setOf(TsPid.L_EIT)
                check(sources.map { it.pid }.toSet() == expected)
                deliver(tuner, sdt, SDT_HIGH_AND_LOW)
                check(TsPid.EIT in filters && TsPid.L_EIT !in filters)
            }
        }
    }

    @Test
    fun silentHighDoesNotPreventUpdatesToPreviouslyReceivedLow() {
        val target = ServiceKey(0x22, 0x11, 1)
        withBootAtCapacity(setOf(target), declaredTargetCount = 1) { tuner, filters, engine ->
            val sdt = filters.getValue(TsPid.SDT_BAT).single()
            deliver(tuner, sdt, SDT_HIGH_AND_LOW)
            deliver(tuner, sdt, SDT_HIGH_AND_LOW)
            deliver(tuner, filters.getValue(TsPid.L_EIT).single(), PF_SERVICE_ONE)
            repeat(4) {
                deliver(tuner, sdt, SDT_HIGH_AND_LOW)
                check(TsPid.EIT in filters && TsPid.L_EIT !in filters)
                deliver(tuner, sdt, SDT_HIGH_AND_LOW)
                deliver(tuner, filters.getValue(TsPid.L_EIT).single(), "4ef00f0001c3000000110022004e444c9f96")
            }
            val low = engine.serviceRegistrationSnapshot().eitInstances.single { it.pid == TsPid.L_EIT }
            check(low.version == 1)
        }
    }

    private fun withBootAtCapacity(
        targets: Set<ServiceKey>,
        declaredTargetCount: Int,
        block: (TunerController, Map<TsPid, List<Filter>>, AribSiEngine) -> Unit,
    ) {
        val context = RuntimeEnvironment.getApplication()
        AribSiEngine(context).use { engine ->
            ChannelScanController(context, "middle-layer", engine, ScanPurpose.BOOT_EPG_SYNC).use { scan ->
                val tuner = ReflectionHelpers.getField<TunerController>(scan, "tunerController")
                NativeTuner.successfulTunes = true
                try {
                    check(tuner.tuneForScan(terrestrial(), epgTargets = targets) { engine.reset() }.success)
                    val filters = ReflectionHelpers.getField<Map<TsPid, List<Filter>>>(tuner, "sectionFilters")
                    val sdk = checkNotNull(NativeTuner.current)
                    sdk.sectionFilterCount = filters.values.sumOf { it.size } + declaredTargetCount
                    sdk.sectionFilterCapacityReached = { filters.values.sumOf { it.size } >= sdk.sectionFilterCount }
                    deliver(tuner, filters.getValue(TsPid.PAT).single(), PAT_NINE)
                    block(tuner, filters, engine)
                } finally {
                    NativeTuner.successfulTunes = false
                }
            }
        }
    }

    companion object {
        private const val PAT_ONE = "00b00d0011c100000001e10141e0e401"
        private const val PAT_TEN =
            "00b0310011c100000001e1010002e1020003e1030004e1040005e1050006e106" +
                "0007e1070008e1080009e109000ae10afddb1f2c"
        private const val PAT_NINE =
            "00b02d0011c100000001e1010002e1020003e1030004e1040005e105" +
                "0006e1060007e1070008e1080009e109579f4b87"
        private const val PAT_TWO = "00b0110011c300000001e1010002e102831b8492"
        private const val SDT_TEN =
            "42f03e0011c100000022ff0001ff80000002ff80000003ff80000004ff800000" +
                "05ff80000006ff80000007ff80000008ff80000009ff8000000aff800059ae4775"
        private const val SDT_ALL_NEW_VERSION = "42f0110011c500000022ff0001ff8000389b6c72"
        private const val SDT_MIDDLE = "42f0110011c300000022ff0001e980003dab641a"
        private const val SDT_HIGH_AND_MIDDLE = "42f0160011c100000022ff0001f180000002e980008d188f01"
        private const val SDT_SCHEDULE_ONLY = "42f0110011c300000022ff0001fe8000252aebff"
        private const val SDT_NO_EIT = "42f0110011c500000022ff0001fc80003af299fb"
        private const val SCHEDULE_SERVICE_ONE = "50f00f0001c100000011002200501aa6c10c"
        private const val PF_SERVICE_TWO = "4ef00f0002c1000000110022004e21fc2bf3"
        private const val PF_SERVICE_ONE = "4ef00f0001c1000000110022004ea48cd6ed"
    }
}

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], shadows = [NativeTuner::class, NativeFilter::class, NativeTrm::class])
class OptionalEitFilterBudgetTest {
    @Test
    fun terrestrialLiveRecoversSameBasicEitAfterDenialOrEviction() {
        for (initialDenial in listOf(true, false)) {
            withScanController(ScanPurpose.BOOT_EPG_SYNC) { tuner, _, _ ->
                val initial = tuner.tuneForScan(terrestrial())
                check(initial.success)
                val channel =
                    checkNotNull(initial.channel).copy(
                        uri = Uri.parse("content://android.media.tv/channel/1"),
                        serviceKey = ServiceKey(0x22, 0x11, 1),
                    )
                val sdk = checkNotNull(NativeTuner.current)
                var capacity = if (initialDenial) 6 else 7
                sdk.sectionFilterCapacityReached = {
                    sdk.filters.count { Shadow.extract<NativeFilter>(it).closes == 0 } >= capacity
                }
                check(tuneResolved(tuner, channel).success)
                val filters = ReflectionHelpers.getField<Map<TsPid, List<Filter>>>(tuner, "sectionFilters")
                val sdt = filters.getValue(TsPid.SDT_BAT).single()
                // Hのみ宣言される局。基本送出種の変更による再試行ではない。
                deliver(tuner, sdt, SDT_HIGH)
                if (!initialDenial) {
                    val existing = filters.getValue(TsPid.EIT).single()
                    check(tuner.openProgramMapFilter(TsPid(0x101)).isOpen)
                    check(Shadow.extract<NativeFilter>(existing).closes == 1)
                }
                check(TsPid.EIT !in filters)
                deliver(tuner, sdt, SDT_HIGH)
                check(TsPid.EIT !in filters)
                capacity++
                deliver(tuner, sdt, SDT_HIGH)
                val recovered = filters.getValue(TsPid.EIT).single()
                deliver(tuner, sdt, SDT_HIGH)
                check(filters.getValue(TsPid.EIT).single() === recovered)
            }
        }
    }

    @Test
    fun terrestrialLiveDoesNotRetryDeniedNonbasicEitOnSdt() {
        withScanController(ScanPurpose.BOOT_EPG_SYNC) { tuner, _, _ ->
            val initial = tuner.tuneForScan(terrestrial())
            check(initial.success)
            val channel =
                checkNotNull(initial.channel).copy(
                    uri = Uri.parse("content://android.media.tv/channel/1"),
                    serviceKey = ServiceKey(0x22, 0x11, 1),
                )
            check(tuneResolved(tuner, channel).success)
            val sdk = checkNotNull(NativeTuner.current)
            val filters = ReflectionHelpers.getField<Map<TsPid, List<Filter>>>(tuner, "sectionFilters")
            val sdt = filters.getValue(TsPid.SDT_BAT).single()
            var attempts = 0
            sdk.sectionFilterCapacityReached = {
                attempts++
                filters.values.sumOf { it.size } >= 7
            }
            deliver(tuner, sdt, SDT_HIGH_AND_LOW)
            val basic = filters.getValue(TsPid.L_EIT).single()
            check(TsPid.EIT !in filters && attempts > 0)
            val before = attempts
            deliver(tuner, sdt, SDT_HIGH_AND_LOW)
            check(filters.getValue(TsPid.L_EIT).single() === basic && attempts == before)
        }
    }

    @Test
    fun terrestrialLiveRetriesDeniedMiddleAfterObsoleteHighReturns() {
        for (stopFails in listOf(false, true)) {
            withLiveEitLayers { tuner, filters ->
                val sdk = checkNotNull(NativeTuner.current)
                var attempts = 0
                sdk.sectionFilterCapacityReached = {
                    attempts++
                    filters.values.sumOf { it.size } >= 8
                }
                val sdt = filters.getValue(TsPid.SDT_BAT).single()
                deliver(tuner, sdt, SDT_ALL)
                val low = filters.getValue(TsPid.L_EIT).single()
                val high = Shadow.extract<NativeFilter>(filters.getValue(TsPid.EIT).single())
                check(TsPid.M_EIT !in filters)
                val before = attempts
                deliver(tuner, sdt, SDT_ALL)
                check(attempts == before)
                if (stopFails) high.stopResult = Tuner.RESULT_UNKNOWN_ERROR
                deliver(tuner, sdt, SDT_MIDDLE_AND_LOW)
                check(high.closes == 1 && TsPid.EIT !in filters)
                check(attempts == before + 1)
                val middle = filters.getValue(TsPid.M_EIT).single()
                deliver(tuner, sdt, SDT_MIDDLE_AND_LOW)
                check(attempts == before + 1 && filters.getValue(TsPid.M_EIT).single() === middle)
                check(filters.getValue(TsPid.L_EIT).single() === low)
            }
        }
    }

    @Test
    fun terrestrialLiveDoesNotRetryMiddleUntilObsoleteHighCloseSucceeds() {
        withLiveEitLayers { tuner, filters ->
            val sdk = checkNotNull(NativeTuner.current)
            var attempts = 0
            sdk.sectionFilterCapacityReached = {
                attempts++
                filters.values.sumOf { it.size } >= 8
            }
            val sdt = filters.getValue(TsPid.SDT_BAT).single()
            deliver(tuner, sdt, SDT_ALL)
            val high = Shadow.extract<NativeFilter>(filters.getValue(TsPid.EIT).single())
            val before = attempts
            check(TsPid.M_EIT !in filters)
            high.rejectClose = true
            try {
                deliver(tuner, sdt, SDT_MIDDLE_AND_LOW)
                check(high.closes == 1 && attempts == before && TsPid.M_EIT !in filters)
            } finally {
                high.rejectClose = false
            }
            deliver(tuner, sdt, SDT_MIDDLE_AND_LOW)
            check(high.closes == 2 && attempts == before + 1 && TsPid.M_EIT in filters)
        }
    }

    @Test
    fun terrestrialLiveDoesNotRetryMiddleStartFailureAfterObsoleteHighReturns() {
        withLiveEitLayers { tuner, filters ->
            var starts = 0
            NativeFilter.onStart = { filter ->
                val config = Shadow.extract<NativeFilter>(filter).configuration as TsFilterConfiguration
                if (config.tpid == TsPid.M_EIT.value) {
                    starts++
                    error("M-EIT開始失敗")
                }
            }
            try {
                val sdt = filters.getValue(TsPid.SDT_BAT).single()
                deliver(tuner, sdt, SDT_ALL)
                check(starts == 1 && TsPid.M_EIT !in filters)
                val high = Shadow.extract<NativeFilter>(filters.getValue(TsPid.EIT).single())
                deliver(tuner, sdt, SDT_MIDDLE_AND_LOW)
                check(high.closes == 1 && starts == 1 && TsPid.M_EIT !in filters)
            } finally {
                NativeFilter.onStart = null
            }
        }
    }

    private fun withLiveEitLayers(block: (TunerController, Map<TsPid, List<Filter>>) -> Unit) {
        withScanController(ScanPurpose.BOOT_EPG_SYNC) { tuner, _, _ ->
            val initial = tuner.tuneForScan(terrestrial())
            check(initial.success)
            val channel =
                checkNotNull(initial.channel).copy(
                    uri = Uri.parse("content://android.media.tv/channel/1"),
                    serviceKey = ServiceKey(0x22, 0x11, 1),
                )
            check(tuneResolved(tuner, channel).success)
            block(tuner, ReflectionHelpers.getField(tuner, "sectionFilters"))
        }
    }

    @Test
    fun satelliteOptionalEitStartFailureDoesNotRetryOnSdt() {
        withScanController(ScanPurpose.SETUP_SCAN) { tuner, engine, _ ->
            var starts = 0
            NativeFilter.onStart = {
                if (++starts == 7) error("EITの開始失敗")
            }
            try {
                check(tuner.tuneForScan(satellite(), eitPfActualOnly = true) { engine.reset() }.success)
                val filters = ReflectionHelpers.getField<Map<TsPid, List<Filter>>>(tuner, "sectionFilters")
                check(starts == 7 && TsPid.EIT !in filters)
                deliver(tuner, filters.getValue(TsPid.SDT_BAT).single(), SDT_ALL)
                check(starts == 7 && TsPid.EIT !in filters)
            } finally {
                NativeFilter.onStart = null
            }
        }
    }

    @Test
    fun satelliteMandatoryFiltersYieldOnlyOptionalEit() {
        for (forLive in listOf(true, false)) {
            for (eitOptional in listOf(true, false)) {
                if (forLive && !eitOptional) continue
                verifySatelliteMandatoryFilterPriority(forLive, eitOptional)
            }
        }
    }

    private fun verifySatelliteMandatoryFilterPriority(
        forLive: Boolean,
        eitOptional: Boolean,
    ) {
        withScanController(ScanPurpose.BOOT_EPG_SYNC) { tuner, _, _ ->
            val initial = tuner.tuneForScan(satellite(), eitPfActualOnly = eitOptional && !forLive)
            check(initial.success)
            if (forLive) {
                val channel =
                    checkNotNull(initial.channel).copy(uri = Uri.parse("content://android.media.tv/channel/1"))
                check(tuneResolved(tuner, channel).success)
            }
            val sdk = checkNotNull(NativeTuner.current)
            val filters = ReflectionHelpers.getField<Map<TsPid, List<Filter>>>(tuner, "sectionFilters")
            val sdt = filters.getValue(TsPid.SDT_BAT).single()
            var capacity = filters.values.sumOf { it.size }
            sdk.sectionFilterCapacityReached = { filters.values.sumOf { it.size } >= capacity }
            val mandatory = listOf(tuner::openProgramMapFilter, tuner::openEcmFilter, tuner::openEmmFilter)
            for ((index, open) in mandatory.withIndex()) {
                val pid = TsPid(0x101 + index)
                val original = filters.getValue(TsPid.EIT).single()
                check(open(pid).isOpen == eitOptional)
                if (eitOptional) {
                    check(Shadow.extract<NativeFilter>(original).closes == 1 && TsPid.EIT !in filters)
                    deliver(tuner, sdt, SDT_ALL)
                    check(TsPid.EIT !in filters)
                    capacity++
                    deliver(tuner, sdt, SDT_ALL)
                    val recovered = filters.getValue(TsPid.EIT).single()
                    deliver(tuner, sdt, SDT_ALL)
                    check(filters.getValue(TsPid.EIT).single() === recovered)
                } else {
                    check(filters.getValue(TsPid.EIT).single() === original)
                }
            }
        }
    }
}

private fun tuneResolved(
    tuner: TunerController,
    channel: TunerController.ResolvedChannel,
): TunerController.TuneOutcome {
    // Providerから復元済みの局を、実SDKの選局・初期Filter生成・rollbackへ渡す。
    val tune = TunerController::class.java.declaredMethods.single { it.name == "tuneResolvedChannel" }
    tune.isAccessible = true
    val owner = ReflectionHelpers.getField<ControllerSerialExecutor>(tuner, "sectionExecutor")
    return owner
        .submitControl { tune.invoke(tuner, channel, false, null) as TunerController.TuneOutcome }
        .get(5, TimeUnit.SECONDS)
}

private fun withScanController(
    purpose: ScanPurpose,
    block: (TunerController, AribSiEngine, ChannelScanController) -> Unit,
) {
    val context = RuntimeEnvironment.getApplication()
    AribSiEngine(context).use { engine ->
        ChannelScanController(context, "filter-budget", engine, purpose).use { scan ->
            NativeTuner.successfulTunes = true
            try {
                block(ReflectionHelpers.getField(scan, "tunerController"), engine, scan)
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

private const val SDT_HIGH = "42f0110011c100000022ff0001f38000dacd8337"
private const val SDT_HIGH_AND_LOW = "42f0110011c100000022ff0001f58000de1e6825"
private const val SDT_ALL = "42f0110011c100000022ff0001ff8000d36a5513"

private const val SDT_MIDDLE_AND_LOW = "42f0110011c300000022ff0001ed80003ac9d606"
