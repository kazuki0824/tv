// TunerController公開選局入口を通す。Frameworkのnative/TRM接続だけをShadowで代替する。
@file:Suppress("MagicNumber", "MaxLineLength")

package com.maleicacid.tvinput.tis

import android.content.Context
import android.media.tv.tuner.DemuxCapabilities
import android.media.tv.tuner.Tuner
import android.media.tv.tuner.TunerUtils
import android.media.tv.tuner.filter.Filter
import android.media.tv.tuner.filter.FilterCallback
import android.media.tv.tuner.filter.FilterConfiguration
import android.media.tv.tuner.filter.FilterEvent
import android.media.tv.tuner.filter.SectionEvent
import android.media.tv.tuner.frontend.FrontendInfo
import android.media.tv.tuner.frontend.FrontendSettings
import android.media.tv.tuner.frontend.ScanCallback
import android.media.tv.tunerresourcemanager.ITunerResourceManager
import android.media.tv.tunerresourcemanager.TunerResourceManager
import android.net.Uri
import android.widget.TextView
import com.maleicacid.tvinput.aribsi.AribElementaryStream
import com.maleicacid.tvinput.aribsi.AribSiEngine
import com.maleicacid.tvinput.aribsi.NativeAribCaptionFactParser
import com.maleicacid.tvinput.aribsi.SectionIngestController
import com.maleicacid.tvinput.aribsi.SectionTransportLossSnapshot
import com.maleicacid.tvinput.aribsi.ServiceRegistrationSnapshot
import com.maleicacid.tvinput.aribsi.SiDiscoveryProfile
import com.maleicacid.tvinput.aribsi.SiIngestResult
import com.maleicacid.tvinput.aribsi.SiStatus
import com.maleicacid.tvinput.aribsi.WellKnownSectionPid
import com.maleicacid.tvinput.common.FrequencyHz
import com.maleicacid.tvinput.common.LogTags
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.common.TsPid
import com.maleicacid.tvinput.db.ChannelRecord
import com.maleicacid.tvinput.tis.TunerController.SectionFilterHandle
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import org.robolectric.annotation.Implementation
import org.robolectric.annotation.Implements
import org.robolectric.annotation.RealObject
import org.robolectric.shadow.api.Shadow
import org.robolectric.shadows.ShadowLog
import org.robolectric.util.ReflectionHelpers
import org.robolectric.util.ReflectionHelpers.ClassParameter
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executor
import java.util.concurrent.ExecutorService
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference
import java.util.concurrent.locks.ReentrantLock

@RunWith(RobolectricTestRunner::class)
@Config(
    sdk = [35],
    instrumentedPackages = ["com.maleicacid.tvinput.aribsi"],
    shadows = [
        TunerFrontendLeaseTransitionTest.NativeTuner::class,
        TunerFrontendLeaseTransitionTest.NativeFilter::class,
        TunerFrontendLeaseTransitionTest.NativeTrm::class,
        TunerFrontendLeaseTransitionTest.SiEngineBoundary::class,
    ],
)
class TunerFrontendLeaseTransitionTest {
    @Test
    fun actualDeliveryLossDuringFilterStartupIsReportedForTheAcceptedTune() =
        assertActualDeliveryLossDuringFilterStartup(controller(), satellite(), terrestrial())

    @Test
    fun captionManagementAloneDeterminesAdvertisedLanguages() {
        val controller = controller()
        try {
            val caption = AribElementaryStream(TsPid(0x130), 6, null, null, null, isCaption = true)
            val superimpose = caption.copy(elementaryPid = TsPid(0x138), isCaption = false, isSuperimpose = true)
            val streams = listOf(caption, superimpose)
            check(controller.tracksFor(streams).isEmpty())
            check(controller.superimposeTrackFor(streams) == null)
            val pending = controller.selectAvStreams(ServiceKey(4, 1, 1), null, streams)
            check(pending.subtitle == caption)

            val tuner = Tuner(RuntimeEnvironment.getApplication(), null, 0)
            ReflectionHelpers.setField(controller, "tuner", tuner)
            ReflectionHelpers.setField(controller, "tuneAccepted", true)
            val pipeline = ReflectionHelpers.getField<PlaybackPipeline>(controller, "playbackPipeline")
            val owner = ReflectionHelpers.getField<LifecycleSerialExecutor>(pipeline, "executor")
            val openPesFilter =
                PlaybackPipeline::class.java.declaredMethods
                    .single { it.name.startsWith("createAndStartCaptionPesFilter-") }
                    .apply { isAccessible = true }
            owner.callControl(5_000L) {
                check(openPesFilter.invoke(pipeline, tuner, caption, false) is Filter)
                check(openPesFilter.invoke(pipeline, tuner, superimpose, true) is Filter)
            }
            check(controller.tracksFor(streams).isEmpty() && controller.superimposeTrackFor(streams) == null)

            val captionInput = captionInputsOf(controller).getValue(caption.elementaryPid)
            val superimposeInput = captionInputsOf(controller).getValue(superimpose.elementaryPid)

            fun language(tag: Int) = NativeAribCaptionFactParser.Language(tag, "jpn", 0, true, null, 0, 0, 0)
            captionInput.languages = listOf(language(0), language(1))
            superimposeInput.languages = listOf(language(0), language(1))
            val tracks = controller.tracksFor(streams)
            check(tracks.map { it.captionLanguageId } == listOf(1, 2))
            for (track in tracks) {
                check(
                    controller.selectAvStreams(pending.serviceKey, null, streams, preferredSubtitleIntent = track.subtitleIntent()) ==
                        pending,
                )
                check(AribCaptionController.shouldDrawCaption(true, track.id, TunerSelectionPolicy.subtitleSourceId(caption)))
            }
            check(controller.superimposeTrackFor(streams)?.captionLanguageId == 1)
            captionInput.languages = emptyList()
            superimposeInput.languages = emptyList()
            check(controller.tracksFor(streams).isEmpty() && controller.superimposeTrackFor(streams) == null)
            ReflectionHelpers.callInstanceMethod<Unit>(controller, "invalidateTuneOnController")
            check(!captionInput.isCurrent && !superimposeInput.isCurrent)
            owner.callControl(5_000L) {
                val filterBefore = ReflectionHelpers.getField<Any?>(pipeline, "subtitleFilter")
                val failure = checkNotNull(openPesFilter.invoke(pipeline, tuner, caption, false))
                val error = ReflectionHelpers.getField<Throwable>(failure, "exception")
                check(error is IllegalStateException && error.message.orEmpty().contains("確定PMTにない字幕入力"))
                check(ReflectionHelpers.getField<Any?>(pipeline, "subtitleFilter") === filterBefore)
            }
            check(captionInputsOf(controller).isEmpty())
        } finally {
            controller.release()
        }
    }

    @Test
    fun broadcastClockGenerationExhaustionRemainsIrreversiblyFenced() {
        val controller = controller()
        try {
            ReflectionHelpers.setField(
                controller,
                "latestBroadcastClockAuthority",
                AribBroadcastClock.AuthoritySample(
                    tableId = AribBroadcastClock.TABLE_ID_TDT,
                    mjd = 60_000,
                    millisOfDay = 0L,
                    receivedNanoTime = 0L,
                    generation = Long.MAX_VALUE,
                ),
            )
            ReflectionHelpers.setField(controller, "broadcastClockGenerationExhausted", false)
            ReflectionHelpers.setField(controller, "onBroadcastClockUpdatedCallback", {})
            val method =
                TunerController::class.java
                    .getDeclaredMethod("updateBroadcastClockAuthority", AribBroadcastClock.SourceSample::class.java)
                    .apply { isAccessible = true }
            method.invoke(
                controller,
                AribBroadcastClock.SourceSample(
                    tableId = AribBroadcastClock.TABLE_ID_TDT,
                    mjd = 60_000,
                    millisOfDay = 60_000L,
                    receivedNanoTime = 1_000_000L,
                ),
            )
            check(ReflectionHelpers.getField<Boolean>(controller, "broadcastClockGenerationExhausted"))
            check(ReflectionHelpers.getField<Any?>(controller, "latestBroadcastClockAuthority") == null)
            method.invoke(
                controller,
                AribBroadcastClock.SourceSample(
                    tableId = AribBroadcastClock.TABLE_ID_TDT,
                    mjd = 60_000,
                    millisOfDay = 61_000L,
                    receivedNanoTime = 2_000_000L,
                ),
            )
            check(ReflectionHelpers.getField<Any?>(controller, "latestBroadcastClockAuthority") == null)
        } finally {
            controller.release()
        }
    }

    @Test
    fun firstTypeChangeCloseFailureDoesNotResetSi() {
        val controller = controller()
        try {
            controller.tuneForScan(satellite())
            checkNotNull(NativeTuner.current).failNextFullClose = true
            var resets = 0
            val outcome = controller.tuneForScan(terrestrial(), afterOldSectionFiltersClosed = { resets++ })
            check(!outcome.success)
            check(resets == 0)
        } finally {
            runCatching { controller.release() }
        }
    }

    @Test
    fun oldSdkRunnableCannotResolveTheReplacementListener() {
        val controller = controller()
        try {
            controller.setOnTuneEventCallback { _, _ -> }
            val tuner = ReflectionHelpers.getField<Tuner>(controller, "tuner")
            val executor = ReflectionHelpers.getField<ControllerSerialExecutor>(controller, "sectionExecutor")
            val received = AtomicInteger()
            executor
                .submitControl {
                    ReflectionHelpers.setField(controller, "tuneGeneration", 1L)
                    check(
                        ReflectionHelpers.callInstanceMethod<Boolean>(
                            controller,
                            "armTuneEventListener",
                            ReflectionHelpers.ClassParameter.from(Tuner::class.java, tuner),
                            ReflectionHelpers.ClassParameter.from(Long::class.javaPrimitiveType, 1L),
                        ),
                    )
                    // 実SDKが生成するRunnableをqueueへ積み、その実行前にlistenerを交換する。
                    ReflectionHelpers.callInstanceMethod<Unit>(
                        tuner,
                        "onFrontendEvent",
                        ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, 0),
                    )
                    ReflectionHelpers.setField(controller, "tuneGeneration", 2L)
                    tuner.setOnTuneEventListener(Executor { it.run() }) { received.incrementAndGet() }
                }.get(1, TimeUnit.SECONDS)
            executor.submitControl { }.get(1, TimeUnit.SECONDS)
            check(received.get() == 0)
            ReflectionHelpers.callInstanceMethod<Unit>(
                tuner,
                "onFrontendEvent",
                ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, 0),
            )
            check(received.get() == 1)
        } finally {
            controller.release()
        }
    }

    @Test
    fun tuneReusesSameTypeAndReturnsSatelliteLeaseBeforeTerrestrialRequest() {
        val controller = controller()
        val sdk = checkNotNull(NativeTuner.current)
        try {
            check(!controller.tuneForScan(terrestrial()).success)
            check(!controller.tuneForScan(terrestrial()).success)
            check(sdk.fullClosed == 0)
            check(!controller.tuneForScan(satellite()).success)
            check(sdk.fullClosed == 1)
            val satelliteSdk = checkNotNull(NativeTuner.current)
            check(satelliteSdk !== sdk)
            check(!controller.tuneForScan(terrestrial()).success)
            check(satelliteSdk.fullClosed == 1)
            check(
                NativeTuner.instances.flatMap { it.requested } ==
                    listOf(
                        FrontendSettings.TYPE_ISDBT,
                        FrontendSettings.TYPE_ISDBT,
                        FrontendSettings.TYPE_ISDBS,
                        FrontendSettings.TYPE_ISDBT,
                    ),
            )
        } finally {
            controller.release()
        }
    }

    @Test
    fun directSatelliteScanAlsoTracksFrontendForNextTerrestrialTune() {
        val controller = controller()
        val sdk = checkNotNull(NativeTuner.current)
        try {
            val result = controller.discoverIsdbsStreamIds(JapanIsdbScanPlan.isdbsBsBands().first())
            check(!result.success)
            check(sdk.scanned == listOf(FrontendSettings.TYPE_ISDBS))
            check(!controller.tuneForScan(terrestrial()).success)
            check(sdk.fullClosed == 1)
            check(NativeTuner.instances.flatMap { it.requested } == listOf(FrontendSettings.TYPE_ISDBT))
        } finally {
            controller.release()
        }
    }

    @Test
    fun clearingTuneListenerPreservesFrameworkSdkCleanup() {
        val controller = controller()
        val sdk = checkNotNull(NativeTuner.current)
        try {
            val tuner = ReflectionHelpers.getField<Tuner>(controller, "tuner")
            tuner.setOnTuneEventListener(Executor { task -> task.run() }) { }
            check(ReflectionHelpers.getField<Any?>(tuner, "mOnTuneEventListener") != null)
            check(ReflectionHelpers.getField<Any?>(tuner, "mOnTuneEventExecutor") != null)

            val before = sdk.clearTuneListenerCalls
            check(!controller.tuneForScan(terrestrial()).success)
            check(sdk.clearTuneListenerCalls > before)
            check(ReflectionHelpers.getField<Any?>(tuner, "mOnTuneEventListener") == null)
            check(ReflectionHelpers.getField<Any?>(tuner, "mOnTuneEventExecutor") == null)
        } finally {
            controller.release()
        }
    }

    @Test
    fun failedCloseRejectsInvalidLiveChannelWithoutUsingOldSdk() {
        val controller = controller()
        val sdk = checkNotNull(NativeTuner.current)
        try {
            check(!controller.tuneForScan(satellite()).success)
            sdk.failNextFullClose = true
            check(!controller.tuneForScan(terrestrial()).success)
            val beforeClose = sdk.closeCalls
            val beforeClear = sdk.clearTuneListenerCalls
            var resets = 0
            val result = controller.tuneForLive(Uri.parse("content://android.media.tv/channel/999999")) { resets++ }
            check(resets == 0)
            check(!result.success && result.resultCode == Tuner.RESULT_UNKNOWN_ERROR)
            check(result.message.contains("資源解放未確定"))
            check(sdk.closeCalls == beforeClose && sdk.clearTuneListenerCalls == beforeClear)
            check(sdk.requested == listOf(FrontendSettings.TYPE_ISDBS))
            check(NativeTuner.instances.size == 1)
        } finally {
            runCatching { controller.release() }
        }
    }

    @Test
    fun failedTunerClosePreventsSatelliteDiscoveryAndReturnsFailure() {
        val controller = controller()
        val sdk = checkNotNull(NativeTuner.current)
        try {
            check(!controller.tuneForScan(terrestrial()).success)
            sdk.failNextFullClose = true
            val outcome = controller.discoverIsdbsStreamIds(JapanIsdbScanPlan.isdbsBsBands().first())
            check(!outcome.success && outcome.resultCode == Tuner.RESULT_UNKNOWN_ERROR)
            check(outcome.message.contains("frontend解放"))
            check(sdk.scanned.isEmpty())
            check(sdk.requested == listOf(FrontendSettings.TYPE_ISDBT))
            check(sdk.oneShotClosed && sdk.closeCalls == 1)
            val retry = controller.discoverIsdbsStreamIds(JapanIsdbScanPlan.isdbsBsBands().first())
            check(!retry.success && retry.resultCode == Tuner.RESULT_UNKNOWN_ERROR)
            check(sdk.closeCalls == 1 && sdk.scanned.isEmpty())
        } finally {
            runCatching { controller.release() }
        }
    }

    @Test
    fun sectionOverflowCountsOnlyCurrentSdkFilterAndTuneGeneration() {
        val controller = controller()
        val engine = AribSiEngine(RuntimeEnvironment.getApplication())
        val ingest = SectionIngestController(engine)
        controller.setSectionIngestController(ingest)
        NativeTuner.successfulTunes = true
        try {
            check(controller.tuneForScan(terrestrial()).success)
            val sdk = checkNotNull(NativeTuner.current)
            val pat = sdk.filters.first()
            val other = sdk.filters.first { it !== pat }
            val callback = sdk.filterCallbacks.getValue(pat)
            callback.onFilterStatusChanged(pat, Filter.STATUS_DATA_READY)
            callback.onFilterStatusChanged(pat, Filter.STATUS_HIGH_WATER)
            controller.currentGeneration()
            check(ingest.filterOverflowCount == 0)

            // 同世代でも別Filterの実体を渡したstatusは計上しない。
            callback.onFilterStatusChanged(other, Filter.STATUS_OVERFLOW)
            controller.currentGeneration()
            check(ingest.filterOverflowCount == 0)

            callback.onFilterStatusChanged(pat, Filter.STATUS_OVERFLOW)
            callback.onFilterStatusChanged(pat, Filter.STATUS_OVERFLOW or Filter.STATUS_DATA_READY)
            controller.currentGeneration()
            check(ingest.filterOverflowCount == 2)
            check("filterOverflow=2" in ingest.diagnosticSummary())
            check(ingest.inputDeliveryLossCount == 0)

            // 同世代のclose後に遅延したcallbackも失効させる。
            controller.closeSectionFilter(WellKnownSectionPid.PAT)
            callback.onFilterStatusChanged(pat, Filter.STATUS_OVERFLOW)
            controller.currentGeneration()
            check(ingest.filterOverflowCount == 2)

            val priorCount = sdk.filters.size
            check(controller.tuneForScan(terrestrial()).success)
            callback.onFilterStatusChanged(pat, Filter.STATUS_OVERFLOW)
            val nextPat = sdk.filters[priorCount]
            sdk.filterCallbacks.getValue(nextPat).onFilterStatusChanged(nextPat, Filter.STATUS_OVERFLOW)
            controller.currentGeneration()
            check(ingest.filterOverflowCount == 3)
        } finally {
            controller.release()
            engine.close()
        }
    }

    @Test
    fun oldSectionCallbacksCannotPolluteNewCandidateBetweenParserResetAndRetune() {
        val controller = controller()
        val engine = AribSiEngine(RuntimeEnvironment.getApplication())
        val ingest = SectionIngestController(engine)
        controller.setSectionIngestController(ingest)
        NativeTuner.successfulTunes = true
        try {
            check(controller.tuneForScan(terrestrial()).success)
            val sdk = checkNotNull(NativeTuner.current)
            val stalePat = sdk.filters.first()
            val staleCallback = sdk.filterCallbacks.getValue(stalePat)
            var candidateBaseline: SectionTransportLossSnapshot? = null
            val retune =
                controller.tuneForScan(terrestrial()) {
                    // resetは旧Filterの解放後、新Filterの生成前に実行する。
                    check(Shadow.extract<NativeFilter>(stalePat).closes == 1)
                    check(sdk.filters.all { Shadow.extract<NativeFilter>(it).closes == 1 })
                    ingest.resetForTune()
                    candidateBaseline = ingest.transportLossSnapshot()
                    // parser resetと次tuneの間に入った旧世代callbackを再現する。
                    staleCallback.onFilterStatusChanged(stalePat, Filter.STATUS_OVERFLOW)
                    deliverSection(stalePat)
                }
            check(retune.success)
            controller.currentGeneration()
            check(ingest.transportLossSnapshot() == candidateBaseline)
            check(ingest.diagnostics().isEmpty())
            // 新Filter受付はsuccessfulRetunesOpenFreshFiltersAndDeliverSectionsで検証する。
            // この試験は旧Filterのcallbackが候補baselineを汚染しない境界だけを検証する。
        } finally {
            controller.release()
            engine.close()
        }
    }

    @Test
    fun rejectedSectionReadCountsCurrentFilterButNotClosedFilterOfSameGeneration() {
        val controller = controller()
        val engine = AribSiEngine(RuntimeEnvironment.getApplication())
        val ingest = SectionIngestController(engine)
        controller.setSectionIngestController(ingest)
        NativeTuner.successfulTunes = true
        try {
            check(controller.tuneForScan(terrestrial()).success)
            val sdk = checkNotNull(NativeTuner.current)
            val oldPat = sdk.filters.first()
            val owner = ReflectionHelpers.getField<ControllerSerialExecutor>(controller, "sectionExecutor")
            val slotsField = PrioritySerialExecutor::class.java.getDeclaredField("pendingDataSlots")
            slotsField.isAccessible = true
            val slots = slotsField.get(owner) as java.util.concurrent.Semaphore
            val permits = slots.availablePermits()
            check(permits > 0 && slots.tryAcquire(permits))
            try {
                val deliver =
                    TunerController::class.java.declaredMethods.single { it.name.startsWith("deliverSectionRead") }
                deliver.isAccessible = true
                val handles =
                    ReflectionHelpers.getField<Map<TsPid, SectionFilterHandle>>(controller, "sectionFilterHandles")
                val oldHandle = handles.getValue(WellKnownSectionPid.PAT)
                val section = byteArrayOf(0x00, 0x00, 0x00)
                controller.closeSectionFilter(WellKnownSectionPid.PAT)
                deliver.invoke(controller, oldPat, section, section.size, oldHandle)
                controller.currentGeneration()
                check(ingest.inputDeliveryLossCount == 0)

                val nextPat = sdk.filters.first { it !== oldPat && sdk.filterCallbacks.containsKey(it) }
                // 現行PATが必要なので、closeされたPIDを同じgenerationで再登録する。
                val newPat = controller.openSectionFilter(WellKnownSectionPid.PAT)
                check(newPat.isOpen)
                val activePat = sdk.filters.last()
                check(activePat !== oldPat && activePat !== nextPat)
                deliver.invoke(controller, activePat, section, section.size, newPat)
                controller.currentGeneration()
                check(ingest.inputDeliveryLossCount == 1)
            } finally {
                slots.release(permits)
            }
        } finally {
            controller.release()
            engine.close()
        }
    }

    @Test
    fun sameGenerationClosedEcmCannotTakeLastSharedAdmissionSlot() = verifySameGenerationClosedEcmAdmission(controller())

    @Test
    fun closingAllFiltersRetiresLaterSourcesBeforeFirstSdkStop() = assertClosingAllFiltersRetiresLaterSources(controller())

    @Test
    fun successfulRetunesOpenFreshFiltersAndDeliverSections() {
        val controller = controller()
        val received = LinkedBlockingQueue<TsPid>()
        val engine = AribSiEngine(RuntimeEnvironment.getApplication())
        val ingest = SectionIngestController(engine)
        controller.setSectionIngestController(ingest)
        NativeTuner.successfulTunes = true
        controller.setOnSectionIngestedCallback { pid, _, _ -> if (pid != null) received.offer(pid) }
        try {
            var previous: Filter? = null
            var receivedCount = 0

            fun select(candidate: ScanCandidate): NativeTuner {
                check(controller.tuneForScan(candidate).success)
                val sdk = checkNotNull(NativeTuner.current)
                // 旧generationのFilter callbackは実Filter identity照合で棄却される。
                previous?.let { stale ->
                    check(Shadow.extract<NativeFilter>(stale).closes == 1)
                    deliverSection(stale)
                    check(received.poll(100, TimeUnit.MILLISECONDS) == null)
                }
                val filter = sdk.filters.first { Shadow.extract<NativeFilter>(it).closes == 0 }
                deliverSection(filter)
                check(received.poll(5, TimeUnit.SECONDS) == WellKnownSectionPid.PAT)
                receivedCount++
                check(ingest.diagnostics().single { it.pid == WellKnownSectionPid.PAT }.acceptedCount == receivedCount)
                previous = filter
                return sdk
            }

            val first = select(terrestrial())
            check(select(terrestrial()) === first)
            check(first.fullClosed == 0)
            val second = select(satellite())
            check(second !== first && first.fullClosed == 1)
            check(first.filters.all { Shadow.extract<NativeFilter>(it).closes == 1 })
            val third = select(terrestrial())
            check(third !== second && second.fullClosed == 1)
            check(NativeTuner.instances.size == 3)
            check(
                NativeTuner.instances.flatMap { it.requested } ==
                    listOf(
                        FrontendSettings.TYPE_ISDBT,
                        FrontendSettings.TYPE_ISDBT,
                        FrontendSettings.TYPE_ISDBS,
                        FrontendSettings.TYPE_ISDBT,
                    ),
            )
        } finally {
            controller.release()
        }
    }

    @Test
    fun bsSourceReselectionDisposesExistingDemuxEvenForSameFrontendType() {
        val controller = controller()
        NativeTuner.successfulTunes = true
        try {
            check(controller.tuneForScan(satellite()).success)
            val oldSdk = checkNotNull(NativeTuner.current)
            check(oldSdk.filters.isNotEmpty())
            val selected = checkNotNull(controller.prepareBsCandidateSource())
            check(selected.success)
            check(oldSdk.fullClosed == 1)
            check(oldSdk.closed == 1)
            check(oldSdk.filters.all { Shadow.extract<NativeFilter>(it).closes == 1 })
            val newSdk = checkNotNull(NativeTuner.current)
            check(newSdk !== oldSdk)
            check(newSdk.applied == listOf(FrontendSettings.TYPE_ISDBS))
            check(controller.tuneForScan(satellite()).success)
            check(newSdk.filters.isNotEmpty())
        } finally {
            controller.release()
        }
    }

    @Test
    fun successfulCloseFollowedByFailedConstructionRetriesOnNextTune() {
        val controller = controller()
        val oldSdk = checkNotNull(NativeTuner.current)
        try {
            check(!controller.tuneForScan(satellite()).success)
            NativeTuner.failNextConstruction = true
            val failed = controller.tuneForScan(terrestrial())
            check(!failed.success && failed.resultCode == Tuner.RESULT_UNKNOWN_ERROR)
            check(oldSdk.fullClosed == 1)
            check(oldSdk.requested == listOf(FrontendSettings.TYPE_ISDBS))
            check(NativeTuner.instances.size == 1)
            val retry = controller.tuneForScan(terrestrial())
            check(!retry.success && retry.resultCode == Tuner.RESULT_UNAVAILABLE)
            check(NativeTuner.instances.size == 2)
            val newSdk = checkNotNull(NativeTuner.current)
            check(newSdk !== oldSdk)
            check(newSdk.requested == listOf(FrontendSettings.TYPE_ISDBT))
        } finally {
            controller.release()
        }
    }

    @Test
    fun sameGenerationReplacedSdtFilterCannotConsumeFirstActualDrop() =
        assertReplacedSdtFilterDoesNotConsumeFirstActualDrop(controller(), terrestrial())

    @Test
    fun sameGenerationReplacedSdtFilterCannotIncrementReadDiagnostic() {
        val controller = controller()
        val engine = AribSiEngine(RuntimeEnvironment.getApplication())
        val ingest = SectionIngestController(engine)
        controller.setSectionIngestController(ingest)
        NativeTuner.successfulTunes = true
        val executor = ReflectionHelpers.getField<ControllerSerialExecutor>(controller, "sectionExecutor")
        try {
            check(controller.tuneForScan(terrestrial()).success)
            val generation = ReflectionHelpers.getField<Long>(controller, "tuneGeneration")
            val pid = WellKnownSectionPid.SDT_BAT
            // 既存の公開入口で同じ選局世代のSDTだけを閉鎖・再生成する。
            val filters = ReflectionHelpers.getField<Map<TsPid, List<Filter>>>(controller, "sectionFilters")
            val handles =
                ReflectionHelpers.getField<Map<TsPid, SectionFilterHandle>>(controller, "sectionFilterHandles")
            val staleHandle = handles.getValue(pid)
            val stale = filters.getValue(pid).single()
            controller.closeSectionFilter(pid)
            check(controller.openSectionFilter(pid).isOpen)
            val current = filters.getValue(pid).single()
            check(current !== stale)
            check(ReflectionHelpers.getField<Long>(controller, "tuneGeneration") == generation)

            fun awaitRead() {
                // 同じ優先度の後続処理を待ち、別の処理の完了数を配送完了と取り違えない。
                val delivered = CountDownLatch(1)
                executor.executeData { delivered.countDown() }
                check(delivered.await(5, TimeUnit.SECONDS)) { "section配送後の処理が完了していません" }
            }

            fun read(
                filter: Filter,
                tableId: Int,
            ) {
                val method =
                    TunerController::class.java.declaredMethods.single {
                        it.name.startsWith("deliverSectionRead")
                    }
                method.isAccessible = true
                method.invoke(
                    controller,
                    filter,
                    byteArrayOf(tableId.toByte()),
                    1,
                    if (filter === stale) staleHandle else handles.getValue(pid),
                )
                awaitRead()
            }
            ShadowLog.setLoggable(LogTags.TIS, android.util.Log.DEBUG)
            for (tableId in listOf(0x42, 0x46)) read(stale, tableId)
            check("sdtActualRead=0 sdtOtherRead=0" in ingest.sdtDeliveryDiagnostic())
            for (tableId in listOf(0x42, 0x46)) read(current, tableId)
            check("sdtActualRead=1 sdtOtherRead=1" in ingest.sdtDeliveryDiagnostic())
            val timing = ShadowLog.getLogsForTag(LogTags.TIS).single { it.msg.startsWith("SI_SECTION ") }.msg
            check("generation=$generation pid=17 tableId=66" in timing)
            check("waitNs=" in timing && "ingestNs=" in timing && "status=${SiStatus.OK}" in timing)
            val nit = filters.getValue(WellKnownSectionPid.NIT).single()
            for (tableId in listOf(0x40, 0x41)) {
                deliverSection(nit, byteArrayOf(tableId.toByte()))
                awaitRead()
            }
            assertNitActualReadTiming(generation)
            ingest.recordInputDeliveryLoss(TsPid.NIT, 0x41)
            check("nitPidDropped=1 nitActualDropped=0" in ingest.nitDeliveryDiagnostic())
            ingest.recordInputDeliveryLoss(TsPid.NIT, 0x40)
            check("nitPidDropped=2 nitActualDropped=1" in ingest.nitDeliveryDiagnostic())
            check("nitLastActualDropNs=null" !in ingest.nitDeliveryDiagnostic())
            ingest.resetForTune()
            check("nitActualDropped=0 nitLastActualDropNs=null" in ingest.nitDeliveryDiagnostic())
        } finally {
            controller.release()
            engine.close()
        }
    }

    @Test
    fun setupCancellationDuringOldTunerReleaseSkipsReplacementAcrossBands() {
        val bs = JapanIsdbScanPlan.isdbsBsBands().first()
        for (step in listOf("clearOnTuneEventListener", "closeFrontend", "close")) {
            verifyCancelledTunerReplacement(step) { check(it.prepareBsCandidateSource() == null) }
        }
        verifyCancelledTunerReplacement("close") { check(!it.discoverIsdbsStreamIds(bs).success) }
        verifyCancelledTunerReplacement("close") {
            val outcome = it.tuneForScan(satellite())
            check(!outcome.success && "設定スキャン中止" in outcome.message)
        }
    }

    private fun verifyCancelledTunerReplacement(
        releaseStep: String,
        select: (TunerController) -> Unit,
    ) {
        var cancelled = false
        NativeTuner.instances.clear()
        NativeTuner.successfulTunes = true
        try {
            TunerController(RuntimeEnvironment.getApplication(), "setup", isSetupCancelled = { cancelled }).use { controller ->
                check(controller.tuneForScan(terrestrial()).success)
                val first = NativeTuner.instances.single()
                first.onReleaseStep = { if (it == releaseStep) cancelled = true }
                select(controller)
                check(cancelled && NativeTuner.instances.single() === first)
                check(first.closeCalls == 1 && first.fullClosed == 1 && first.trm.frontendReleases == 1)
                check(first.applied.isEmpty() && first.scanned.isEmpty())
                check(first.requested == listOf(FrontendSettings.TYPE_ISDBT))
            }
            check(NativeTuner.instances.single().closeCalls == 1)
        } finally {
            NativeTuner.successfulTunes = false
        }
    }

    @Implements(Tuner::class)
    class NativeTuner {
        @RealObject private lateinit var actual: Tuner

        val requested = mutableListOf<Int>()
        val scanned = mutableListOf<Int>()
        var onScan: ((Executor, ScanCallback) -> Unit)? = null
        var scanStops = 0
        var closed = 0
        var frontendCloseResult = Tuner.RESULT_SUCCESS
        private var frontendClientClosed = false
        lateinit var trm: NativeTrm

        fun frontendHandle(): Int? = ReflectionHelpers.getField(actual, "mFrontendHandle")

        fun resourceManager(): TunerResourceManager = ReflectionHelpers.getField(actual, "mTunerResourceManager")

        var sectionFilterCount = 32
        var demuxCapabilitiesAvailable = true
        var sectionFilterCapacityReached: () -> Boolean = { false }
        var onSectionFilterOpened: (() -> Unit)? = null
        var fullClosed = 0
        var failNextFullClose = false
        var oneShotClosed = false
        var closeCalls = 0
        var clearTuneListenerCalls = 0
        var onReleaseStep: ((String) -> Unit)? = null
        val filters = mutableListOf<Filter>()
        val filterCallbacks = mutableMapOf<Filter, FilterCallback>()
        val applied = mutableListOf<Int>()
        var frontendCapabilities = mapOf(7 to intArrayOf())
        var onFrontendList: (() -> Unit)? = null
        var applyResult: (Int) -> Int = { Tuner.RESULT_SUCCESS }
        private var heldType: Int? = null

        companion object {
            var current: NativeTuner? = null
            val instances = mutableListOf<NativeTuner>()
            var successfulTunes = false
            var failNextConstruction = false
            var onConstruction: ((NativeTuner) -> Unit)? = null
            var onTuneRequest: (() -> Unit)? = null
        }

        @Implementation(methodName = "__constructor__")
        @Suppress("UNUSED_PARAMETER")
        private fun construct(
            context: Context,
            sessionId: String?,
            useCase: Int,
        ) {
            if (failNextConstruction) {
                failNextConstruction = false
                error("Tuner生成失敗を注入")
            }
            // Shadow constructorはJavaのfield initializerを飛ばすため、
            // clearOnTuneEventListener()が使うSDK既存のlockだけをテスト側で復元する。
            ReflectionHelpers.setField(actual, "mOnTuneEventLock", Any())
            ReflectionHelpers.setField(actual, "mFrontendLock", ReentrantLock())
            val manager =
                ReflectionHelpers.callConstructor(
                    TunerResourceManager::class.java,
                    ReflectionHelpers.ClassParameter.from(ITunerResourceManager::class.java, null),
                    ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, 0),
                )
            trm = Shadow.extract(manager)
            ReflectionHelpers.setField(actual, "mTunerResourceManager", manager)
            current = this
            instances += this
            onConstruction?.invoke(this)
        }

        private var notifyResourceLost: (() -> Unit)? = null

        val hasResourceLostListener: Boolean get() = notifyResourceLost != null

        fun loseResources() = checkNotNull(notifyResourceLost).invoke()

        fun hasTuneListener(): Boolean = ReflectionHelpers.getField<Any?>(actual, "mOnTuneEventListener") != null

        @Implementation
        fun setResourceLostListener(
            executor: Executor,
            listener: Tuner.OnResourceLostListener,
        ) {
            notifyResourceLost = { executor.execute { listener.onResourceLost(actual) } }
        }

        @Implementation
        fun clearOnTuneEventListener() {
            clearTuneListenerCalls++
            onReleaseStep?.invoke("clearOnTuneEventListener")
            // Java側のリスナ解除は元のSDK実装で行い、監視による振舞いの変更を避ける。
            Shadow.directlyOn<Void, Tuner>(actual, Tuner::class.java, "clearOnTuneEventListener")
        }

        @Implementation
        fun tune(settings: FrontendSettings): Int {
            check(fullClosed == 0) { "閉鎖済みTunerを再利用しました" }
            check(heldType == null || heldType == settings.type) { "SDKでは異種frontendを同一Tunerで選局できません" }
            requested += settings.type
            onTuneRequest?.invoke()
            heldType = settings.type
            ReflectionHelpers.setField(actual, "mFrontendHandle", 17)
            return if (successfulTunes) Tuner.RESULT_SUCCESS else Tuner.RESULT_UNAVAILABLE
        }

        @Implementation
        fun scan(
            settings: FrontendSettings,
            scanType: Int,
            executor: Executor,
            callback: ScanCallback,
        ): Int {
            check(scanType == Tuner.SCAN_TYPE_AUTO)
            check(heldType == null || heldType == settings.type) { "SDKでは異種frontendを同一Tunerで探索できません" }
            scanned += settings.type
            heldType = settings.type
            ReflectionHelpers.setField(actual, "mFrontendHandle", 17)
            val deliver = onScan ?: return Tuner.RESULT_UNAVAILABLE
            deliver(executor, callback)
            return Tuner.RESULT_SUCCESS
        }

        @Implementation
        fun getDemuxCapabilities(): DemuxCapabilities? {
            if (!demuxCapabilitiesAvailable) return null
            val constructor = DemuxCapabilities::class.java.declaredConstructors.single { it.parameterCount == 14 }
            constructor.isAccessible = true
            return constructor.newInstance(
                1,
                0,
                0,
                0,
                sectionFilterCount,
                0,
                0,
                0,
                0,
                4096L,
                Filter.TYPE_TS,
                intArrayOf(Filter.TYPE_TS),
                intArrayOf(Filter.TYPE_TS),
                false,
            ) as DemuxCapabilities
        }

        @Implementation
        @Suppress("UNUSED_PARAMETER")
        fun openFilter(
            type: Int,
            subtype: Int,
            bufferSize: Long,
            executor: Executor,
            callback: FilterCallback,
        ): Filter? {
            check(fullClosed == 0 && bufferSize > 0)
            if (subtype == Filter.SUBTYPE_SECTION && sectionFilterCapacityReached()) return null
            val filter =
                ReflectionHelpers.callConstructor(
                    Filter::class.java,
                    ReflectionHelpers.ClassParameter.from(Long::class.javaPrimitiveType, 1L),
                )
            ReflectionHelpers.setField(filter, "mMainType", type)
            val sdkSubtype =
                ReflectionHelpers.callStaticMethod<Int>(
                    TunerUtils::class.java,
                    "getFilterSubtype",
                    ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, type),
                    ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, subtype),
                )
            ReflectionHelpers.setField(filter, "mSubtype", sdkSubtype)
            filter.setCallback(callback, executor)
            filters += filter
            filterCallbacks[filter] = callback
            if (subtype == Filter.SUBTYPE_SECTION) onSectionFilterOpened?.invoke()
            return filter
        }

        @Implementation
        fun getAvailableFrontendInfos(): List<FrontendInfo> {
            val constructor = FrontendInfo::class.java.declaredConstructors.single { it.parameterCount == 10 }
            constructor.isAccessible = true
            onFrontendList?.invoke()
            return frontendCapabilities.map { (id, capabilities) ->
                constructor.newInstance(
                    id,
                    FrontendSettings.TYPE_ISDBS,
                    1_000_000_000L,
                    2_000_000_000L,
                    0,
                    0,
                    0L,
                    0,
                    capabilities,
                    null,
                ) as FrontendInfo
            }
        }

        @Implementation
        fun applyFrontend(info: FrontendInfo): Int {
            check(fullClosed == 0 && heldType == null)
            applied += info.type
            val result = applyResult(info.id)
            if (result != Tuner.RESULT_SUCCESS) return result
            heldType = info.type
            ReflectionHelpers.setField(actual, "mFrontendHandle", 17)
            return Tuner.RESULT_SUCCESS
        }

        @Implementation
        fun cancelScanning(): Int {
            scanStops++
            return Tuner.RESULT_SUCCESS
        }

        @Implementation
        fun closeFrontend() {
            closed++
            onReleaseStep?.invoke("closeFrontend")
            // 公開closeFrontend/releaseFrontendのnative失敗→TRM解放順は実SDKのJavaを実行する。
            Shadow.directlyOn<Void, Tuner>(actual, Tuner::class.java, "closeFrontend")
            heldType = null
        }

        @Implementation
        @Suppress("UNUSED_PARAMETER")
        fun nativeCloseFrontend(handle: Int): Int {
            if (frontendClientClosed) return Tuner.RESULT_INVALID_STATE
            // AOSP FrontendClient/TunerFrontendはclose結果によらず参照を破棄する。
            frontendClientClosed = true
            return frontendCloseResult
        }

        @Implementation
        fun close() {
            closeCalls++
            onReleaseStep?.invoke("close")
            if (oneShotClosed) return // Android 15: 2回目以降のcloseはno-op
            // SDK jarの版差に依存せず、対象LineageOS 22.1 close() finallyの不可逆性をモデル化する。
            oneShotClosed = true
            if (failNextFullClose) {
                failNextFullClose = false
                error("Frontend解放後のDemux cleanup失敗を注入")
            }
            fullClosed++
            heldType = null
        }
    }

    @Implements(TunerResourceManager::class)
    class NativeTrm {
        var frontendReleases = 0

        @Implementation
        // TRM IPCだけを固定成功へ置換し、SDKのlock取得/解放呼出しを維持する。
        @Suppress("UNUSED_PARAMETER", "FunctionOnlyReturningConstant")
        fun acquireLock(clientId: Int): Boolean = true

        @Implementation
        @Suppress("UNUSED_PARAMETER", "FunctionOnlyReturningConstant")
        fun releaseLock(clientId: Int): Boolean = true

        @Implementation
        @Suppress("UNUSED_PARAMETER")
        fun releaseFrontend(
            handle: Int,
            clientId: Int,
        ) {
            frontendReleases++
        }
    }

    @Implements(Filter::class)
    class NativeFilter {
        @RealObject private lateinit var actual: Filter

        companion object {
            var onStart: ((Filter) -> Unit)? = null
        }

        var closes = 0
        var rejectClose = false
        var rejectStop = false
        var stopFailures = 0
            private set
        var rejectConfigure = false
        var rejectStart = false
        var startFailures = 0
            private set
        var onClose: (() -> Unit)? = null
        var onStop: (() -> Unit)? = null
        private val pending = ArrayDeque<Byte>()

        lateinit var configuration: FilterConfiguration
            private set

        fun offer(bytes: ByteArray) = bytes.forEach(pending::addLast)

        @Implementation
        @Suppress("UNUSED_PARAMETER")
        fun nativeConfigureFilter(
            type: Int,
            subtype: Int,
            configuration: FilterConfiguration,
        ): Int {
            this.configuration = configuration
            return if (rejectConfigure) Tuner.RESULT_UNKNOWN_ERROR else Tuner.RESULT_SUCCESS
        }

        @Implementation
        fun nativeStartFilter(): Int {
            onStart?.invoke(actual)
            if (!rejectStart) return Tuner.RESULT_SUCCESS
            startFailures++
            return Tuner.RESULT_UNKNOWN_ERROR
        }

        @Implementation
        fun nativeStopFilter(): Int {
            onStop?.invoke()
            if (!rejectStop) return Tuner.RESULT_SUCCESS
            stopFailures++
            return Tuner.RESULT_UNKNOWN_ERROR
        }

        var afterRead: ((ByteArray, Int) -> Unit)? = null

        @Implementation
        fun read(
            buffer: ByteArray,
            offset: Long,
            size: Long,
        ): Int {
            // SDKのreadがFilter lockを解放した後に限って、呼出元callbackの再開を遅延できる。
            val count =
                Shadow.directlyOn<Int, Filter>(
                    actual,
                    Filter::class.java,
                    "read",
                    ReflectionHelpers.ClassParameter.from(ByteArray::class.java, buffer),
                    ReflectionHelpers.ClassParameter.from(Long::class.javaPrimitiveType, offset),
                    ReflectionHelpers.ClassParameter.from(Long::class.javaPrimitiveType, size),
                )
            afterRead?.invoke(buffer, count)
            return count
        }

        @Implementation
        fun nativeRead(
            buffer: ByteArray,
            offset: Long,
            size: Long,
        ): Int {
            val count = minOf(size.toInt(), pending.size)
            repeat(count) { index -> buffer[offset.toInt() + index] = pending.removeFirst() }
            return count
        }

        @Implementation
        fun nativeClose(): Int {
            closes++
            onClose?.invoke()
            if (rejectClose) return Tuner.RESULT_UNKNOWN_ERROR
            pending.clear()
            return Tuner.RESULT_SUCCESS
        }
    }

    // SectionIngestController本体を実行する。Native SI parserだけは既存host回帰と分離。
    @Implements(AribSiEngine::class)
    class SiEngineBoundary {
        @RealObject private lateinit var engine: AribSiEngine

        var liveSnapshot: com.maleicacid.tvinput.aribsi.LivePlaybackSnapshot? = null
        var beforePublicationRead: ((com.maleicacid.tvinput.aribsi.LivePlaybackSnapshot) -> Unit)? = null

        @Implementation
        fun livePlaybackSnapshot(): com.maleicacid.tvinput.aribsi.LivePlaybackSnapshot =
            liveSnapshot?.also { beforePublicationRead?.invoke(it) }
                ?: Shadow.directlyOn(engine, AribSiEngine::class.java, "livePlaybackSnapshot")

        @Implementation
        fun liveControlSnapshot(key: ServiceKey): com.maleicacid.tvinput.aribsi.LivePlaybackSnapshot =
            liveSnapshot ?: Shadow.directlyOn(
                engine,
                AribSiEngine::class.java,
                "liveControlSnapshot",
                ClassParameter.from(ServiceKey::class.java, key),
            )

        @Implementation
        fun publicationSnapshotReader(): () -> com.maleicacid.tvinput.aribsi.LivePlaybackSnapshot {
            val snapshot = liveSnapshot
            return if (snapshot != null) {
                {
                    beforePublicationRead?.invoke(snapshot)
                    snapshot
                }
            } else {
                Shadow.directlyOn(engine, AribSiEngine::class.java, "publicationSnapshotReader")
            }
        }

        @Implementation
        fun tryServiceRegistrationSnapshot(): ServiceRegistrationSnapshot? {
            onRegistrationSnapshot?.invoke()
            return Shadow.directlyOn(engine, AribSiEngine::class.java, "tryServiceRegistrationSnapshot")
        }

        @Implementation(methodName = "__constructor__")
        @Suppress("UNUSED_PARAMETER")
        fun construct(context: Context) {
            onCreate?.invoke()
        }

        @Implementation
        fun ingestSection(
            pid: TsPid,
            section: ByteArray,
        ): SiIngestResult {
            check(
                (pid == WellKnownSectionPid.PAT && section.contentEquals(VALID_PAT)) ||
                    (
                        pid == WellKnownSectionPid.SDT_BAT && section.size == 1 &&
                            section[0].toInt() in listOf(0x42, 0x46)
                    ) ||
                    (pid == WellKnownSectionPid.NIT && section.size == 1 && section[0].toInt() in listOf(0x40, 0x41)),
            )
            return SiIngestResult(pid, SiStatus.OK)
        }

        @Implementation
        @Suppress("UNUSED_PARAMETER")
        fun reset(discoveryProfile: Int) = Unit

        @Implementation
        fun pmtPidsForSectionFilters(): Set<TsPid> = emptySet()

        @Implementation
        fun close() {
            onClose?.invoke()
        }

        companion object {
            var onCreate: (() -> Unit)? = null
            var onClose: (() -> Unit)? = null
            var onRegistrationSnapshot: (() -> Unit)? = null
        }
    }

    companion object {
        internal fun controller(): TunerController {
            NativeTuner.instances.clear()
            NativeTuner.current = null
            NativeTuner.successfulTunes = false
            NativeTuner.failNextConstruction = false
            NativeTuner.onTuneRequest = null
            return TunerController(
                RuntimeEnvironment.getApplication(),
                "lease-integration-test",
            )
        }

        internal fun terrestrial(): ScanCandidate =
            ScanCandidate(
                ChannelRecord.DELIVERY_SYSTEM_ISDB_T,
                FrequencyHz(473_142_857L),
                displayChannel = "13",
            )

        internal fun satellite(): ScanCandidate = JapanIsdbScanPlan.isdbs110CsBands().first()
    }
}

private fun verifySameGenerationClosedEcmAdmission(controller: TunerController) {
    val engine = AribSiEngine(RuntimeEnvironment.getApplication())
    val ingest = SectionIngestController(engine)
    controller.setSectionIngestController(ingest)
    TunerFrontendLeaseTransitionTest.NativeTuner.successfulTunes = true
    val owner = ReflectionHelpers.getField<ControllerSerialExecutor>(controller, "sectionExecutor")
    try {
        val tune = controller.tuneForScan(TunerFrontendLeaseTransitionTest.terrestrial())
        check(tune.success)
        owner
            .submitControl {
                ReflectionHelpers.callInstanceMethod<Unit>(
                    controller,
                    "beginTuneSectionAdmission",
                    ReflectionHelpers.ClassParameter.from(Long::class.javaPrimitiveType, tune.generation),
                    ReflectionHelpers.ClassParameter.from(Boolean::class.javaPrimitiveType, true),
                )
                assertEcmAdmissionAfterCloseStarts(controller, owner)
            }.get(10, TimeUnit.SECONDS)
        check(controller.currentGeneration() == tune.generation)
        check(ingest.inputDeliveryLossCount == 0)
    } finally {
        controller.release()
        engine.close()
    }
}

private fun assertClosingAllFiltersRetiresLaterSources(controller: TunerController) {
    TunerFrontendLeaseTransitionTest.NativeTuner.successfulTunes = true
    val owner = ReflectionHelpers.getField<ControllerSerialExecutor>(controller, "sectionExecutor")
    try {
        check(controller.tuneForScan(TunerFrontendLeaseTransitionTest.terrestrial()).success)
        owner
            .submitControl {
                val sources = ReflectionHelpers.getField<Map<TsPid, List<Filter>>>(controller, "sectionFilters")
                val first = sources.values.first().first()
                val later = sources.values.last().last()
                check(first !== later)
                val firstSdk = Shadow.extract<TunerFrontendLeaseTransitionTest.NativeFilter>(first)
                val slots = ReflectionHelpers.getField<java.util.concurrent.Semaphore>(owner, "pendingDataSlots")
                val permits = slots.availablePermits()
                val admissionLock = ReflectionHelpers.getField<Any>(controller, "sectionAdmissionLock")
                firstSdk.onStop = {
                    check(!Thread.holdsLock(admissionLock))
                    deliverSection(later)
                    check(slots.availablePermits() == permits)
                }
                try {
                    controller.closeSectionFilters()
                } finally {
                    firstSdk.onStop = null
                }
                check(sources.isEmpty())
            }.get(5, TimeUnit.SECONDS)
    } finally {
        controller.release()
    }
}

@Suppress("PLATFORM_CLASS_MAPPED_TO_KOTLIN", "LongMethod")
private fun assertEcmAdmissionAfterCloseStarts(
    controller: TunerController,
    owner: ControllerSerialExecutor,
) {
    val oldPid = TsPid(4416)
    val currentPid = TsPid(4417)
    check(controller.openSectionFilter(oldPid).isOpen)
    check(controller.openSectionFilter(currentPid).isOpen)
    val sources = ReflectionHelpers.getField<Map<TsPid, List<Filter>>>(controller, "sectionFilters")
    val old = sources.getValue(oldPid).single()
    val current = sources.getValue(currentPid).single()
    val oldSdk = Shadow.extract<TunerFrontendLeaseTransitionTest.NativeFilter>(old)
    val lock = ReflectionHelpers.getField<Any>(controller, "sectionAdmissionLock") as java.lang.Object
    val shared = ReflectionHelpers.getField<java.util.concurrent.Semaphore>(owner, "sharedSlots")
    val afterRead = CountDownLatch(1)
    val finished = CountDownLatch(1)
    val failure = AtomicReference<Throwable>()
    val section = byteArrayOf(0x82.toByte(), 0, 0)
    oldSdk.afterRead = { _, _ -> afterRead.countDown() }
    val producer =
        Thread {
            try {
                deliverSection(old, section)
            } catch (error: Throwable) {
                failure.set(error)
            } finally {
                synchronized(lock) {
                    finished.countDown()
                    lock.notifyAll()
                }
            }
        }
    repeat(13) { owner.executeData(ControllerSerialExecutor.LiveSection.OTHER) {} }
    check(shared.availablePermits() == 1)
    try {
        synchronized(lock) {
            producer.start()
            check(afterRead.await(5, TimeUnit.SECONDS))
            val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(5L)
            while (producer.state != Thread.State.BLOCKED) {
                check(System.nanoTime() < deadline)
                Thread.yield()
            }
            // 停止開始を確定した後、試験が保持したmonitorを一時的に解放する。
            // native stopを完了させず、読取済み旧callbackの受付が先に実行されることを保証する。
            oldSdk.onStop = {
                while (finished.count != 0L) {
                    check(System.nanoTime() < deadline)
                    lock.wait(100L)
                }
                check(failure.get() == null)
                check(shared.availablePermits() == 1)
                // close開始後に新たな読取が発生する場合も枠を消費しない。
                deliverSection(old, section)
                deliverSection(old, section, length = section.size + 1L)
                rejectReadFaults(old)
                check(shared.availablePermits() == 1)
                deliverSection(current, section)
                check(shared.availablePermits() == 0)
            }
            controller.closeSectionFilter(oldPid)
        }
    } finally {
        oldSdk.onStop = null
        oldSdk.afterRead = null
        producer.join(5_000L)
        check(!producer.isAlive)
    }
}

private fun assertReplacedSdtFilterDoesNotConsumeFirstActualDrop(
    controller: TunerController,
    candidate: ScanCandidate,
) {
    val engine = AribSiEngine(RuntimeEnvironment.getApplication())
    val ingest = SectionIngestController(engine)
    controller.setSectionIngestController(ingest)
    TunerFrontendLeaseTransitionTest.NativeTuner.successfulTunes = true
    ShadowLog.setLoggable(LogTags.TIS, android.util.Log.DEBUG)
    try {
        val tune = controller.tuneForScan(candidate)
        check(tune.success)
        val owner = ReflectionHelpers.getField<ControllerSerialExecutor>(controller, "sectionExecutor")
        val slots = ReflectionHelpers.getField<java.util.concurrent.Semaphore>(owner, "pendingDataSlots")
        val capacity = ReflectionHelpers.getField<Int>(owner, "dataSlotLimit")
        check(slots.tryAcquire(capacity, 5, TimeUnit.SECONDS))
        try {
            assertSdtLossBatches(controller, owner, ingest, tune.generation)
        } finally {
            slots.release(capacity)
        }
    } finally {
        controller.release()
        engine.close()
    }
}

private fun assertSdtLossBatches(
    controller: TunerController,
    owner: ControllerSerialExecutor,
    ingest: SectionIngestController,
    generation: Long,
) {
    val pid = WellKnownSectionPid.SDT_BAT
    val sources = ReflectionHelpers.getField<Map<TsPid, List<Filter>>>(controller, "sectionFilters")
    val actual = byteArrayOf(0x42, 0, 0)
    val other = byteArrayOf(0x46, 0, 0)
    val replaced =
        owner.submitControl {
            val stale = sources.getValue(pid).single()
            // 拒否の計上が動く前に同じ世代のFilterを交換する。
            rejectSdtBurst(owner, stale, actual)
            rejectReadFaults(stale)
            controller.closeSectionFilter(pid)
            check(controller.openSectionFilter(pid).isOpen)
            check(sources.getValue(pid).single() !== stale)
        }
    replaced.get(5, TimeUnit.SECONDS)
    val firstCurrent =
        owner.submitControl {
            check(ingest.inputDeliveryLossCount == 0)
            check(ShadowLog.getLogsForTag(LogTags.TIS).none { it.msg.startsWith("SI_ACTUAL_DELIVERY_LOSS ") })
            deliverSection(sources.getValue(pid).single(), actual)
        }
    firstCurrent.get(5, TimeUnit.SECONDS)
    val currentBurst =
        owner.submitControl {
            check(ingest.inputDeliveryLossCount == 1)
            val fields = actualDeliveryLossLogFields(generation, "sdt")
            check(fields["sdtLastActualDropNs"]?.toLongOrNull() != null)
            val current = sources.getValue(pid).single()
            rejectSdtBurst(owner, current, actual, other)
            rejectReadFaults(current)
            check(owner.queue.size == 1)
        }
    currentBurst.get(5, TimeUnit.SECONDS)

    check(controller.currentGeneration() == generation)

    // 交換済みFilterの異常は含めない。過大payloadの排出不足は読取失敗も1件増やす。
    fun count(field: String) = ReflectionHelpers.getField<Map<TsPid, Int>>(controller, field)[pid]
    check(count("sectionMalformedCounters") == 1)
    check(count("sectionOversizedCounters") == 1)
    check(count("sectionReadErrorCounters") == 2)
    // 最初の1件と512件のバーストに、通常長で読取例外と受付拒否が重なる1件を加える。
    check(ingest.inputDeliveryLossCount == 514)
    val diagnostic = ingest.sdtDeliveryDiagnostic()
    check("sdtPidDropped=514" in diagnostic)
    // 読取結果が得られていない例外は表種別へ帰属させない。
    check("sdtActualDropped=257 sdtOtherDropped=256" in diagnostic)
    check(ShadowLog.getLogsForTag(LogTags.TIS).count { it.msg.startsWith("SI_ACTUAL_DELIVERY_LOSS ") } == 1)
}

private fun rejectReadFaults(filter: Filter) {
    deliverSection(filter, byteArrayOf())
    deliverSection(filter, byteArrayOf(), length = 4097L)
    val sdk = Shadow.extract<TunerFrontendLeaseTransitionTest.NativeFilter>(filter)
    sdk.afterRead = { _, _ -> error("読取異常の試験") }
    try {
        deliverSection(filter, byteArrayOf(0x42))
    } finally {
        sdk.afterRead = null
    }
}

private fun rejectSdtBurst(
    owner: ControllerSerialExecutor,
    filter: Filter,
    vararg sections: ByteArray,
) {
    val queuedBefore = owner.queue.size
    repeat(512) { deliverSection(filter, sections[it % sections.size]) }
    check(owner.queue.size == queuedBefore + 1)
}

private fun assertNitActualReadTiming(generation: Long) {
    val timing =
        ShadowLog
            .getLogsForTag(LogTags.TIS)
            .single { it.msg.startsWith("SI_SECTION ") && " pid=16 " in it.msg }
            .msg
            .split(' ')
            .drop(1)
            .associate { it.substringBefore('=') to it.substringAfter('=') }
    check(timing["generation"]?.toLongOrNull() == generation)
    check(timing["tableId"] == "64")
    check(timing["readNs"]?.toLongOrNull() != null)
    for (key in listOf("waitNs", "ingestNs")) {
        check(timing.getValue(key).toLong() >= 0)
    }
    check(timing["status"] == SiStatus.OK.toString())
}

private fun assertActualDeliveryLossDuringFilterStartup(
    controller: TunerController,
    satelliteChannel: ScanCandidate,
    terrestrialChannel: ScanCandidate,
) {
    val engine = AribSiEngine(RuntimeEnvironment.getApplication())
    val ingest = SectionIngestController(engine)
    controller.setSectionIngestController(ingest)
    TunerFrontendLeaseTransitionTest.NativeTuner.successfulTunes = true
    ShadowLog.setLoggable(LogTags.TIS, android.util.Log.DEBUG)
    try {
        val window = controller.beginSectionWindow()
        var sent = false
        TunerFrontendLeaseTransitionTest.NativeFilter.onStart = {
            val sources = ReflectionHelpers.getField<Map<TsPid, List<Filter>>>(controller, "sectionFilters")
            if (!sent && sources.containsKey(WellKnownSectionPid.EIT)) {
                sent = true
                repeat(16) { deliverSection(sources.getValue(WellKnownSectionPid.PAT).first()) }
                deliverSection(sources.getValue(WellKnownSectionPid.NIT).first(), byteArrayOf(0x40, 0, 0))
                deliverSection(sources.getValue(WellKnownSectionPid.SDT_BAT).first(), byteArrayOf(0x42, 0, 0))
            }
        }
        val first = controller.tuneForScan(satelliteChannel) { engine.reset(SiDiscoveryProfile.CS110) }
        check(first.success && sent)
        // 選局完了のあと、同じcontrolキューに入った両方の拒否診断を待つ。
        check(controller.currentGeneration() == first.generation)
        check("capacityRejectionsDelta=2" in controller.finishSectionMetricsWindow(window))
        check("nitActualDropped=1" in ingest.nitDeliveryDiagnostic())
        check("sdtActualDropped=1" in ingest.sdtDeliveryDiagnostic())
        for (table in listOf("nit", "sdt")) {
            val firstFacts = actualDeliveryLossLogFields(first.generation, table)
            check(firstFacts["${table}ActualDropped"]?.toIntOrNull() == 1)
            check(firstFacts["${table}LastActualDropNs"]?.toLongOrNull() != null)
        }
        TunerFrontendLeaseTransitionTest.NativeFilter.onStart = null
        assertActualDeliveryLossOnNextScanTune(controller, engine, ingest, terrestrialChannel)
    } finally {
        TunerFrontendLeaseTransitionTest.NativeFilter.onStart = null
        controller.release()
        engine.close()
    }
}

private fun assertActualDeliveryLossOnNextScanTune(
    controller: TunerController,
    engine: AribSiEngine,
    ingest: SectionIngestController,
    terrestrialChannel: ScanCandidate,
) {
    var baseline = ingest.transportLossSnapshot()
    val second =
        controller.tuneForScan(terrestrialChannel) {
            engine.reset(SiDiscoveryProfile.ISDB_T)
            baseline = ingest.transportLossSnapshot()
        }
    check(second.success)
    check("nitActualDropped=0" in ingest.nitDeliveryDiagnostic())
    check("sdtActualDropped=0" in ingest.sdtDeliveryDiagnostic())
    val owner = ReflectionHelpers.getField<ControllerSerialExecutor>(controller, "sectionExecutor")
    val slots = ReflectionHelpers.getField<java.util.concurrent.Semaphore>(owner, "pendingDataSlots")
    val capacity = ReflectionHelpers.getField<Int>(owner, "dataSlotLimit")
    check(slots.tryAcquire(capacity, 5, TimeUnit.SECONDS)) { "前の選局のデータ枠が解放されていません" }
    try {
        val sources = ReflectionHelpers.getField<Map<TsPid, List<Filter>>>(controller, "sectionFilters")
        deliverSection(sources.getValue(TsPid.NIT).first(), byteArrayOf(0x40, 0, 0))
    } finally {
        slots.release(capacity)
    }
    owner.submitControl {}.get(5, TimeUnit.SECONDS)
    check(ingest.inputDeliveryLossCount == baseline.inputDeliveryLoss + 1)
    val secondFacts = actualDeliveryLossLogFields(second.generation, "nit")
    check(secondFacts["nitActualDropped"] == "1" && secondFacts["nitLastActualDropNs"]?.toLongOrNull() != null)
    check(secondFacts["sdtActualDropped"] == "0" && "sdtLastActualDropNs" !in secondFacts)
    check(secondFacts.keys.none { it.endsWith("Accepted") || it.endsWith("Read") || it.endsWith("PidDropped") })
}

private fun actualDeliveryLossLogFields(
    generation: Long,
    table: String,
): Map<String, String> =
    ShadowLog
        .getLogsForTag(LogTags.TIS)
        .filter { it.msg.startsWith("SI_ACTUAL_DELIVERY_LOSS ") }
        .map { log ->
            log.msg
                .split(' ')
                .drop(1)
                .associate { it.substringBefore('=') to it.substringAfter('=') }
        }.first { it["tuneGeneration"]?.toLongOrNull() == generation && it["${table}ActualDropped"] == "1" }

// NativeAribSiParserCasDiscoveryTest.PAT_BODYと同一の16-byte PAT/CRC-32/MPEG検査ベクトル。
internal fun leaseTransitionPatFixture(): ByteArray = VALID_PAT.copyOf()

private val VALID_PAT =
    byteArrayOf(
        0x00,
        0xb0.toByte(),
        0x0d,
        0x00,
        0x11,
        0xc1.toByte(),
        0x00,
        0x00,
        0x00,
        0x01,
        0xe1.toByte(),
        0x00,
        0x45,
        0x21,
        0xf9.toByte(),
        0xb6.toByte(),
    )

private fun deliverSection(
    filter: Filter,
    payload: ByteArray = VALID_PAT,
    length: Long = payload.size.toLong(),
) {
    Shadow.extract<TunerFrontendLeaseTransitionTest.NativeFilter>(filter).offer(payload)
    val event =
        ReflectionHelpers.callConstructor(
            SectionEvent::class.java,
            ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, 0),
            ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, 0),
            ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, 0),
            ReflectionHelpers.ClassParameter.from(Long::class.javaPrimitiveType, length),
        )
    ReflectionHelpers.callInstanceMethod<Unit>(
        filter,
        "onFilterEvent",
        ReflectionHelpers.ClassParameter.from(Array<FilterEvent>::class.java, arrayOf<FilterEvent>(event)),
    )
}
