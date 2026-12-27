// テストの入力・期待値を本体の定数と独立した具体値で記述する。
@file:Suppress("MagicNumber")

package com.maleicacid.tvinput.tis

import android.content.ContentValues
import android.content.ContextWrapper
import android.media.tv.TvContentRating
import android.media.tv.TvContract
import android.media.tv.TvInputService
import android.media.tv.TvTrackInfo
import android.media.tv.tuner.frontend.OnTuneEventListener
import com.maleicacid.tvinput.aribsi.AribComponentEntry
import com.maleicacid.tvinput.aribsi.AribComponentProjectionPolicy
import com.maleicacid.tvinput.aribsi.AribComponents
import com.maleicacid.tvinput.aribsi.AribElementaryStream
import com.maleicacid.tvinput.aribsi.AribEvent
import com.maleicacid.tvinput.aribsi.AribEventDescriptors
import com.maleicacid.tvinput.aribsi.AribExtendedEventText
import com.maleicacid.tvinput.aribsi.AribParentalRating
import com.maleicacid.tvinput.aribsi.AribRatingMapper
import com.maleicacid.tvinput.aribsi.AribSeries
import com.maleicacid.tvinput.aribsi.AribService
import com.maleicacid.tvinput.aribsi.AribShortEventText
import com.maleicacid.tvinput.aribsi.AribSiEngine
import com.maleicacid.tvinput.aribsi.BroadcastSystem
import com.maleicacid.tvinput.aribsi.EitInstanceState
import com.maleicacid.tvinput.aribsi.EpgPublicationPolicy
import com.maleicacid.tvinput.aribsi.EventModelMapper
import com.maleicacid.tvinput.aribsi.NativeAribSiParser
import com.maleicacid.tvinput.aribsi.ProviderDataBridge
import com.maleicacid.tvinput.aribsi.SectionIngestController
import com.maleicacid.tvinput.aribsi.ServiceListBuilder
import com.maleicacid.tvinput.aribsi.ServicePolicyEvaluator
import com.maleicacid.tvinput.aribsi.ServicePolicyState
import com.maleicacid.tvinput.aribsi.ServicePublishabilityDiagnostic
import com.maleicacid.tvinput.aribsi.ServiceRegistrationSnapshot
import com.maleicacid.tvinput.aribsi.ServiceSemanticFacts
import com.maleicacid.tvinput.aribsi.SiDiscoveryProfile
import com.maleicacid.tvinput.aribsi.SiParseStatus
import com.maleicacid.tvinput.aribsi.SiStatus
import com.maleicacid.tvinput.aribsi.SmdSemanticFacts
import com.maleicacid.tvinput.aribsi.SmdSemanticState
import com.maleicacid.tvinput.aribsi.TableRequirementStatus
import com.maleicacid.tvinput.aribsi.TransportKey
import com.maleicacid.tvinput.common.CaptionTimestamp
import com.maleicacid.tvinput.common.FrequencyHz
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.common.StreamSelector
import com.maleicacid.tvinput.common.TsPid
import com.maleicacid.tvinput.common.TunerKeyToken
import com.maleicacid.tvinput.db.ChannelRecord
import com.maleicacid.tvinput.db.ProgramRecord
import org.json.JSONObject
import org.junit.Test

// 一つの契約の試験集合・時系列を保持し、検証シナリオを分断しない。
@Suppress("LargeClass", "TooManyFunctions")
class TisR51FixedPlanAcceptanceTest {
    @Test
    fun scanSignalUnavailableDiagnosticDistinguishesNoSignalAndLostLock() {
        val noSignal =
            ChannelScanController.signalUnavailableDiagnostic(
                OnTuneEventListener.SIGNAL_NO_SIGNAL,
                generation = 7,
                elapsedMs = 8_000,
            )
        check("信号にロックできませんでした" in noSignal)
        check("SIGNAL_NO_SIGNAL" in noSignal)

        val lostLock =
            ChannelScanController.signalUnavailableDiagnostic(
                OnTuneEventListener.SIGNAL_LOST_LOCK,
                generation = 8,
                elapsedMs = 1_500,
            )
        check("信号ロックを失いました" in lostLock)
        check("SIGNAL_LOST_LOCK" in lostLock)
    }

    @Test
    fun scanSignalUnavailableIsGenerationFencedAndNotPublishable() {
        val fence = ChannelScanController.ScanGenerationFence()
        val generation = 41L
        fence.onSignalUnavailable(generation, OnTuneEventListener.SIGNAL_NO_SIGNAL)
        fence.onSignalUnavailable(generation - 1, OnTuneEventListener.SIGNAL_LOST_LOCK)
        fence.activate(generation)
        check(fence.signalUnavailableEvent(generation) == OnTuneEventListener.SIGNAL_NO_SIGNAL)
        check(
            !ChannelScanController
                .SiCollectionResult(
                    ChannelScanController.SiCollectionOutcome.SIGNAL_UNAVAILABLE,
                    null,
                    clearLivePlaybackStaticallyEligibleServices = 1,
                    registrationReadyServices = 1,
                ).mayPublishChannels,
        )

        fence.clearActive(generation)
        fence.activate(generation + 1)
        fence.onSignalUnavailable(generation, OnTuneEventListener.SIGNAL_LOST_LOCK)
        check(fence.signalUnavailableEvent(generation + 1) == null)

        fence.onSignalUnavailable(generation + 1, OnTuneEventListener.SIGNAL_LOST_LOCK)
        check(fence.signalUnavailableEvent(generation + 1) == OnTuneEventListener.SIGNAL_LOST_LOCK)
        fence.reset()
        check(fence.signalUnavailableEvent(generation + 1) == null)
    }

    private val key = ServiceKey(4, 0x4010, 101)
    private val otherKey = ServiceKey(4, 0x4010, 102)

    // 同じ入力に対する分岐・項目写像を保持し、処理分割による状態の受け渡しを増やさない。
    // 一つの契約の試験集合・時系列を保持し、検証シナリオを分断しない。
    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("CyclomaticComplexMethod", "LongMethod", "MaxLineLength")
    @Test
    fun resourceLossInvalidatesBeforeCleanupAndNotifiesDespiteFailures() {
        for ((stopFails, filterFails) in listOf(true to false, false to true, true to true)) {
            val generation = 7L
            val fence = ChannelScanController.ScanGenerationFence()
            fence.activate(generation)
            var accepted = true
            var currentTune: Long? = generation
            var descrambler: Long? = generation
            var captionAuthority: Long? = generation
            var callbacks = 0
            val attempted = mutableListOf<String>()
            val stopFailure = IllegalStateException("playback stop")
            val filterFailure = IllegalStateException("filter close")
            val callbackFailure = IllegalStateException("callback after fence")
            var rejectFilterClose = filterFails
            var closing = false
            val pid = TsPid(0x123)
            val old =
                object : TunerController.SectionFilterHandle {
                    override val pid = TsPid(0x123)
                    override val isOpen get() = !closing

                    override fun close() {
                        closing = true
                        if (rejectFilterClose) throw filterFailure
                    }
                }
            val handles = linkedMapOf<TsPid, TunerController.SectionFilterHandle>(pid to old)
            val currentPids = linkedSetOf(pid)

            fun closeFilters() =
                SectionFilterPolicy.replaceDynamicPids(
                    currentPids,
                    emptySet(),
                    close = {
                        handles[it]?.close()
                        handles.remove(it)
                    },
                    open = { error("lost tune must not open") },
                    isOpen = { handles[it]?.isOpen == true },
                )

            fun lost() =
                TunerController.completeResourceLoss(
                    invalidate = {
                        if (!accepted) {
                            false
                        } else {
                            accepted = false
                            currentTune = null
                            descrambler = null
                            captionAuthority = null
                            true
                        }
                    },
                    cleanup = {
                        check(!accepted && currentTune == null && descrambler == null && captionAuthority == null)
                        SectionFilterPolicy.completeCleanup(
                            {
                                attempted += "playback"
                                if (stopFails) throw stopFailure
                            },
                            {
                                attempted += "filters"
                                closeFilters()
                            },
                            { attempted += "cas" },
                            { attempted += "caption" },
                        )
                    },
                    notifyLost = {
                        check(attempted == listOf("playback", "filters", "cas", "caption"))
                        callbacks++
                        fence.onLost(generation)
                        throw callbackFailure
                    },
                )
            val primary = runCatching { lost() }.exceptionOrNull()
            check(primary === if (stopFails) stopFailure else filterFailure)
            if (stopFails && filterFails) check(filterFailure in stopFailure.suppressed)
            check(callbackFailure in primary!!.suppressed)
            check(!accepted && currentTune == null && descrambler == null && captionAuthority == null)
            lost() // cleanup失敗・callback例外でも同じaccepted tuneを再通知しない。
            check(callbacks == 1 && attempted.size == 4)
            var publishes = 0
            check(
                fence.publishIfCurrent(generation) {
                    publishes++
                    1
                } == null && publishes == 0,
            )
            val retryFailure = runCatching { closeFilters() }.exceptionOrNull()
            var reported: Throwable? = null
            val outcome = fence.finishCollection(generation, retryFailure ?: primary) { reported = it }
            check(outcome == ChannelScanController.SiCollectionOutcome.RESOURCE_LOST && fence.terminalObserved)
            check(reported === (retryFailure ?: primary))
            check(!ChannelScanController.SiCollectionResult(outcome!!, null, 1, 1).mayPublishChannels)
            if (filterFails) {
                check(handles[pid] === old && currentPids == setOf(pid))
                var creates = 0
                check(
                    runCatching {
                        SectionFilterPolicy.openOwnedFilter(pid, handles) {
                            creates++
                            old
                        }
                    }.exceptionOrNull() === filterFailure,
                )
                check(creates == 0 && handles[pid] === old)
                rejectFilterClose = false
                closeFilters()
            }
            check(handles.isEmpty() && currentPids.isEmpty())
            fence.reset()
            fence.onLost(generation) // tune結果をscan側がactivateする前の通知も保持する。
            fence.activate(generation)
            check(fence.terminalObserved)
            fence.reset()
            fence.activate(generation + 1)
            fence.onLost(generation)
            check(!fence.terminalObserved && !fence.isLost(generation + 1))
            check(fence.publishIfCurrent(generation + 1) { 42 } == 42)
            check(
                runCatching { fence.finishCollection(generation + 1, stopFailure) { error("not lost") } }.exceptionOrNull() === stopFailure,
            )
            fence.onLost(generation + 1)
            fence.onLost(generation)
            check(fence.isLost(generation + 1) && fence.publishIfCurrent(generation + 1) { error("stale callback erased fence") } == null)
        }
    }

    // 一つの契約の試験集合・時系列を保持し、検証シナリオを分断しない。
    // 失敗の発生点ごとに既存の例外種別と原因を保ち、判定順を変えない。
    @Suppress("LongMethod", "ThrowsCount")
    @Test
    fun failedFilterCloseRetainsOwnershipAndStillStopsCasAndPlayback() {
        val pid = TsPid(0x123)
        val failure = IllegalStateException("filter close failed")
        val casFailure = IllegalStateException("CAS close failed")
        val playbackFailure = IllegalStateException("playback stop failed")
        var rejectClose = true
        var closing = false
        var created = 0
        val old =
            object : TunerController.SectionFilterHandle {
                override val pid = TsPid(0x123)
                override val isOpen get() = !closing

                override fun close() {
                    closing = true
                    if (rejectClose) throw failure
                }
            }
        val handles = linkedMapOf<TsPid, TunerController.SectionFilterHandle>(pid to old)
        val current = linkedSetOf(pid)

        fun apply(next: Set<TsPid>) =
            SectionFilterPolicy.replaceDynamicPids(
                current,
                next,
                close = {
                    handles[it]?.close()
                    handles.remove(it)
                },
                open = { target ->
                    SectionFilterPolicy
                        .openOwnedFilter(target, handles) {
                            created++
                            object : TunerController.SectionFilterHandle {
                                override val pid = target
                                override val isOpen = true

                                override fun close() = Unit
                            }
                        }.isOpen
                },
                isOpen = { handles[it]?.isOpen == true },
            )
        repeat(2) {
            var casStopped = false
            var playbackStopped = false
            val error =
                runCatching {
                    SectionFilterPolicy.commitCasAndFilters(
                        updateCas = { CasController.UpdateResult(emptyList(), emptySet(), emptySet()) },
                        commitFilters = { apply(emptySet()) },
                        reject = {
                            SectionFilterPolicy.completeCleanup(
                                {
                                    casStopped = true
                                    throw casFailure
                                },
                                {
                                    playbackStopped = true
                                    throw playbackFailure
                                },
                            )
                        },
                    )
                }.exceptionOrNull()
            check(error === failure && casStopped && playbackStopped)
            check(current == setOf(pid) && handles[pid] === old && !old.isOpen)
        }
        check(casFailure in failure.suppressed && playbackFailure in casFailure.suppressed)
        check(runCatching { apply(setOf(pid)) }.exceptionOrNull() === failure)
        check(handles[pid] === old && created == 0)
        var delivered = false
        SectionFilterPolicy.dispatchSection(
            pid,
            emptySet(),
            current.filterTo(linkedSetOf()) { handles[it]?.isOpen == true },
            emptySet(),
            onSi = { error("unexpected SI") },
            onEcm = { delivered = true },
            onEmm = { error("unexpected EMM") },
        )
        check(!delivered)
        rejectClose = false
        apply(setOf(pid))
        check(created == 1 && handles[pid] !== old && current == setOf(pid))
        apply(emptySet())
        check(handles.isEmpty() && current.isEmpty())
        var laterClose = false
        val first = TsPid(0x124)
        val both = linkedSetOf(first, pid)
        check(
            runCatching {
                SectionFilterPolicy.replaceDynamicPids(
                    both,
                    emptySet(),
                    close = { if (it == first) throw failure else laterClose = true },
                    open = { error("must not open on close failure") },
                    isOpen = { true },
                )
            }.exceptionOrNull() === failure,
        )
        check(laterClose && both == setOf(first))
    }

    // 一つの契約の試験集合・時系列を保持し、検証シナリオを分断しない。
    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("LongMethod", "MaxLineLength")
    @Test
    fun untimedPresentUsesItsRatingAndNeverRevivesProviderRow() {
        val event = aribEvent(listOf(AribParentalRating("JPN", 0x0c)))
        val record =
            EventModelMapper()
                .toProgramRecords(
                    listOf(event),
                    semanticFactsByServiceKey = mapOf(key to semanticFacts()),
                    profile = SiDiscoveryProfile.ISDB_T,
                ).single()
        val data = programProviderDataForTest(record).toByteArray()
        var queries = 0
        val resolver =
            CurrentProgramRatingResolver { _, columns, _, _, _ ->
                queries++
                android.database.MatrixCursor(columns).apply {
                    addRow(
                        arrayOf(
                            7L,
                            record.eventId,
                            event.startTimeMillis,
                            event.startTimeMillis + event.durationMillis,
                            TvContentRating.UNRATED.flattenToString(),
                            data,
                        ),
                    )
                }
            }
        val uri = android.net.Uri.parse("content://android.media.tv/channel/1")
        NativeAribSiParser().use { parser ->
            val baseline = parser.livePlaybackSnapshot().programs
            for (timing in listOf(0L to event.durationMillis, event.startTimeMillis to 0L)) {
                val present =
                    event.copy(
                        timingState = com.maleicacid.tvinput.aribsi.EitTimingState.UNDEFINED_TIME,
                        startTimeMillis = timing.first,
                        durationMillis = timing.second,
                        source = event.source.copy(tableId = 0x4e, version = 1, sectionNumber = 0),
                    )
                val snapshot = baseline.copy(events = listOf(present), eitInstances = listOf(eitInstance(key)))
                val result =
                    resolver.resolveDetailed(
                        uri,
                        key,
                        snapshot.events,
                        AribRatingMapper.BroadcastProfile.BS_CS,
                        event.startTimeMillis + 1,
                        resolver.eitAuthority(snapshot, key),
                    ) as CurrentProgramRatingResolver.ResolveResult.Ratings
                check(result.ratingSet.source == CurrentProgramRatingResolver.Source.LATEST_EIT_CACHE && queries == 0)
                check(result.ratingSet.eventId == event.eventId && result.ratingSet.serviceKey == key)
                check(result.ratingSet.startTimeMillis == null && result.ratingSet.endTimeMillis == null)
                check(
                    result.ratingSet.ratings.single() ==
                        AribRatingMapper.toTvContentRating(
                            event.descriptors.parentalRatings.single(),
                            AribRatingMapper.BroadcastProfile.BS_CS,
                        ),
                )
                check(!result.ratingSet.acceptsTemporaryUnblock(result.ratingSet.ratings.single()))
                val unrated = present.copy(descriptors = AribEventDescriptors())
                val noRating =
                    resolver.resolveDetailed(
                        uri,
                        key,
                        listOf(unrated),
                        AribRatingMapper.BroadcastProfile.BS_CS,
                        event.startTimeMillis + 1,
                        resolver.eitAuthority(snapshot.copy(events = listOf(unrated)), key),
                    ) as CurrentProgramRatingResolver.ResolveResult.Ratings
                check(noRating.ratingSet.ratingsForBlocking() == listOf(TvContentRating.UNRATED) && queries == 0)
            }
            val partial =
                resolver.resolveDetailed(
                    uri,
                    key,
                    emptyList(),
                    AribRatingMapper.BroadcastProfile.BS_CS,
                    event.startTimeMillis + 1,
                    resolver.eitAuthority(baseline, key),
                ) as CurrentProgramRatingResolver.ResolveResult.Ratings
            check(partial.ratingSet.source == CurrentProgramRatingResolver.Source.TV_PROVIDER_CURRENT_PROGRAM && queries == 1)
        }
    }

    @Test fun invalidCurrentPolicyClosesCasFiltersAndRejectsLateSections() {
        val pmt = TsPid(0x100)
        val ecm = TsPid(0x123)
        val emm = TsPid(0x1ee)
        val metadata =
            listOf(
                com.maleicacid.tvinput.aribsi
                    .CaMetadata(key, 5, ecm, null, TsPid(0x101)),
                com.maleicacid.tvinput.aribsi
                    .CaMetadata(null, 5, null, emm, null),
            )
        val valid =
            semanticFacts(requiresCas = true).let {
                it.copy(smd = it.smd.copy(broadcastSystem = BroadcastSystem.ISDB_T))
            }
        val invalid =
            listOf(
                valid.copy(caDescriptorsResolved = false),
                valid.copy(smd = valid.smd.copy(broadcastSystem = BroadcastSystem.ISDB_S_BS)),
                valid.copy(serviceType = 0xa1),
            )
        for (facts in invalid) {
            val activeEcm = linkedSetOf<TsPid>()
            val activeEmm = linkedSetOf<TsPid>()
            val opened = mutableListOf<TsPid>()
            val closed = mutableListOf<TsPid>()

            fun apply(nextFacts: ServiceSemanticFacts) {
                val decision =
                    com.maleicacid.tvinput.aribsi.ServicePolicyEvaluator.evaluate(
                        nextFacts,
                        expectedSmdBroadcastSystem = BroadcastSystem.ISDB_T,
                    )
                val accepted = SectionFilterPolicy.metadataForCasDecision(decision.casDecisionReady, metadata)
                for ((current, next) in listOf(
                    activeEcm to accepted.mapNotNull { it.ecmPid }.toSet(),
                    activeEmm to accepted.mapNotNull { it.emmPid }.toSet(),
                )) {
                    SectionFilterPolicy.replaceDynamicPids(
                        current,
                        next,
                        close = { closed += it },
                        open = {
                            opened += it
                            true
                        },
                        isOpen = { it in current },
                    )
                }
            }
            apply(facts)
            check(opened.isEmpty())
            apply(valid)
            check(activeEcm == setOf(ecm) && activeEmm == setOf(emm))
            apply(facts)
            check(closed.toSet() == setOf(ecm, emm) && activeEcm.isEmpty() && activeEmm.isEmpty())
            var si = 0
            for (pid in listOf(ecm, emm, pmt)) {
                SectionFilterPolicy.dispatchSection(
                    pid,
                    setOf(pmt),
                    activeEcm,
                    activeEmm,
                    onSi = { si++ },
                    onEcm = { error("closed ECM delivered") },
                    onEmm = { error("closed EMM delivered") },
                )
            }
            check(si == 1)
            apply(valid)
            check(opened.count { it == ecm } == 2 && opened.count { it == emm } == 2)
        }
    }

    @Test
    fun unresolvedServiceTypeRemainsPendingUntilSiFactsResolve() {
        val ready = semanticFacts()
        val incomplete =
            ready.copy(
                serviceType = null,
                missingComponents = listOf("NO_SDT", "NO_NIT"),
                semanticDiagnostics = listOf("SERVICE_TYPE_UNRESOLVED"),
            )
        val policy = com.maleicacid.tvinput.aribsi.ServicePolicyEvaluator
        val pending = policy.evaluate(incomplete)
        check(pending.state == com.maleicacid.tvinput.aribsi.ServicePolicyState.PENDING)
        check(!pending.registrationReady && "SERVICE_TYPE_UNRESOLVED" in pending.reasons)
        check("UNSUPPORTED_SERVICE_TYPE" !in pending.reasons)
        val renamedDiagnostic =
            policy.evaluate(
                incomplete.copy(missingComponents = listOf("UNSUPPORTED_SERVICE_TYPE", "UNDEFINED_BROADCAST_CLASS")),
            )
        check(renamedDiagnostic.state == pending.state)
        check(
            policy.evaluate(ready.copy(semanticDiagnostics = renamedDiagnostic.reasons)).state ==
                com.maleicacid.tvinput.aribsi.ServicePolicyState.READY,
        )

        val resolved = policy.evaluate(ready)
        check(resolved.state == com.maleicacid.tvinput.aribsi.ServicePolicyState.READY)
        val unsupported = policy.evaluate(ready.copy(serviceType = 0xa1))
        check(unsupported.state == com.maleicacid.tvinput.aribsi.ServicePolicyState.UNSUPPORTED)
        check("UNSUPPORTED_SERVICE_TYPE" in unsupported.reasons)
        val unsupportedSmd =
            policy.evaluate(
                ready.copy(
                    smd = ready.smd.copy(semanticState = SmdSemanticState.UNSUPPORTED_BROADCAST_SYSTEM),
                ),
            )
        check(unsupportedSmd.state == com.maleicacid.tvinput.aribsi.ServicePolicyState.UNSUPPORTED)
        check(!unsupportedSmd.registrationReady && !MaleicacidLiveSession.initialLiveSiPending(unsupportedSmd))
        check("UNSUPPORTED_BROADCAST_SYSTEM" in unsupportedSmd.reasons)
        val missingSmd =
            policy.evaluate(
                ready.copy(smd = ready.smd.copy(semanticState = SmdSemanticState.UNDETERMINED_SMD)),
            )
        check(missingSmd.state == com.maleicacid.tvinput.aribsi.ServicePolicyState.PENDING)
    }

    @Test fun registrationSelectionAndOneSegProjectionShareStaticFacts() {
        val video = es(TsPid(0x101), 0x1b).copy(codecKind = com.maleicacid.tvinput.aribsi.ElementaryStreamKind.VIDEO)
        val audio = es(TsPid(0x102), 0x0f).copy(codecKind = com.maleicacid.tvinput.aribsi.ElementaryStreamKind.AUDIO)
        val badAudio =
            listOf(
                audio.copy(streamType = 0x1c, codec = "MPEG-4-Audio"),
                audio.copy(codec = "HE-AAC-v2"),
                audio.copy(codec = "MPEG-4-ALS"),
                audio.copy(codec = "MPEG-4-Audio"),
                audio.copy(codecFacts = audio.codecFacts.copy(resolved = false)),
            )
        for (stream in badAudio) {
            check(TunerSelectionPolicy.selectAudio(listOf(stream)) == null)
            val rejected = ServicePolicyEvaluator.evaluate(semanticFacts(0x02, listOf(stream)))
            check(rejected.state == ServicePolicyState.UNSUPPORTED && "NO_AUDIO_ES" !in rejected.reasons)
            check(!rejected.registrationReady && "NO_SUPPORTED_AUDIO_CODEC" in rejected.reasons)
            check(ServicePolicyEvaluator.evaluate(semanticFacts(0x01, listOf(video, stream))).registrationReady)
        }
        val missingAudio = ServicePolicyEvaluator.evaluate(semanticFacts(0x02, emptyList()))
        check(missingAudio.state == ServicePolicyState.PENDING && "NO_AUDIO_ES" in missingAudio.reasons)
        check("NO_SUPPORTED_AUDIO_CODEC" !in missingAudio.reasons)
        for (stream in listOf(
            video.copy(codecFacts = video.codecFacts.copy(resolved = false)),
            video.copy(
                codecFacts =
                    video.codecFacts.copy(
                        avc =
                            com.maleicacid.tvinput.aribsi
                                .AribAvcSignaling(100, 3, 40),
                    ),
            ),
        )) {
            check(TunerSelectionPolicy.selectVideo(listOf(stream)) == null)
            val rejected = ServicePolicyEvaluator.evaluate(semanticFacts(elementaryStreams = listOf(stream)))
            check(!rejected.registrationReady && "NO_SUPPORTED_VIDEO_CODEC" in rejected.reasons)
        }
        check(ServicePolicyEvaluator.evaluate(semanticFacts(0x02, listOf(audio))).state == ServicePolicyState.READY)
        assertOneSegRegistrationAndProjection(video, audio)
        check(TunerSelectionPolicy.selectVideo(listOf(video)) == video) // descriptor不在時はSPS到着後にruntime検証
    }

    private fun assertOneSegRegistrationAndProjection(
        video: AribElementaryStream,
        audio: AribElementaryStream,
    ) {
        val oneSegFacts = semanticFacts(0xc0, listOf(video, audio)).copy(partialReception = true)
        check(
            com.maleicacid.tvinput.aribsi.ServicePolicyEvaluator
                .evaluate(oneSegFacts)
                .registrationReady,
        )
        check(
            !com.maleicacid.tvinput.aribsi.ServicePolicyEvaluator
                .evaluate(oneSegFacts.copy(partialReception = false))
                .registrationReady,
        )
        val oneSegChannel =
            ChannelRecord(
                key,
                0xc0,
                "101",
                "1seg",
                FrequencyHz(473_142_857L),
                casFactsCanonicalJson = testCasFacts(false),
                partialReception = true,
            )
        val store = FakeStore()
        val publication =
            TvProviderWriter("input.test", store, testOnly = true)
                .upsertChannels(listOf(oneSegChannel))
        check(publication.failures.isEmpty())
        check(publication.inserted == 1)
        val oneSegValues = store.channels.values.single()
        check(oneSegValues.getAsString(TvContract.Channels.COLUMN_TYPE) == TvContract.Channels.TYPE_1SEG)
        check(oneSegValues.getAsInteger(TvContract.Channels.COLUMN_BROWSABLE) == 0)

        val selection =
            TunerController.AvStreamSelection(
                serviceKey = key,
                pcrPid = TsPid(0x100),
                video = video,
                audio = audio,
            )
        // scan登録できるワンセグは、同じPartial Reception factで再生も許可する。
        check(!PlaybackPolicy.shouldRejectSelection(0xc0, selection, partialReception = oneSegFacts.partialReception))
        // service_type=0xC0だけではワンセグと推定せず、映像ES欠落も許容しない。
        check(PlaybackPolicy.shouldRejectSelection(0xc0, selection, partialReception = false))
        check(PlaybackPolicy.shouldRejectSelection(0xc0, selection.copy(video = null), partialReception = true))
        check(PlaybackPolicy.shouldRejectSelection(0x03, selection, partialReception = true))
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun livePolicyRejectsUnresolvedCaUnknownServiceAndDeliveryMismatch() {
        NativeAribSiParser().use { parser ->
            val initial = parser.livePlaybackSnapshot()
            val clear = semanticFacts().let { it.copy(smd = it.smd.copy(broadcastSystem = BroadcastSystem.ISDB_T)) }

            fun snapshot(facts: ServiceSemanticFacts) =
                initial.copy(
                    semanticFactsByServiceKey = mapOf(key to facts),
                    programs = initial.programs.copy(discoveryProfile = SiDiscoveryProfile.ISDB_T),
                )
            val policy = com.maleicacid.tvinput.aribsi.ServicePolicyEvaluator
            check(policy.evaluateLive(snapshot(clear), key).clearLivePlaybackStaticallyEligible)
            val unresolved = policy.evaluateLive(snapshot(clear.copy(freeCaMode = true, caDescriptorsResolved = false)), key)
            check(unresolved.registrationReady && !unresolved.casDecisionReady && !unresolved.clearLivePlaybackStaticallyEligible)
            check("CA_DESCRIPTOR_UNRESOLVED" in unresolved.reasons)
            val scrambled = policy.evaluateLive(snapshot(clear.copy(requiresCas = true, freeCaMode = true)), key)
            check(scrambled.registrationReady && scrambled.casDecisionReady && !scrambled.clearLivePlaybackStaticallyEligible)
            for (facts in listOf(
                clear.copy(serviceType = 0xa1),
                clear.copy(
                    smd =
                        clear.smd.copy(
                            broadcastSystem = BroadcastSystem.ISDB_S_BS,
                        ),
                ),
            )) {
                val rejected = policy.evaluateLive(snapshot(facts), key)
                check(!rejected.registrationReady && !rejected.clearLivePlaybackStaticallyEligible)
            }
            check(!policy.evaluateLive(null, key).registrationReady)
            val pids = initial.copy(pmtPids = mapOf(key to TsPid(0x100), otherKey to TsPid(0x200)))
            check(pids.pmtPidsFor(key) == setOf(TsPid(0x100)))
            check(pids.pmtPidsFor(ServiceKey(1, 2, 3)).isEmpty())
        }
    }

    @Test
    fun r52CasRequirementRemainsSeparateFromRuntimeKeyLinkage() {
        val policy = com.maleicacid.tvinput.aribsi.ServicePolicyEvaluator
        val clear = semanticFacts()
        val scrambled = policy.evaluate(clear.copy(requiresCas = true, freeCaMode = true))
        check(scrambled.registrationReady && scrambled.casDecisionReady)
        check(scrambled.requiresCas)
        check(!scrambled.clearLivePlaybackStaticallyEligible)
        check(!scrambled.livePlaybackEligible(false))
        check(scrambled.livePlaybackEligible(true))
        check("CAS_NOT_IMPLEMENTED" !in scrambled.reasons && "CAS_REQUIRED" !in scrambled.reasons)

        // キー結合準備だけが成功しても、SIのCA解析未完了を成功へ丸めない。
        val unresolved =
            policy.evaluate(clear.copy(requiresCas = true, freeCaMode = true, caDescriptorsResolved = false))
        check(unresolved.registrationReady && !unresolved.casDecisionReady)
        check(!unresolved.livePlaybackEligible(true))
        check("CA_DESCRIPTOR_UNRESOLVED" in unresolved.reasons)

        val clearDecision = policy.evaluate(clear)
        check(!clearDecision.requiresCas)
        check(clearDecision.livePlaybackEligible(false))
    }

    // 一つの契約の試験集合・時系列を保持し、検証シナリオを分断しない。
    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("LongMethod", "MaxLineLength")
    @Test
    fun authoritativeEmptyDoesNotReviveProviderRowButPartialEitUsesIt() {
        val event = aribEvent()
        val record =
            EventModelMapper()
                .toProgramRecords(
                    listOf(event),
                    semanticFactsByServiceKey = mapOf(key to semanticFacts()),
                    profile = SiDiscoveryProfile.ISDB_T,
                ).single()
        val data = programProviderDataForTest(record).toByteArray()
        var queries = 0
        val resolver =
            CurrentProgramRatingResolver { _, columns, _, _, _ ->
                queries++
                android.database.MatrixCursor(columns).apply {
                    addRow(
                        arrayOf(
                            7L,
                            event.eventId,
                            event.startTimeMillis,
                            event.startTimeMillis + event.durationMillis,
                            TvContentRating.UNRATED.flattenToString(),
                            data,
                        ),
                    )
                }
            }
        NativeAribSiParser().use { parser ->
            val unobserved = parser.livePlaybackSnapshot().programs
            val following =
                event.copy(
                    eventId = 2,
                    startTimeMillis = event.startTimeMillis + event.durationMillis,
                    source = event.source.copy(tableId = 0x4e, version = 1, sectionNumber = 1, lastSectionNumber = 1),
                )
            val empty =
                unobserved.copy(
                    events = listOf(following),
                    eitInstances = listOf(eitInstance(key)),
                    authoritativeProgramKeysByService = mapOf(key to setOf("following-key")),
                )
            val uri = android.net.Uri.parse("content://android.media.tv/channel/1")
            val absent =
                resolver.resolveDetailed(
                    uri,
                    key,
                    empty.events,
                    AribRatingMapper.BroadcastProfile.BS_CS,
                    event.startTimeMillis + 1,
                    resolver.eitAuthority(empty, key),
                )
            check(absent is CurrentProgramRatingResolver.ResolveResult.Ratings)
            check(absent.ratingSet.source == CurrentProgramRatingResolver.Source.UNRATED_FALLBACK)
            check(absent.ratingSet.eventId == null && queries == 0)
            val missingPresent =
                empty.copy(
                    eitInstances =
                        listOf(
                            eitInstance(
                                key,
                            ).copy(receivedSections = listOf(1), missingSections = listOf(0), safeSections = listOf(1), complete = false),
                        ),
                )
            val partial =
                resolver.resolveDetailed(
                    uri,
                    key,
                    missingPresent.events,
                    AribRatingMapper.BroadcastProfile.BS_CS,
                    event.startTimeMillis + 1,
                    resolver.eitAuthority(missingPresent, key),
                )
            check(partial is CurrentProgramRatingResolver.ResolveResult.Ratings)
            check(partial.ratingSet.source == CurrentProgramRatingResolver.Source.TV_PROVIDER_CURRENT_PROGRAM)
            check(partial.ratingSet.eventId == event.eventId && queries == 1)
            val unknown = CurrentProgramRatingResolver.EitAuthority.Unconfirmed
            for (instance in listOf(
                eitInstance(key).copy(inconsistent = true),
                eitInstance(key).copy(safeSections = listOf(1)),
                eitInstance(key).copy(currentNextIndicator = false),
                eitInstance(otherKey),
            )) {
                check(resolver.eitAuthority(empty.copy(eitInstances = listOf(instance)), key) == unknown)
            }
            val present = following.copy(source = following.source.copy(sectionNumber = 0))
            check(
                resolver.eitAuthority(empty.copy(events = listOf(present)), key) ==
                    CurrentProgramRatingResolver.EitAuthority.PresentObserved(present),
            )
            check(
                resolver.eitAuthority(empty.copy(events = emptyList()), key) ==
                    CurrentProgramRatingResolver.EitAuthority.AuthoritativeEmpty,
            )
        }
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun bootCollectionWaitsForEveryFixedServiceEitInstance() {
        val requirements =
            SiCollectionRequirements(
                ChannelScanController.PublishMode.BOOT_EPG_SYNC,
                SiDiscoveryProfile.ISDB_T,
                setOf(key, otherKey),
            )
        val pf = collectionSnapshot(listOf(key, otherKey))
        val schedules = pf.eitInstances.map { it.copy(tableId = 0x50) }
        val snapshot = pf.copy(eitInstances = pf.eitInstances + schedules)
        val newVersion = schedules.last().copy(version = 2, complete = false, receivedSections = listOf(0), missingSections = listOf(1))
        val finalStatus = requirements.evaluate(snapshot.copy(eitInstances = pf.eitInstances + schedules.first() + newVersion))
        check(finalStatus.missing.single().component == "EIT_SCHEDULE_ACTUAL")
        check(
            ChannelScanController.finalizeSiCollectionOutcome(
                ChannelScanController.SiCollectionOutcome.COMPLETE,
                finalStatus.complete,
                2,
            ) == ChannelScanController.SiCollectionOutcome.TIMEOUT_PARTIAL,
        )
        check(!requirements.evaluate(snapshot.copy(eitInstances = schedules + eitInstance(key))).complete)
        check(requirements.evaluate(snapshot).complete)
        val unsafe = snapshot.eitInstances.map { if (it.tableId == 0x4e && it.serviceKey == key) it.copy(safeSections = listOf(0)) else it }
        check(
            requirements
                .evaluate(snapshot.copy(eitInstances = unsafe))
                .missing
                .single()
                .component == "EIT_PF_ACTUAL",
        )
        val announced =
            pf.semanticFactsByServiceKey.mapValues { (service, facts) ->
                facts.copy(eitPresentFollowing = service == key, eitSchedule = service == otherKey)
            }
        val declared = pf.copy(semanticFactsByServiceKey = announced, eitInstances = listOf(eitInstance(key), schedules.last()))
        check(requirements.evaluate(declared).complete)
        check(requirements.servicesWithoutRequestedEit(declared).isEmpty())
        val missingSchedule = requirements.evaluate(declared.copy(eitInstances = listOf(eitInstance(key)))).missing.single()
        check(missingSchedule.component == "EIT_SCHEDULE_ACTUAL" && missingSchedule.sid == otherKey.serviceId)
        val other = eitInstance(otherKey)
        for (invalid in listOf(other.copy(inconsistent = true), other.copy(currentNextIndicator = false))) {
            val updated = snapshot.copy(eitInstances = schedules + eitInstance(key) + invalid)
            check(!requirements.evaluate(updated).complete)
        }
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun collectionRejectsMissingSiRowsAndMissingTargetFacts() {
        val requirements =
            SiCollectionRequirements(
                ChannelScanController.PublishMode.BOOT_EPG_SYNC,
                SiDiscoveryProfile.ISDB_T,
                setOf(key),
            )
        val snapshot = collectionSnapshot(listOf(key))
        for (component in listOf("PAT", "SDT", "NIT", "PMT")) {
            check(
                !requirements
                    .evaluate(
                        snapshot.copy(tableRequirements = snapshot.tableRequirements.filter { it.component != component }),
                    ).complete,
            )
        }
        check(!requirements.evaluate(snapshot.copy(semanticFactsByServiceKey = emptyMap())).complete)
        val unrelated = collectionSnapshot(listOf(otherKey))
        check(!requirements.evaluate(unrelated).complete)

        val facts = snapshot.semanticFactsByServiceKey.getValue(key)
        val silent =
            snapshot.copy(
                eitInstances = emptyList(),
                semanticFactsByServiceKey = mapOf(key to facts.copy(eitPresentFollowing = false, eitSchedule = false)),
            )
        check(requirements.evaluate(silent).complete)
        val withoutEit = requirements.servicesWithoutRequestedEit(silent)
        check(withoutEit == setOf(key))
        val scan = ChannelScanController.ScanResult(1, 0, emptyList(), servicesWithoutRequestedEit = withoutEit)
        check(scan.committedServiceKeys.isEmpty() && scan.coversEpgTargets(setOf(key)))
        check(!scan.coversEpgTargets(setOf(key, otherKey)))
        check(scan.copy(committedServiceKeys = setOf(otherKey)).coversEpgTargets(setOf(key, otherKey)))
        val unobserved = silent.copy(semanticFactsByServiceKey = mapOf(key to facts))
        check(requirements.servicesWithoutRequestedEit(unobserved).isEmpty() && !requirements.evaluate(unobserved).complete)
        check(requirements.servicesWithoutRequestedEit(silent.copy(actualTransports = emptySet())).isEmpty())
        val pending = silent.semanticFactsByServiceKey.getValue(key).copy(pmtParsed = false)
        val pendingPmt =
            silent.copy(
                semanticFactsByServiceKey = mapOf(key to pending),
                tableRequirements = silent.tableRequirements.filter { it.component != "PMT" },
            )
        check(requirements.servicesWithoutRequestedEit(pendingPmt) == setOf(key) && requirements.evaluate(pendingPmt).complete)
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun setupCollectionUsesActualTransportAndProfileSupplementalTables() {
        val snapshot = collectionSnapshot(listOf(key)).copy(eitInstances = emptyList())
        val setup = SiCollectionRequirements(ChannelScanController.PublishMode.SETUP_SCAN, SiDiscoveryProfile.ISDB_T)
        check(setup.evaluate(snapshot).complete)
        val unrelated = TableRequirementStatus("SDT", 99, 100, null, true, false)
        val optional = TableRequirementStatus("BAT", null, null, null, false, false)
        check(setup.evaluate(snapshot.copy(tableRequirements = snapshot.tableRequirements + listOf(unrelated, optional))).complete)
        check(!setup.evaluate(snapshot.copy(actualTransports = emptySet())).complete)
        val bs = SiCollectionRequirements(ChannelScanController.PublishMode.SETUP_SCAN, SiDiscoveryProfile.BS)
        check(!bs.evaluate(snapshot).complete)
        val supplement = TableRequirementStatus("SDT-other", 4, 0x4020, null, true, true)
        check(bs.evaluate(snapshot.copy(tableRequirements = snapshot.tableRequirements + supplement)).complete)
    }

    @Test fun physicalScanKeyDoesNotSplitServicesByDisplayNumber() {
        val first = JapanIsdbScanPlan.isdbtUhf13To62().first()
        check(first.tuneKey == first.copy(displayChannel = "102", physicalChannel = null).tuneKey)
        check(first.tuneKey != first.copy(frequencyHz = FrequencyHz(first.frequencyHz.value + 6_000_000L)).tuneKey)
    }

    private fun eitInstance(serviceKey: ServiceKey) =
        EitInstanceState(
            serviceKey,
            0x4e,
            1,
            true,
            1,
            listOf(0, 1),
            emptyList(),
            listOf(0, 1),
            true,
            false,
        )

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    private fun collectionSnapshot(keys: List<ServiceKey>): ServiceRegistrationSnapshot {
        val rows = mutableListOf(TableRequirementStatus("PAT", null, null, null, true, true))
        for (transport in keys.map { TransportKey(it.originalNetwork, it.transportStream) }.distinct()) {
            for (component in listOf("SDT", "NIT")) {
                rows +=
                    TableRequirementStatus(
                        component,
                        transport.originalNetworkId,
                        transport.transportStreamId,
                        null,
                        true,
                        true,
                    )
            }
        }
        for (service in keys) {
            rows +=
                TableRequirementStatus("PMT", service.originalNetworkId, service.transportStreamId, service.serviceId, true, true)
        }
        return ServiceRegistrationSnapshot(
            0,
            rows,
            keys.map { AribService(serviceKey = it, name = "試験サービス", pcrPid = TsPid(0x100), freeCaMode = false, streams = emptyList()) },
            keys.mapTo(linkedSetOf()) { TransportKey(it.originalNetwork, it.transportStream) },
            emptyList(),
            keys.associateWith { semanticFacts().copy(serviceKey = it, eitLayerFlags = 4) },
            emptyList(),
            keys.map(::eitInstance),
        )
    }

    @Test fun frameworkSessionAttributionAndSignalEventsDoNotUseFallback() {
        val sessionId = "framework-session-123"
        check(TunerController.normalizedTvInputSessionId(sessionId) == sessionId)
        check(TunerController.normalizedTvInputSessionId(null) == null)
        check(TunerController.normalizedTvInputSessionId("") == null)
        check(TunerController.isSignalUnavailableTuneEvent(OnTuneEventListener.SIGNAL_NO_SIGNAL))
        check(TunerController.isSignalUnavailableTuneEvent(OnTuneEventListener.SIGNAL_LOST_LOCK))
        check(!TunerController.isSignalUnavailableTuneEvent(OnTuneEventListener.SIGNAL_LOCKED))
    }

    @Test fun hevcOnlyServiceIsR52VideoCandidate() {
        check(TunerSelectionPolicy.isSupportedVideoStreamType(0x24))
        check(TunerSelectionPolicy.selectVideo(listOf(es(TsPid(0x120), 0x24)))?.streamType == 0x24)
    }

    @Test fun h264AndMpeg2RemainR51VideoCandidates() {
        check(TunerSelectionPolicy.isSupportedVideoStreamType(0x02))
        check(TunerSelectionPolicy.isSupportedVideoStreamType(0x1b))
        check(TunerSelectionPolicy.selectVideo(listOf(es(TsPid(0x100), 0x1b)))?.streamType == 0x1b)
        check(TunerSelectionPolicy.selectVideo(listOf(es(TsPid(0x101), 0x02)))?.streamType == 0x02)
    }

    @Test fun hevcMetadataStaysSeparateFromPlaybackClaimsAfterR52Selection() {
        check(!AribComponentProjectionPolicy.isR51PlaybackSupportedVideoCodec(0x24))
        val service =
            AribService(
                serviceKey = key,
                name = "HEVC service",
                pcrPid = TsPid(0x100),
                freeCaMode = false,
                streams =
                    listOf(
                        es(TsPid(0x120), 0x24, componentTag = 1).copy(
                            codec = "HEVC",
                            codecKind = com.maleicacid.tvinput.aribsi.ElementaryStreamKind.VIDEO,
                        ),
                    ),
            )
        val components = org.json.JSONObject(AribComponentProjectionPolicy.toComponentsObjectForService(service))
        val video = components.getJSONArray("video").getJSONObject(0)
        check(video.getString("codec") == "HEVC")
        check(video.getString("parseStatus") == "OK")
        check(!video.has("diagnosticCode"))
        check(!video.has("r51PlaybackSupported"))
        check(!video.has("liveViewableClaim"))
        val providerData =
            org.json.JSONObject(
                programProviderDataForTest(
                    EventModelMapper()
                        .toProgramRecords(
                            listOf(aribEvent().withComponents(componentsFromJson(components))),
                            semanticFactsByServiceKey =
                                mapOf(key to semanticFacts()),
                            profile = SiDiscoveryProfile.ISDB_T,
                        ).single(),
                ),
            )
        val providerVideo = providerData.getJSONObject("components").getJSONArray("video").getJSONObject(0)
        check(providerVideo.getString("codec") == "HEVC")
        check(!providerVideo.has("r51PlaybackSupported"))
        check(!providerVideo.has("liveViewableClaim"))
        check(TunerSelectionPolicy.selectVideo(service.streams)?.streamType == 0x24)
        val bsSeed = JapanIsdbScanPlan.isdbsBsBands().first()
        check(bsSeed.streamSelector == com.maleicacid.tvinput.common.StreamSelector.NONE)
        val discoveredBs = JapanIsdbScanPlan.explicitBsCandidatesFromScan(bsSeed, listOf(18803, 18803, 0xffff, -1))
        check(discoveredBs.size == 1)
        check(discoveredBs.single().streamSelector.value == 18803)
        check(JapanIsdbScanPlan.explicitBsCandidatesFromScan(bsSeed, emptyList()).isEmpty())
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun unsupportedAudioCodecMetadataDoesNotMakePlaybackUnsupportedWhenVideoIsSupported() {
        check(!AribComponentProjectionPolicy.isR51PlaybackSupportedAudioCodec(0x11))
        val service =
            AribService(
                serviceKey = key,
                name = "H264 with LATM audio",
                pcrPid = TsPid(0x100),
                freeCaMode = false,
                streams =
                    listOf(
                        es(TsPid(0x101), 0x1b),
                        es(TsPid(0x111), 0x11, componentTag = 2, language = "jpn").copy(
                            codec = "MPEG-4-AAC-LATM",
                            codecKind = com.maleicacid.tvinput.aribsi.ElementaryStreamKind.AUDIO,
                        ),
                    ),
            )
        val components = org.json.JSONObject(AribComponentProjectionPolicy.toComponentsObjectForService(service))
        val audio = components.getJSONArray("audio").getJSONObject(0)
        check(audio.getString("codec") == "MPEG-4-AAC-LATM")
        check(audio.getString("parseStatus") == "OK")
        check(!audio.has("r51PlaybackSupported"))
        val providerData =
            org.json.JSONObject(
                programProviderDataForTest(
                    EventModelMapper()
                        .toProgramRecords(
                            listOf(aribEvent().withComponents(componentsFromJson(components))),
                            semanticFactsByServiceKey =
                                mapOf(key to semanticFacts()),
                            profile = SiDiscoveryProfile.ISDB_T,
                        ).single(),
                ),
            )
        val providerAudio = providerData.getJSONObject("components").getJSONArray("audio").getJSONObject(0)
        check(providerAudio.getString("codec") == "MPEG-4-AAC-LATM")
        check(!providerAudio.has("r51PlaybackSupported"))
        check(AudioTrackMetadataPolicy.encodingForPmtStreamType(0x0f) == android.media.MediaFormat.MIMETYPE_AUDIO_AAC)
        val typedAudioMetadata =
            AudioTrackMetadataPolicy.project(
                0x0f,
                null,
                AribComponentEntry(
                    esPid = null,
                    channelCount = 6,
                    sampleRateHz = 48_000,
                    audioDescription = true,
                    hardOfHearing = false,
                    parseStatus = com.maleicacid.tvinput.aribsi.SiParseStatus.OK,
                ),
            )
        check(typedAudioMetadata.channelCount == 6)
        check(typedAudioMetadata.sampleRateHz == 48_000)
        check(typedAudioMetadata.audioDescription)
        check(!typedAudioMetadata.hardOfHearing)
        check(TunerSelectionPolicy.selectVideo(service.streams)?.streamType == 0x1b)
        check(!TunerSelectionPolicy.isSupportedAudioStreamType(0x11))
    }

    @Test fun mixedH264AndHevcUsesTheSameComponentPriority() {
        val selected = TunerSelectionPolicy.selectVideo(listOf(es(TsPid(0x200), 0x24), es(TsPid(0x201), 0x1b)))
        check(selected?.streamType == 0x24)
    }

    @Test fun validEitComponentsArePreservedWithOrWithoutMatchingPmtTags() {
        val videoComponent =
            AribComponentEntry(
                esPid = null,
                streamContent = 0x01,
                componentTag = 7,
                componentType = 0xb3,
                language = "jpn",
                text = "video descriptor text",
                sourceDescriptor = "component_descriptor",
                parseStatus = com.maleicacid.tvinput.aribsi.SiParseStatus.OK,
            )
        val audioComponent =
            AribComponentEntry(
                esPid = null,
                streamContent = 0x02,
                componentTag = 8,
                componentType = 0x03,
                language = "jpn",
                simulcastGroupTag = 7,
                samplingRate = 7,
                text = "audio descriptor text",
                sampleRateHz = 48_000,
                sourceDescriptor = "audio_component_descriptor",
                parseStatus = com.maleicacid.tvinput.aribsi.SiParseStatus.OK,
            )
        val eventComponents = AribComponents(video = listOf(videoComponent), audio = listOf(audioComponent))
        val merged = AribComponentProjectionPolicy.mergeEventAndServiceComponents(eventComponents, AribComponents())
        check(merged == eventComponents)

        val pmtVideo = AribComponentEntry(esPid = TsPid(0x101), streamType = 0x1b, componentTag = 7, codec = "H.264")
        val pmtAudio = AribComponentEntry(esPid = TsPid(0x102), streamType = 0x0f, componentTag = 8, codec = "AAC")
        val matched =
            AribComponentProjectionPolicy.mergeEventAndServiceComponents(
                eventComponents = eventComponents,
                serviceComponents = AribComponents(video = listOf(pmtVideo), audio = listOf(pmtAudio)),
            )
        check(matched.video.single() == videoComponent.copy(esPid = TsPid(0x101), streamType = 0x1b, codec = "H.264"))
        check(matched.audio.single() == audioComponent.copy(esPid = TsPid(0x102), streamType = 0x0f, codec = "AAC"))

        val program =
            EventModelMapper()
                .toProgramRecords(
                    listOf(aribEvent().withComponents(merged)),
                    semanticFactsByServiceKey = mapOf(key to semanticFacts()),
                    profile = SiDiscoveryProfile.ISDB_T,
                ).single()
        val providerData = JSONObject(programProviderDataForTest(program))
        val providerVideo = providerData.getJSONObject("components").getJSONArray("video").getJSONObject(0)
        check(providerVideo.isNull("esPid"))
        check(providerVideo.isNull("streamType"))
        check(providerVideo.isNull("codec"))
        check(providerVideo.getInt("componentTag") == 7)
        check(providerVideo.getString("sourceDescriptor") == "component_descriptor")
    }

    @Test fun audioOnlyServiceTypeAcceptsSupportedAudioWithoutVideo() {
        val selection =
            TunerController.AvStreamSelection(
                serviceKey = key,
                pcrPid = TsPid(0x100),
                video = null,
                audio = es(TsPid(0x110), 0x0f),
            )
        check(!TunerSelectionPolicy.hasSupportedVideo(listOf(es(TsPid(0x110), 0x0f))))
        check(!PlaybackPolicy.shouldRejectSelection(0x02, selection))
        check(PlaybackPolicy.shouldRejectSelection(0x01, selection))
    }

    @Test fun hevcOnlyServiceReachesDecoderCapabilitySelection() {
        val streams = listOf(es(TsPid(0x120), 0x24))
        val selection =
            TunerController.AvStreamSelection(
                serviceKey = key,
                pcrPid = TsPid(0x100),
                video = TunerSelectionPolicy.selectVideo(streams),
                audio = null,
            )
        check(TunerSelectionPolicy.hasSupportedVideo(streams))
        check(!PlaybackPolicy.shouldRejectSelection(0x01, selection))
    }

    @Test fun supportedAribRawRatingConvertsToTvContentRatingString() {
        val flattened =
            AribRatingMapper.toTvContentRatingString(
                AribParentalRating("JPN", 12),
                AribRatingMapper.BroadcastProfile.BS_CS,
            )
        check(flattened != null)
        check(flattened!!.contains(AribRatingMapper.DOMAIN))
        check(flattened.contains("ISDB"))
        check(flattened.contains("ISDB_15"))
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun isdbRawRatingBoundaryValuesAreProjected() {
        check(
            requireNotNull(
                AribRatingMapper.toTvContentRatingString(AribParentalRating("JPN", 1), AribRatingMapper.BroadcastProfile.BS_CS),
            ).contains("ISDB_4"),
        )
        check(
            requireNotNull(
                AribRatingMapper.toTvContentRatingString(AribParentalRating("JPN", 17), AribRatingMapper.BroadcastProfile.BS_CS),
            ).contains("ISDB_20"),
        )
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun explicitAribExceptionalRatingUsesProductDomainInsteadOfUnrated() {
        listOf(0x12, 0x15, 0x63, 0xff).forEach { raw ->
            val flattened =
                requireNotNull(
                    AribRatingMapper.toTvContentRatingString(AribParentalRating("JPN", raw), AribRatingMapper.BroadcastProfile.BS_CS),
                )
            check(flattened.contains(AribRatingMapper.EXCEPTIONAL_DOMAIN))
            check(flattened.contains(AribRatingMapper.EXCEPTIONAL_RATING_SYSTEM))
            check(flattened.contains(AribRatingMapper.EXCEPTIONAL_RATING))
            check(flattened != TvContentRating.UNRATED.flattenToString())
        }
        check(AribRatingMapper.toTvContentRatingString(AribParentalRating("USA", 0x12), AribRatingMapper.BroadcastProfile.BS_CS) == null)
        check(AribRatingMapper.toTvContentRatingString(AribParentalRating("JPN", 0), AribRatingMapper.BroadcastProfile.BS_CS) == null)
    }

    @Test fun explicitAribExceptionalRatingIsWrittenToProgramsContentRating() {
        val store = FakeStore()
        val writer = TvProviderWriter("input.test", store, testOnly = true)
        writer.upsertChannels(
            listOf(
                ChannelRecord(
                    key,
                    0x01,
                    "101",
                    "NHK",
                    FrequencyHz(473_142_857L),
                    casFactsCanonicalJson =
                        com.maleicacid.tvinput.tis
                            .testCasFacts(false),
                ),
            ),
        )
        val record =
            EventModelMapper()
                .toProgramRecords(
                    events = listOf(aribEvent(parentalRatings = listOf(AribParentalRating("JPN", 0x12)))),
                    ratingProfileByServiceKey = mapOf(key to AribRatingMapper.BroadcastProfile.BS_CS),
                    semanticFactsByServiceKey =
                        mapOf(key to semanticFacts()),
                    profile = SiDiscoveryProfile.ISDB_T,
                ).single()
        writer.upsertPrograms(listOf(record))
        val contentRating =
            store.programs.values
                .single()
                .getAsString(TvContract.Programs.COLUMN_CONTENT_RATING)
        check(contentRating != null)
        check(contentRating.contains(AribRatingMapper.EXCEPTIONAL_DOMAIN))
        check(contentRating != TvContentRating.UNRATED.flattenToString())
        val providerData = org.json.JSONObject(programProviderDataForTest(record))
        val rating = providerData.getJSONArray("ratings").getJSONObject(0)
        check(rating.getInt("rawRatingByte") == 0x12)
        check(rating.getString("parseStatus") == "OK")
        check(!rating.has("supported"))
        check(!rating.has("mappedTvContentRating"))
    }

    @Test fun unsupportedRatingRemainsRawWithoutProductDiagnostics() {
        val event = aribEvent(parentalRatings = listOf(AribParentalRating("USA", 15)))
        val record =
            EventModelMapper()
                .toProgramRecords(
                    listOf(event),
                    semanticFactsByServiceKey = mapOf(key to semanticFacts()),
                    profile = SiDiscoveryProfile.ISDB_T,
                ).single()
        check(record.contentRatings.isEmpty())
        val ratingEntry = record.descriptors.parentalRatings.single()
        check(ratingEntry.countryCode == "USA")
        check(ratingEntry.rawRatingByte == 15)
        val providerData = org.json.JSONObject(programProviderDataForTest(record))
        val ratings = providerData.getJSONArray("ratings")
        check(ratings.length() == 1)
        check(ratings.getJSONObject(0).getString("countryCode") == "USA")
        val diagnostics = providerData.getJSONObject("diagnostics")
        check(diagnostics.getJSONArray("descriptorDiagnostics").length() == 0)
        check(diagnostics.getJSONArray("publishDiagnostics").length() == 0)
        check(!providerData.has("unsupportedDescriptorDiagnostics"))
        check(!providerData.has("parentalRatingDiagnostics"))
    }

    @Test fun malformedAndTruncatedParentalRatingAreNotProjectedToContentRating() {
        val malformed =
            aribEvent(
                parentalRatings =
                    listOf(
                        AribParentalRating(
                            "JPN",
                            12,
                            parseStatus = com.maleicacid.tvinput.aribsi.SiParseStatus.MALFORMED_LENGTH,
                        ),
                    ),
                descriptorDiagnosticsCanonicalJson = descriptorDiagnosticsCanonicalJson("MalformedLength", 0x55),
            )
        val truncated =
            aribEvent(
                parentalRatings =
                    listOf(
                        AribParentalRating(
                            "JPN",
                            15,
                            parseStatus = com.maleicacid.tvinput.aribsi.SiParseStatus.TRUNCATED_DESCRIPTOR,
                        ),
                    ),
                descriptorDiagnosticsCanonicalJson = descriptorDiagnosticsCanonicalJson("TruncatedDescriptor", 0x55),
            )
        val records =
            EventModelMapper().toProgramRecords(
                events = listOf(malformed, truncated),
                ratingProfileByServiceKey = mapOf(key to AribRatingMapper.BroadcastProfile.BS_CS),
                semanticFactsByServiceKey =
                    mapOf(key to semanticFacts()),
                profile = SiDiscoveryProfile.ISDB_T,
            )
        check(records.size == 2)
        records.forEach { record ->
            check(record.contentRatings.isEmpty())
            val providerData = programProviderDataForTest(record)
            check(providerData.contains("descriptorDiagnostics"))
            check(!providerData.contains("unsupportedDescriptorDiagnostics"))
            check(!providerData.contains("parentalRatingDiagnostics"))
        }
    }

    @Test fun unsupportedParentalRatingsDoNotWriteProgramsContentRatingColumn() {
        val store = FakeStore()
        val writer = TvProviderWriter("input.test", store, testOnly = true)
        writer.upsertChannels(
            listOf(
                ChannelRecord(
                    key,
                    0x01,
                    "101",
                    "NHK",
                    FrequencyHz(473_142_857L),
                    casFactsCanonicalJson =
                        com.maleicacid.tvinput.tis
                            .testCasFacts(false),
                ),
            ),
        )
        val unsupported =
            EventModelMapper()
                .toProgramRecords(
                    listOf(
                        aribEvent(
                            parentalRatings =
                                listOf(
                                    AribParentalRating("USA", 12),
                                    AribParentalRating("JPN", 12),
                                ),
                        ),
                    ),
                    semanticFactsByServiceKey = mapOf(key to semanticFacts()),
                    profile = SiDiscoveryProfile.ISDB_T,
                ).single()
        writer.upsertPrograms(listOf(unsupported))
        val values = store.programs.values.single()
        check(values.getAsString(TvContract.Programs.COLUMN_CONTENT_RATING) == null)
        val providerData = values.getAsByteArray(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA)
        check(providerData.utf8Contains("descriptorDiagnostics"))
        check(!providerData.utf8Contains("unsupportedDescriptorDiagnostics"))
        check(!providerData.utf8Contains("parentalRatingDiagnostics"))
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun productExceptionalAribRatingDomainIsGeneratedSeparatelyFromAospIsdbAgeDomain() {
        val age =
            requireNotNull(AribRatingMapper.toTvContentRatingString(AribParentalRating("JPN", 12), AribRatingMapper.BroadcastProfile.BS_CS))
        check(age.contains("com.android.tv"))
        check(age.contains("ISDB"))
        check(age.contains("ISDB_15"))
        val exceptional =
            requireNotNull(
                AribRatingMapper.toTvContentRatingString(AribParentalRating("JPN", 0x12), AribRatingMapper.BroadcastProfile.BS_CS),
            )
        check(exceptional.contains(AribRatingMapper.EXCEPTIONAL_DOMAIN))
        check(exceptional.contains(AribRatingMapper.EXCEPTIONAL_RATING_SYSTEM))
        check(exceptional.contains(AribRatingMapper.EXCEPTIONAL_RATING))
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun programProviderDataKeepsOnlyBroadcastCasSemanticFact() {
        val basis =
            """{"pmtPid":256,"parseStatus":"CA_UNRESOLVED","sdtFreeCaMode":true,"descripto""" +
                """rs":[{"scope":"ES","esPid":273,"caSystemId":5,"caPid":500,"rawDescriptorHex""" +
                """":"09040005e1f4"}]}"""
        val record =
            EventModelMapper()
                .toProgramRecords(
                    events = listOf(aribEvent()),
                    semanticFactsByServiceKey = mapOf(key to semanticFacts(requiresCas = true).copy(casFactsCanonicalJson = basis)),
                    profile = SiDiscoveryProfile.ISDB_T,
                ).single()
        val providerData = JSONObject(programProviderDataForTest(record))
        val cas = providerData.getJSONObject("cas")
        check(providerData.getJSONObject("casFacts").getString("parseStatus") == "CA_UNRESOLVED")
        check(
            providerData
                .getJSONObject("casFacts")
                .getJSONArray("descriptors")
                .getJSONObject(0)
                .getInt("caPid") == 500,
        )
        val channel = ChannelRecord(key, 0x01, "101", "NHK", FrequencyHz(473_142_857L), requiresCas = true, casFactsCanonicalJson = basis)
        val channelBytes =
            (
                com.maleicacid.tvinput.aribsi.ProviderDataBridge.buildChannelProviderData(
                    channel,
                ) as com.maleicacid.tvinput.aribsi.ProviderDataBridge.Success
            ).bytes
        val channelData = JSONObject(String(channelBytes, Charsets.UTF_8))
        check(channelData.getJSONObject("casFacts").getString("parseStatus") == "CA_UNRESOLVED")
        check(cas.getBoolean("requiresCas"))
        check(cas.getString("source") == "SI_SEMANTICS")
        check(!cas.has("unsupportedCas"))
        check(!providerData.has("clearLivePlaybackStaticallyEligible"))
        check(!providerData.has("channelRegistrationReady"))
        check(!providerData.has("epgPublishable"))
        check(!providerData.has("publishStateSource"))
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun multipleSeriesPreservesBothRecordsAndUsesMultiSeriesColumn() {
        val candidates =
            """[{"seriesId":1,"repeatLabel":0,"programPattern":0,"expireDateValid":false,"""" +
                """expireDate":null,"episodeNumber":1,"lastEpisodeNumber":2,"name":"系列A","pars""" +
                """eStatus":"OK"},{"seriesId":2,"repeatLabel":0,"programPattern":0,"expireDate""" +
                """Valid":false,"expireDate":null,"episodeNumber":3,"lastEpisodeNumber":4,"nam""" +
                """e":"系列B","parseStatus":"OK"}]"""
        val event = aribEvent()
        val record =
            EventModelMapper()
                .toProgramRecords(
                    listOf(
                        event.copy(
                            descriptors =
                                event.descriptors.copy(
                                    series = null,
                                    seriesCandidates =
                                        listOf(
                                            AribSeries(seriesId = 1, episodeNumber = 1, lastEpisodeNumber = 2, name = "系列A"),
                                            AribSeries(seriesId = 2, episodeNumber = 3, lastEpisodeNumber = 4, name = "系列B"),
                                        ),
                                    seriesCandidatesCanonicalJson = candidates,
                                ),
                        ),
                    ),
                    semanticFactsByServiceKey = mapOf(key to semanticFacts()),
                    profile = SiDiscoveryProfile.ISDB_T,
                ).single()
        val data = JSONObject(programProviderDataForTest(record))
        check(data.isNull("series"))
        val facts = data.getJSONObject("diagnostics").getJSONArray("rawProviderDataExtensions").getJSONObject(0)
        check(facts.getString("key") == "seriesDescriptorFacts")
        check(facts.getJSONArray("value").getJSONObject(1).getInt("episodeNumber") == 3)
        val values = TvProviderWriter("input.test", FakeStore(), testOnly = true).programValuesForTest(1L, record)
        check(values.getAsString(TvProviderWriter.COLUMN_SERIES_ID) == null)
        check(values.getAsString(TvProviderWriter.COLUMN_MULTI_SERIES_ID) == "1,2")
        check(values.getAsString(TvContract.Programs.COLUMN_EPISODE_DISPLAY_NUMBER) == null)
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun contentRatingWrittenToPrograms() {
        val store = FakeStore()
        val writer = TvProviderWriter("input.test", store, testOnly = true)
        writer.upsertChannels(
            listOf(
                ChannelRecord(
                    key,
                    0x01,
                    "101",
                    "NHK",
                    FrequencyHz(473_142_857L),
                    casFactsCanonicalJson =
                        com.maleicacid.tvinput.tis
                            .testCasFacts(false),
                ),
            ),
        )
        val rating =
            requireNotNull(AribRatingMapper.toTvContentRatingString(AribParentalRating("JPN", 12), AribRatingMapper.BroadcastProfile.BS_CS))
        writer.upsertPrograms(listOf(program(key, contentRatings = listOf(rating))))
        val values = store.programs.values.single()
        check(values.getAsString(TvContract.Programs.COLUMN_CONTENT_RATING) == rating)
    }

    @Test fun longDescriptionWrittenToPrograms() {
        val writer = TvProviderWriter("input.test", FakeStore(), testOnly = true)
        val values = writer.programValuesForTest(1L, program(key, description = "long description"))
        check(values.getAsString(TvContract.Programs.COLUMN_LONG_DESCRIPTION) == "long description")
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun localPolicyIsDerivedFromRawServiceSemanticFacts() {
        val clearService =
            aribService(
                pmtPid = TsPid(0x100),
                pcrPid = TsPid(0x101),
                freeCaMode = false,
                streams = listOf(es(TsPid(0x101), 0x1b)),
            )
        val clearFacts = semanticFacts(elementaryStreams = clearService.streams)
        check(ServiceListBuilder.completenessForModel(clearService, clearFacts).clearLivePlaybackStaticallyEligible)
        check(ServiceListBuilder.completenessForModel(clearService, clearFacts).registrationReady)

        check(
            !ServiceListBuilder
                .completenessForModel(
                    clearService,
                    clearFacts.copy(pcrPidResolved = false),
                ).clearLivePlaybackStaticallyEligible,
        )
        check(
            !ServiceListBuilder
                .completenessForModel(
                    clearService,
                    clearFacts.copy(elementaryStreams = emptyList()),
                ).clearLivePlaybackStaticallyEligible,
        )
        check(
            !ServiceListBuilder.completenessForModel(clearService, clearFacts.copy(requiresCas = true)).clearLivePlaybackStaticallyEligible,
        )
        check(ServiceListBuilder.completenessForModel(clearService, clearFacts.copy(freeCaMode = true)).clearLivePlaybackStaticallyEligible)
    }

    @Test fun scrambledCasPlaceholderServiceCanRegisterAndPublishEpgButNotClearLive() {
        val scrambledService =
            aribService(
                pmtPid = TsPid(0x100),
                pcrPid = TsPid(0x101),
                freeCaMode = true,
                streams = listOf(es(TsPid(0x101), 0x1b)),
            )
        val facts =
            semanticFacts(
                elementaryStreams = scrambledService.streams,
                requiresCas = true,
                freeCaMode = true,
            )
        val completeness = ServiceListBuilder.completenessForModel(scrambledService, facts)
        check(completeness.registrationReady)
        check(!completeness.clearLivePlaybackStaticallyEligible)
        check(completeness.requiresCas)

        val event = aribEvent()
        val record =
            EventModelMapper()
                .toProgramRecords(
                    listOf(event),
                    semanticFactsByServiceKey = mapOf(event.serviceKey to facts),
                    profile = SiDiscoveryProfile.ISDB_T,
                ).single()
        check(record.requiresCas)
        val providerData = JSONObject(programProviderDataForTest(record))
        check(providerData.getJSONObject("cas").getBoolean("requiresCas"))
        check(!providerData.getJSONObject("cas").has("unsupportedCas"))
        check(!providerData.has("clearLivePlaybackStaticallyEligible"))
        check(!providerData.has("channelRegistrationReady"))
        check(!providerData.has("epgPublishable"))
        check(!providerData.has("publishStateSource"))
    }

    @Test fun liveRefreshSkipsUnknownChannelEvents() {
        val retained =
            ProgramPublishCoordinator.filterServiceKeysForMode(
                mode = ChannelScanController.PublishMode.LIVE_TUNE_REFRESH,
                allServiceKeys = listOf(key, otherKey),
                existingServiceKeys = setOf(key),
                allowedServiceKeys = null,
            )
        check(retained == setOf(key))
    }

    @Test
    fun scanDeadlineDoesNotStartAnotherSiSnapshotAtMaxWait() {
        val policy = ChannelScanController.SiCollectionPolicy(maxWaitMs = 1_000)
        check(ChannelScanController.shouldStartSiSnapshot(999, policy))
        check(!ChannelScanController.shouldStartSiSnapshot(1_000, policy))
        check(!ChannelScanController.shouldStartSiSnapshot(1_001, policy))
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun scanStablePartialRequiresRegistrationReadySnapshotAndStableWait() {
        val policy = ChannelScanController.SiCollectionPolicy(minWaitMs = 100, maxWaitMs = 1_000, stableWaitMs = 200, pollIntervalMs = 10)
        check(
            ChannelScanController.collectionOutcome(false, 150, 50, 1, policy) == null,
        )
        check(
            ChannelScanController.collectionOutcome(false, 300, 250, 1, policy) ==
                ChannelScanController.SiCollectionOutcome.STABLE_PARTIAL,
        )
        check(
            ChannelScanController.collectionOutcome(false, 1_000, 100, 1, policy) ==
                ChannelScanController.SiCollectionOutcome.TIMEOUT_PARTIAL,
        )
        check(
            ChannelScanController.collectionOutcome(false, 1_000, 250, 0, policy) ==
                ChannelScanController.SiCollectionOutcome.INCOMPLETE_NO_REGISTRATION_READY_SERVICE,
        )
        check(ChannelScanController.collectionOutcome(true, 100, 0, 0, policy) == null)
        check(
            ChannelScanController.collectionOutcome(true, 300, 200, 0, policy) ==
                ChannelScanController.SiCollectionOutcome.COMPLETE,
        )
        check(
            ChannelScanController.collectionOutcome(false, 300, 250, 1, policy, allowStablePartial = false) == null,
        )
    }

    @Test fun partialSiDiscoveryPublishesOnlyRegistrationReadySnapshotServices() {
        check(
            ChannelScanController
                .SiCollectionResult(
                    ChannelScanController.SiCollectionOutcome.STABLE_PARTIAL,
                    null,
                    clearLivePlaybackStaticallyEligibleServices = 0,
                    registrationReadyServices = 1,
                ).mayPublishChannels,
        )
        check(
            ChannelScanController
                .SiCollectionResult(
                    ChannelScanController.SiCollectionOutcome.TIMEOUT_PARTIAL,
                    null,
                    clearLivePlaybackStaticallyEligibleServices = 0,
                    registrationReadyServices = 1,
                ).mayPublishChannels,
        )
        check(
            !ChannelScanController
                .SiCollectionResult(
                    ChannelScanController.SiCollectionOutcome.TIMEOUT_PARTIAL,
                    null,
                    clearLivePlaybackStaticallyEligibleServices = 0,
                    registrationReadyServices = 0,
                ).mayPublishChannels,
        )
        check(
            !ChannelScanController
                .SiCollectionResult(
                    ChannelScanController.SiCollectionOutcome.CANCELLED,
                    null,
                    clearLivePlaybackStaticallyEligibleServices = 0,
                    registrationReadyServices = 1,
                ).mayPublishChannels,
        )
        check(
            !ChannelScanController
                .SiCollectionResult(
                    ChannelScanController.SiCollectionOutcome.RESOURCE_LOST,
                    null,
                    clearLivePlaybackStaticallyEligibleServices = 1,
                    registrationReadyServices = 1,
                ).mayPublishChannels,
        )
    }

    @Test fun setupScanPublishesEventsForRegisteredServicesOnly() {
        val retained =
            ProgramPublishCoordinator.filterServiceKeysForMode(
                mode = ChannelScanController.PublishMode.SETUP_SCAN,
                allServiceKeys = listOf(key, otherKey),
                existingServiceKeys = emptySet(),
                allowedServiceKeys = setOf(otherKey),
            )
        check(retained == setOf(otherKey))
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun h264Sps480iSetsFormatSize() {
        check(h264DimensionsForTest(makeSps(codedWidth = 720, codedHeight = 480, frameMbsOnly = false)) == 720 to 480)
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun h264Sps720pSetsFormatSize() {
        check(h264DimensionsForTest(makeSps(codedWidth = 1280, codedHeight = 720, frameMbsOnly = true)) == 1280 to 720)
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun h264Sps1080iSetsFormatSize() {
        check(
            h264DimensionsForTest(makeSps(codedWidth = 1920, codedHeight = 1088, frameMbsOnly = false, cropBottom = 2)) ==
                1920 to 1080,
        )
    }

    @Test fun h264SpsWithCropSetsDisplaySize() {
        check(
            h264DimensionsForTest(
                makeSps(codedWidth = 1920, codedHeight = 1088, frameMbsOnly = true, cropRight = 8, cropBottom = 4),
            ) ==
                1904 to 1080,
        )
    }

    @Test fun malformedSpsDoesNotUseDefault1920x1080() {
        val malformed = byteArrayOf(0, 0, 0, 1, 0x67, 0x42, 0x00)
        check(h264DimensionsForTest(malformed) == null)
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun pmtGeneratesVideoAudioSubtitleTrackIds() {
        val video = es(TsPid(0x101), 0x1b)
        val audio = es(TsPid(0x110), 0x0f, componentTag = 7, language = "jpn")
        val subtitle = es(TsPid(0x130), 0x06, componentTag = 8, dataComponentId = 0x0008, isCaption = true)
        check(TunerSelectionPolicy.trackIdForVideo(video) == "video:257")
        check(TunerSelectionPolicy.trackIdForAudio(audio) == "audio:272:7")
        check(TunerSelectionPolicy.trackIdForSubtitle(subtitle) == "subtitle:304:8:lang1")
        val tracks =
            listOf(
                TunerController.TisTrack("video:257", TvTrackInfo.TYPE_VIDEO, TsPid(0x101), 0x1b, null, -1, null),
                TunerController.TisTrack("audio:272:7", TvTrackInfo.TYPE_AUDIO, TsPid(0x110), 0x0f, 7, -1, "jpn"),
                TunerController.TisTrack(
                    "subtitle:304:8:lang1",
                    TvTrackInfo.TYPE_SUBTITLE,
                    TsPid(0x130),
                    0x06,
                    8,
                    null,
                    null,
                    dataComponentId = 0x0008,
                    captionLanguageId = 1,
                ),
            )
        check(TunerSelectionPolicy.isSelectableTrack(TvTrackInfo.TYPE_AUDIO, "audio:272:7", tracks))
        check(!TunerSelectionPolicy.isSelectableTrack(TvTrackInfo.TYPE_AUDIO, "audio:999", tracks))
        check(TunerSelectionPolicy.isSelectableTrack(TvTrackInfo.TYPE_SUBTITLE, "subtitle:304:8:lang1", tracks))
        check(!TunerSelectionPolicy.isSelectableTrack(TvTrackInfo.TYPE_SUBTITLE, "subtitle:1", tracks))

        val normalDefaultVideo = es(TsPid(0x201), 0x1b, componentTag = 0x00)
        val mvtvMainVideo = es(TsPid(0x202), 0x1b, componentTag = 0x05)
        val mvtvHigherVideo = es(TsPid(0x203), 0x1b, componentTag = 0x06)
        check(TunerSelectionPolicy.selectVideo(listOf(mvtvHigherVideo, normalDefaultVideo, mvtvMainVideo)) == normalDefaultVideo)
        check(
            TunerSelectionPolicy.selectVideo(
                listOf(normalDefaultVideo, mvtvHigherVideo, mvtvMainVideo),
                componentGroupTags = setOf(0x05, 0x06),
            ) == mvtvMainVideo,
        )
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun captionControllerDrawsOnlyEnabledSelectedTrack() {
        check(
            AribCaptionController.shouldDrawCaption(
                enabled = true,
                selectedTrackId = "subtitle:304:8",
                incomingTrackId = "subtitle:304:8",
            ),
        )
        check(
            !AribCaptionController.shouldDrawCaption(
                enabled = false,
                selectedTrackId = "subtitle:304:8",
                incomingTrackId = "subtitle:304:8",
            ),
        )
        check(
            !AribCaptionController.shouldDrawCaption(
                enabled = true,
                selectedTrackId = "subtitle:304:8",
                incomingTrackId = "subtitle:999",
            ),
        )
        check(!AribCaptionController.shouldDrawCaption(enabled = true, selectedTrackId = null, incomingTrackId = "subtitle:304:8"))
    }

    @Test
    fun temporaryUnblockMatchesFrameworkRatingByValue() {
        val grants = TemporaryContentUnblocks()
        val rating = TvContentRating.createRating("test.example", "test", "15", "D")
        val equivalent = TvContentRating.createRating("test.example", "test", "15", "D")
        val differentSystem = TvContentRating.createRating("test.example", "other", "15", "D")
        val differentSubRating = TvContentRating.createRating("test.example", "test", "15", "V")
        grants.updateProgram(key, 10)
        check(rating !== equivalent && grants.grant(rating, 300, 100, 0))
        check(grants.contains(equivalent, 101, 1))
        check(!grants.contains(differentSystem, 101, 1))
        check(!grants.contains(differentSubRating, 101, 1))
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun onUnblockContentAcceptsOnlySameCurrentProgramRatingWithCompleteIdentity() {
        val rating15 =
            requireNotNull(
                AribRatingMapper.parseFlattened(
                    requireNotNull(
                        AribRatingMapper.toTvContentRatingString(AribParentalRating("JPN", 12), AribRatingMapper.BroadcastProfile.BS_CS),
                    ),
                ),
            )
        val rating18 =
            requireNotNull(
                AribRatingMapper.parseFlattened(
                    requireNotNull(
                        AribRatingMapper.toTvContentRatingString(AribParentalRating("JPN", 15), AribRatingMapper.BroadcastProfile.BS_CS),
                    ),
                ),
            )
        val current =
            CurrentProgramRatingResolver.CurrentProgramRatingSet(
                ratings = listOf(rating15),
                source = CurrentProgramRatingResolver.Source.LATEST_EIT_CACHE,
                serviceKey = key,
                eventId = 10,
                startTimeMillis = 1_700_000_000_000L,
                endTimeMillis = 1_700_001_800_000L,
            )
        check(current.acceptsTemporaryUnblock(rating15))
        check(!current.acceptsTemporaryUnblock(rating18))

        val unratedFallback =
            CurrentProgramRatingResolver.CurrentProgramRatingSet(
                ratings = listOf(TvContentRating.UNRATED),
                source = CurrentProgramRatingResolver.Source.UNRATED_FALLBACK,
                serviceKey = key,
                eventId = null,
                startTimeMillis = null,
                endTimeMillis = null,
            )
        check(!unratedFallback.acceptsTemporaryUnblock(TvContentRating.UNRATED))
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun latestEitBypassesUnavailableProviderAndMissingEitReportsQueryFailure() {
        var queries = 0
        val context =
            object : android.content.ContextWrapper(null) {
                override fun getContentResolver(): android.content.ContentResolver {
                    queries++
                    error("provider unavailable")
                }
            }
        val resolver = CurrentProgramRatingResolver(context)
        val uri = android.net.Uri.parse("content://android.media.tv/channel/1")
        val event = aribEvent(parentalRatings = listOf(AribParentalRating("JPN", 12)))
        val current = resolver.resolveDetailed(uri, key, listOf(event), AribRatingMapper.BroadcastProfile.BS_CS, event.startTimeMillis + 1)
        check(current is CurrentProgramRatingResolver.ResolveResult.Ratings)
        check(current.ratingSet.source == CurrentProgramRatingResolver.Source.LATEST_EIT_CACHE && queries == 0)
        val missing = resolver.resolveDetailed(uri, key, emptyList(), AribRatingMapper.BroadcastProfile.BS_CS, event.startTimeMillis + 1)
        check(missing is CurrentProgramRatingResolver.ResolveResult.ProviderQueryFailed && queries == 1)
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun mapperUsesTheActualBroadcastProfileAtItsOwnBoundary() {
        val event = aribEvent().let { it.copy(source = it.source.copy(sectionNumber = 2, lastSectionNumber = 2)) }
        val mapper = EventModelMapper()
        check(mapper.toProgramRecords(listOf(event), SiDiscoveryProfile.ISDB_T).size == 1)
        for (profile in listOf(SiDiscoveryProfile.BS, SiDiscoveryProfile.CS110)) {
            check(mapper.toProgramRecords(listOf(event), profile).isEmpty())
            check(mapper.toProgramRecords(listOf(event.copy(source = event.source.copy(sectionNumber = 1))), profile).size == 1)
        }
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun epgPolicyUsesCurrentCollectionAndPreservesUndefinedTimeIdentity() {
        val policy =
            com.maleicacid.tvinput.aribsi
                .EpgPublicationPolicy()
        val event = aribEvent().let { it.copy(source = it.source.copy(version = 1)) }
        val complete = eitInstance(key)
        val highOnly = mapOf(key to semanticFacts().copy(eitLayerFlags = 4))
        val low = complete.copy(pid = TsPid.L_EIT)
        val lowOnlyEvent = event.copy(eventId = event.eventId + 1, source = event.source.copy(pid = TsPid.L_EIT))
        val both = mapOf(key to semanticFacts().copy(eitLayerFlags = 5))
        val prior = policy.project(SiDiscoveryProfile.ISDB_T, listOf(event, lowOnlyEvent), listOf(complete, low), both)
        check(prior.authoritativeProgramKeysByService.getValue(key).size == 2)
        val early = policy.project(SiDiscoveryProfile.ISDB_T, listOf(event), listOf(complete), both)
        check(early.events == listOf(event) && early.authoritativeProgramKeysByService.isEmpty())
        check(early.windows.none { it.deletionAuthoritative })
        val first = policy.project(SiDiscoveryProfile.ISDB_T, listOf(event), listOf(complete), highOnly)
        check(first.windows.single().deletionAuthoritative)
        val incomplete = complete.copy(version = 2, receivedSections = listOf(0), missingSections = listOf(1), complete = false)
        val pending = policy.project(SiDiscoveryProfile.ISDB_T, emptyList(), listOf(incomplete), highOnly)
        check(pending.windows.isEmpty() && pending.authoritativeProgramKeysByService.isEmpty())
        val undefined =
            event.copy(
                timingState = com.maleicacid.tvinput.aribsi.EitTimingState.UNDEFINED_TIME,
                startTimeMillis = 0,
                source = event.source.copy(version = 2),
            )
        val current = policy.project(SiDiscoveryProfile.ISDB_T, listOf(undefined), listOf(complete.copy(version = 2)), highOnly)
        check(current.windows.single().deletionAuthoritative)
        check(
            current.windows
                .single()
                .validProgramStableIdentities.size == 1,
        )
        val reset =
            policy.project(
                SiDiscoveryProfile.ISDB_T,
                emptyList(),
                listOf(complete.copy(acquisitionSequence = 1L)),
                highOnly,
            )
        check(reset.windows.isEmpty() && reset.authoritativeProgramKeysByService[key] == emptySet<String>())
        val unsafe =
            policy.project(
                SiDiscoveryProfile.ISDB_T,
                listOf(event),
                listOf(complete.copy(safeSections = emptyList(), acquisitionSequence = 1L)),
                highOnly,
            )
        check(unsafe.events.isEmpty() && unsafe.windows.isEmpty())
        val satellite = complete.copy(lastSectionNumber = 7, missingSections = (2..7).toList(), complete = false)
        check(
            policy
                .project(SiDiscoveryProfile.BS, listOf(event), listOf(satellite))
                .windows
                .single()
                .deletionAuthoritative,
        )
    }

    @Test
    fun duplicateDisplayAndOtherServiceRetirementDoNotDropTheContinuingPidHistory() {
        val policy = EpgPublicationPolicy()
        val otherKey = ServiceKey(key.originalNetworkId, key.transportStreamId, key.serviceId + 1)
        val high = eitInstance(key)
        val low = high.copy(pid = TsPid.L_EIT)
        val other = high.copy(serviceKey = otherKey)
        val prior = aribEvent().let { it.copy(source = it.source.copy(version = high.version)) }
        val duplicate = prior.copy(source = prior.source.copy(pid = TsPid.L_EIT))
        val otherPrior = prior.copy(serviceKey = otherKey)
        val first =
            policy.project(
                SiDiscoveryProfile.ISDB_T,
                listOf(prior, duplicate, otherPrior),
                listOf(high, low, other),
                mapOf(
                    key to semanticFacts().copy(eitLayerFlags = 5),
                    otherKey to semanticFacts().copy(eitLayerFlags = 4),
                ),
            )
        check(first.events.count { it.serviceKey == key } == 1)
        val revised =
            prior.copy(
                eventId = prior.eventId + 1,
                startTimeMillis = prior.startTimeMillis + 2 * prior.durationMillis,
                source = prior.source.copy(version = high.version + 1),
            )
        val after =
            policy.project(
                SiDiscoveryProfile.ISDB_T,
                listOf(revised),
                listOf(high.copy(version = revised.source.version)),
                mapOf(key to semanticFacts().copy(eitLayerFlags = 4)),
            )
        check(
            after.windows.map { it.windowStartMillis to it.windowEndMillis } ==
                listOf(
                    prior.startTimeMillis to prior.startTimeMillis + prior.durationMillis,
                    revised.startTimeMillis to revised.startTimeMillis + revised.durationMillis,
                ),
        )
        check(after.authoritativeProgramKeysByService.keys == setOf(key))
    }

    @Test
    fun scheduleSurvivesUnidentifiedOrUntimedPfAndFollowsCompletedSdt() {
        val instance = eitInstance(key)
        val pf = aribEvent().let { it.copy(source = it.source.copy(version = instance.version)) }
        val schedule = pf.copy(source = pf.source.copy(tableId = 0x50))
        val tables = listOf(instance, instance.copy(tableId = 0x50))

        fun published(
            current: AribEvent,
            scheduled: AribEvent,
            facts: Map<ServiceKey, ServiceSemanticFacts> = emptyMap(),
        ): List<AribEvent> =
            EpgPublicationPolicy()
                .project(SiDiscoveryProfile.ISDB_T, listOf(current, scheduled), tables, facts)
                .events
                .filter { EpgPublicationPolicy.isProgramRow(SiDiscoveryProfile.ISDB_T, it) }

        val unknown =
            pf.copy(
                stableIdentity = null,
                timingState = com.maleicacid.tvinput.aribsi.EitTimingState.BOTH_TIMING_UNDEFINED,
                startTimeMillis = 0,
                durationMillis = 0,
            )
        check(published(unknown, schedule) == listOf(schedule))
        val withoutDuration =
            pf.copy(
                timingState = com.maleicacid.tvinput.aribsi.EitTimingState.UNDEFINED_TIME,
                startTimeMillis = pf.startTimeMillis + 1,
                durationMillis = 0,
            )
        val other = schedule.copy(eventId = schedule.eventId + 1)
        check(published(withoutDuration, other) == listOf(other))
        check(published(withoutDuration, schedule).isEmpty())
        check(published(pf, other) == listOf(pf))

        val facts = semanticFacts().copy(eitPresentFollowing = false, eitSchedule = true)
        check(published(pf, other, mapOf(key to facts)) == listOf(other))
        val withoutSchedule = facts.copy(eitPresentFollowing = true, eitSchedule = false)
        val future = other.copy(startTimeMillis = pf.startTimeMillis + pf.durationMillis)
        check(published(pf, future, mapOf(key to withoutSchedule)) == listOf(pf))
        check(published(pf, future) == listOf(pf, future))
    }

    @Test fun scheduleAndBasicDetailsReachTheProviderTogether() {
        val basic =
            aribEvent().let {
                it.copy(
                    source = it.source.copy(version = 1),
                    descriptors = it.descriptors.copy(shortEvents = listOf(AribShortEventText("jpn", "番組", ""))),
                )
            }
        val detail =
            basic.copy(
                source = basic.source.copy(tableId = 0x58),
                descriptors =
                    basic.descriptors.copy(
                        shortEvents = emptyList(),
                        extendedTexts = listOf(AribExtendedEventText("eng", "English")),
                    ),
            )
        val instance = eitInstance(key)
        val projected =
            EpgPublicationPolicy()
                .project(
                    SiDiscoveryProfile.BS,
                    listOf(detail, basic),
                    listOf(instance, instance.copy(tableId = 0x58)),
                ).events
                .single()
        check(
            projected.descriptors.shortEvents
                .single()
                .languageCode == "jpn",
        )
        val schedule = projected.observedScheduleDetails.getValue(detail.source)
        check(schedule.extendedTexts == detail.descriptors.extendedTexts)

        val japanese = AribExtendedEventText("jpn", "日本語の詳細")
        val basicWithDetails =
            basic.copy(descriptors = basic.descriptors.copy(extendedTexts = listOf(japanese)))
        val combined =
            EpgPublicationPolicy()
                .project(
                    SiDiscoveryProfile.BS,
                    listOf(detail, basicWithDetails),
                    listOf(instance, instance.copy(tableId = 0x58)),
                ).events
                .single()
        check(combined.observedScheduleDetails.getValue(basic.source).extendedTexts == listOf(japanese))
        check(combined.observedScheduleDetails.getValue(detail.source).extendedTexts == schedule.extendedTexts)
    }

    @Test fun partialSchedulePublishesFutureEventsWithoutExtendingPfDeletionAuthority() {
        val policy =
            com.maleicacid.tvinput.aribsi
                .EpgPublicationPolicy()
        val pf = aribEvent().let { it.copy(source = it.source.copy(version = 1)) }
        val duplicate = pf.copy(title = "schedule", source = pf.source.copy(tableId = 0x50))
        val future = duplicate.copy(eventId = 2, startTimeMillis = pf.startTimeMillis + pf.durationMillis)
        val instance = eitInstance(key)
        val received = listOf(0)
        val partial =
            instance.copy(
                tableId = 0x50,
                complete = false,
                receivedSections = received,
                safeSections = received,
            )
        val events = listOf(future, duplicate, pf)
        val published =
            policy.project(
                SiDiscoveryProfile.ISDB_T,
                events,
                listOf(partial, instance),
                mapOf(key to semanticFacts().copy(eitLayerFlags = 4)),
            )
        check(published.events == listOf(pf, future))
        check(published.windows.single().windowEndMillis == future.startTimeMillis)
        val other = future.copy(source = future.source.copy(tableId = 0x60))
        val otherOnly = policy.project(SiDiscoveryProfile.BS, listOf(other), listOf(partial.copy(tableId = 0x60)))
        check(otherOnly.events == listOf(other) && otherOnly.windows.isEmpty())
        val otherPf = pf.copy(source = pf.source.copy(tableId = 0x4f))
        val detailSource = duplicate.source.copy(tableId = 0x68)
        val details = listOf(AribExtendedEventText("jpn", "詳細"))
        val extended =
            duplicate.copy(
                title = "",
                source = detailSource,
                descriptors = duplicate.descriptors.copy(extendedTexts = details),
            )
        val supplemental =
            policy.project(
                SiDiscoveryProfile.BS,
                listOf(extended, otherPf),
                listOf(partial.copy(tableId = 0x68), partial.copy(tableId = 0x4f)),
            )
        val supplementalEvent = supplemental.events.single()
        check(supplementalEvent.source == otherPf.source)
        check(supplementalEvent.observedScheduleDetails.getValue(detailSource).extendedTexts == details)
        check(supplemental.windows.isEmpty() && supplemental.authoritativeProgramKeysByService.isEmpty())
        val otherTables = listOf(instance.copy(tableId = 0x4f), instance.copy(tableId = 0x60))
        val coverage = com.maleicacid.tvinput.aribsi.EpgSectionPolicy
        check(coverage.coversOtherTransport(otherTables))
        check(!coverage.coversOtherTransport(otherTables.take(1)))
        check(!coverage.coversOtherTransport(otherTables.map { it.copy(complete = false) }))
        check(!coverage.coversOtherTransport(otherTables.map { it.copy(safeSections = emptyList()) }))
    }

    @Test fun epgDeletionWindowContainsOnlyPreviousAndCurrentCompletedVersions() {
        val policy =
            com.maleicacid.tvinput.aribsi
                .EpgPublicationPolicy()
        val event = aribEvent()
        val complete = eitInstance(key)

        fun publish(
            version: Int,
            start: Long,
        ) = policy
            .project(
                SiDiscoveryProfile.ISDB_T,
                listOf(
                    event.copy(
                        startTimeMillis = start,
                        durationMillis = 100L,
                        source = event.source.copy(version = version),
                    ),
                ),
                listOf(complete.copy(version = version)),
                mapOf(key to semanticFacts().copy(eitLayerFlags = 4)),
            ).windows
            .map { it.windowStartMillis to it.windowEndMillis }
        check(publish(1, 1000) == listOf(1000L to 1100L))
        val second = listOf(1000L to 1100L, 2000L to 2100L)
        check(publish(2, 2000) == second)
        check(publish(2, 2000) == second)
        val third = listOf(2000L to 2100L, 3000L to 3100L)
        check(publish(3, 3000) == third)
        check(publish(3, 3000) == third)
        verifyPfDeletionPreservesGapProgram()
    }

    @Test
    fun actualJniInterruptedLayerCompletionKeepsUnpublishedDeletionWindows() {
        for (publishIntermediate in listOf(false, true)) {
            verifyLayerWindowPublication(publishIntermediate)
        }
    }

    private fun verifyLayerWindowPublication(publishIntermediate: Boolean) {
        val target = ServiceKey(0x7fe0, 0x7fe0, 1)
        val store = FakeStore()
        val writer = TvProviderWriter("input.test", store, testOnly = true)
        check(
            writer
                .upsertChannels(
                    listOf(
                        ChannelRecord(
                            target,
                            1,
                            "101",
                            "試験局",
                            FrequencyHz(473_142_857L),
                            casFactsCanonicalJson = testCasFacts(),
                        ),
                    ),
                ).failures
                .isEmpty(),
        )
        NativeAribSiParser().use { parser ->
            parser.setDiscoveryProfile(SiDiscoveryProfile.ISDB_T)
            ingestWindowFixture(parser, TsPid.PAT, "00b0117fe0c100000000e0100001e100ac6d80b9")
            ingestWindowFixture(parser, TsPid.SDT_BAT, "42f0187fe0c100007fe0ff0001f58007480501000254317f888281")
            ingestWindowFixture(parser, TsPid.NIT, "40b01c7fe0c10000f004fe020300f00b7fe07fe0f005410300010172e96e16")
            ingestWindowFixture(parser, TsPid(0x100), "02b0170001c10000e101f0001be101f0000fe102f0009e28c6dd")
            val coordinator = ProgramPublishCoordinator(writer)
            val initial = projectLayerZero(parser)
            val start = initial.events.single().startTimeMillis
            check(initial.updateWindows.map { it.windowStartMillis } == listOf(start))
            publishWindowFixture(coordinator, initial, target)
            check(storedWindowEventIds(store) == setOf(10))
            val gap =
                program(target).copy(
                    eventId = 20,
                    stableIdentity = ProviderDataBridge.buildProgramKey(target, 20),
                    startTimeMillis = start + 45 * 60_000L,
                    durationMillis = 10 * 60_000L,
                    source = program(target).source.copy(tableId = 0x50),
                )
            check(writer.upsertPrograms(listOf(gap)).failures.isEmpty())
            projectLayerTransition(parser, coordinator, start, publishIntermediate, store)
            check(storedWindowEventIds(store) == setOf(11, 20))
        }
    }

    private fun projectLayerZero(parser: NativeAribSiParser): com.maleicacid.tvinput.aribsi.ProgramPublishSnapshot {
        ingestWindowFixture(parser, TsPid.EIT, "4ef01b0001c100017fe07fe0014e000aee001000000030008000e4168ef3")
        ingestWindowFixture(parser, TsPid.EIT, "4ef00f0001c101017fe07fe0014e86d371fa")
        ingestWindowFixture(parser, TsPid.L_EIT, "4ef00f0001c100017fe07fe0014edd72ad30")
        ingestWindowFixture(parser, TsPid.L_EIT, "4ef00f0001c101017fe07fe0014e86d371fa")
        return parser.takeProgramPublishSnapshot()
    }

    private fun projectLayerTransition(
        parser: NativeAribSiParser,
        coordinator: ProgramPublishCoordinator,
        start: Long,
        publishIntermediate: Boolean,
        store: FakeStore,
    ) {
        ingestWindowFixture(parser, TsPid.EIT, "4ef01b0001c300017fe07fe0014e000cee001200000030008000c08e9b42")
        ingestWindowFixture(parser, TsPid.EIT, "4ef00f0001c301017fe07fe0014e66133881")
        ingestWindowFixture(parser, TsPid.L_EIT, "4ef00f0001c300017fe07fe0014e3db2e44b")
        val incomplete = parser.takeProgramPublishSnapshot()
        val target = incomplete.events.single().serviceKey
        check(incomplete.events.single().eventId == 12)
        check(incomplete.updateWindows.isEmpty())
        publishWindowFixture(coordinator, incomplete, target)
        check(storedWindowEventIds(store) == setOf(10, 12, 20))
        if (publishIntermediate) {
            ingestWindowFixture(parser, TsPid.L_EIT, "4ef00f0001c301017fe07fe0014e66133881")
            val complete = parser.takeProgramPublishSnapshot()
            check(complete.updateWindows.map { it.windowStartMillis } == listOf(start, start + 7_200_000L))
            publishWindowFixture(coordinator, complete, target)
            check(storedWindowEventIds(store) == setOf(12, 20))
        }
        ingestWindowFixture(parser, TsPid.EIT, "4ef01b0001c500017fe07fe0014e000bee0011000000300080005dbfc63e")
        ingestWindowFixture(parser, TsPid.EIT, "4ef00f0001c501017fe07fe0014e4392febb")
        ingestWindowFixture(parser, TsPid.L_EIT, "4ef00f0001c301017fe07fe0014e66133881")
        val final = parser.takeProgramPublishSnapshot()
        val starts =
            if (publishIntermediate) {
                listOf(start + 3_600_000L, start + 7_200_000L)
            } else {
                listOf(start, start + 3_600_000L, start + 7_200_000L)
            }
        val expected = starts.map { it to it + 1_800_000L }
        check(final.updateWindows.map { it.windowStartMillis to it.windowEndMillis } == expected)
        publishWindowFixture(coordinator, final, target)
    }

    private fun storedWindowEventIds(store: FakeStore): Set<Int> =
        store.programs.values
            .map { it.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID) }
            .toSet()

    private fun ingestWindowFixture(
        parser: NativeAribSiParser,
        pid: TsPid,
        hex: String,
    ) {
        val bytes = hex.chunked(2).map { it.toInt(16).toByte() }.toByteArray()
        check(parser.ingestSection(pid, bytes) == SiStatus.OK)
    }

    private fun publishWindowFixture(
        coordinator: ProgramPublishCoordinator,
        snapshot: com.maleicacid.tvinput.aribsi.ProgramPublishSnapshot,
        target: ServiceKey,
    ) {
        val result =
            coordinator.publishWithUpdates(
                mode = ChannelScanController.PublishMode.LIVE_TUNE_REFRESH,
                allPrograms =
                    EventModelMapper().toProgramRecords(
                        snapshot.events,
                        snapshot.discoveryProfile,
                        snapshot.semanticFactsByServiceKey,
                    ),
                updateWindows = snapshot.updateWindows.map(ProgramPublishCoordinator::EpgUpdateWindow),
                allowedServiceKeys = setOf(target),
            )
        check(result.failures.isEmpty()) { result.failures.toString() }
    }

    private fun verifyPfDeletionPreservesGapProgram() {
        val store = FakeStore()
        val writer = TvProviderWriter("input.test", store, testOnly = true)
        check(
            writer
                .upsertChannels(
                    listOf(
                        ChannelRecord(
                            key,
                            1,
                            "101",
                            "試験局",
                            FrequencyHz(473_142_857L),
                            casFactsCanonicalJson = testCasFacts(),
                        ),
                    ),
                ).failures
                .isEmpty(),
        )
        val start = 1_700_000_000_000L

        fun schedule(
            id: Int,
            minute: Int,
        ) = program(key).copy(
            eventId = id,
            stableIdentity = ProviderDataBridge.buildProgramKey(key, id),
            startTimeMillis = start + minute * 60_000L,
            durationMillis = 600_000L,
            source = program(key).source.copy(tableId = 0x50),
        )
        check(writer.upsertPrograms(listOf(schedule(105, 40), schedule(106, 10))).failures.isEmpty())
        val present =
            aribEvent().let {
                it.copy(durationMillis = 1_200_000L, source = it.source.copy(version = 1, lastSectionNumber = 1))
            }
        val following =
            present.copy(
                eventId = 2,
                stableIdentity = ProviderDataBridge.buildProgramKey(key, 2),
                startTimeMillis = start + 3_600_000L,
                durationMillis = 600_000L,
                source = present.source.copy(sectionNumber = 1),
            )
        val facts = mapOf(key to semanticFacts().copy(eitLayerFlags = 4))
        val projected =
            EpgPublicationPolicy().project(
                SiDiscoveryProfile.ISDB_T,
                listOf(present, following),
                listOf(eitInstance(key)),
                facts,
            )
        val result =
            ProgramPublishCoordinator(writer).publishWithUpdates(
                mode = ChannelScanController.PublishMode.LIVE_TUNE_REFRESH,
                allPrograms = EventModelMapper().toProgramRecords(projected.events, SiDiscoveryProfile.ISDB_T, facts),
                updateWindows = projected.windows.map(ProgramPublishCoordinator::EpgUpdateWindow),
                allowedServiceKeys = setOf(key),
            )
        check(result.failures.isEmpty()) { result.failures.toString() }
        check(result.deleted == 1)
        check(
            store.programs.values
                .map { it.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID) }
                .toSet() == setOf(1, 2, 105),
        )
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun generationBoundLatestEitSupersedesStoredCurrentProgramRating() {
        val rating15 =
            requireNotNull(
                AribRatingMapper.parseFlattened(
                    requireNotNull(
                        AribRatingMapper.toTvContentRatingString(AribParentalRating("JPN", 12), AribRatingMapper.BroadcastProfile.BS_CS),
                    ),
                ),
            )
        val rating18 =
            requireNotNull(
                AribRatingMapper.parseFlattened(
                    requireNotNull(
                        AribRatingMapper.toTvContentRatingString(AribParentalRating("JPN", 15), AribRatingMapper.BroadcastProfile.BS_CS),
                    ),
                ),
            )
        val stored =
            CurrentProgramRatingResolver.CurrentProgramRatingSet(
                ratings = listOf(rating15),
                source = CurrentProgramRatingResolver.Source.TV_PROVIDER_CURRENT_PROGRAM,
                serviceKey = key,
                eventId = 10,
                startTimeMillis = 1_700_000_000_000L,
                endTimeMillis = 1_700_001_800_000L,
            )
        val latestSameOccurrence =
            stored.copy(
                ratings = listOf(rating18),
                source = CurrentProgramRatingResolver.Source.LATEST_EIT_CACHE,
            )
        check(CurrentProgramRatingResolver.selectCurrentRating(stored, latestSameOccurrence) == latestSameOccurrence)

        val latestRetimed =
            latestSameOccurrence.copy(
                startTimeMillis = 1_700_000_060_000L,
                endTimeMillis = 1_700_001_860_000L,
            )
        check(CurrentProgramRatingResolver.selectCurrentRating(stored, latestRetimed) == latestRetimed)
        check(CurrentProgramRatingResolver.selectCurrentRating(stored, null) == stored)
    }

    @Test fun videoHeaderMetadataIsProjectedIntoCurrentProgramRecord() {
        val info = PlaybackPipeline.VideoFormatInfo(0x1b, "video/avc", 1280, 720)
        val records =
            ProgramVideoMetadataPolicy.currentProgramsWithMetadata(
                profile = SiDiscoveryProfile.ISDB_T,
                events = listOf(aribEvent()),
                serviceKey = key,
                nowMillis = 1_700_000_000_100L,
                info = info,
                semanticFactsByServiceKey = mapOf(key to semanticFacts()),
            )
        val record = records.single()
        check(record.videoWidth == 1280)
        check(record.videoHeight == 720)
        check(record.videoFormat == "video/avc")
        check(!programProviderDataForTest(record).contains("videoFormat"))
        check(!programProviderDataForTest(record).contains("video/avc"))
    }

    @Test fun videoHeaderMetadataIgnoresNonCurrentEvent() {
        val info = PlaybackPipeline.VideoFormatInfo(0x1b, "video/avc", 1280, 720)
        val records =
            ProgramVideoMetadataPolicy.currentProgramsWithMetadata(
                profile = SiDiscoveryProfile.ISDB_T,
                events = listOf(aribEvent().copy(startTimeMillis = 1_600_000_000_000L)),
                serviceKey = key,
                nowMillis = 1_700_000_000_100L,
                info = info,
                semanticFactsByServiceKey = mapOf(key to semanticFacts()),
            )
        check(records.isEmpty())
    }

    @Test fun cs110SelectorNoneRejectsTsidAndRelative() {
        check(TunerSelectionPolicy.isCs110SelectorAllowed("110CS", StreamSelector.NONE))
        check(!TunerSelectionPolicy.isCs110SelectorAllowed("110CS", StreamSelector.tsid(0x4010)))
        check(!TunerSelectionPolicy.isCs110SelectorAllowed("110CS", StreamSelector.relative(2)))
        check(TunerSelectionPolicy.isCs110SelectorAllowed("BS", StreamSelector.tsid(0x4010)))
    }

    @Test fun bootAndBackgroundMaintenanceUpdateExistingChannelsOnly() {
        val bootRetained =
            ProgramPublishCoordinator.filterServiceKeysForMode(
                mode = ChannelScanController.PublishMode.BOOT_EPG_SYNC,
                allServiceKeys = listOf(key, otherKey),
                existingServiceKeys = setOf(key, otherKey),
                allowedServiceKeys = setOf(key),
            )
        val backgroundRetained =
            ProgramPublishCoordinator.filterServiceKeysForMode(
                mode = ChannelScanController.PublishMode.BACKGROUND_CHANNEL_MAINTENANCE,
                allServiceKeys = listOf(key, otherKey),
                existingServiceKeys = setOf(key),
                allowedServiceKeys = null,
            )
        check(bootRetained == setOf(key))
        check(backgroundRetained == setOf(key))
    }

    @Test fun authoritativeDeletionUsesRustValidIdentitySetIncludingUndefinedTimeEvents() {
        val undefinedTimeIdentity = ProviderDataBridge.buildProgramKey(program(key).copy(eventId = 88))
        val update =
            com.maleicacid.tvinput.aribsi.AribEpgUpdateWindow(
                serviceKey = key,
                windowStartMillis = 1_700_000_000_000L,
                windowEndMillis = 1_700_001_800_000L,
                validProgramStableIdentities = listOf(undefinedTimeIdentity),
                deletionAuthoritative = true,
            )
        val publicationWindow = ProgramPublishCoordinator.EpgUpdateWindow(update)
        check(publicationWindow.validProgramKeys == setOf(undefinedTimeIdentity))
        check(publicationWindow.deletionAuthoritative)
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun bootEpgSyncStartRequiresIdleScanAndNoLiveSession() {
        val active = ChannelScanManager.bootEpgSyncStartDecision(activeLiveSessionCount = 1, scanRunning = false)
        check(!active.allowed)
        check(active.reason == "LIVE_SESSION_STARTING_OR_ACTIVE")

        val creating =
            ChannelScanManager.bootEpgSyncStartDecision(
                activeLiveSessionCount = 0,
                scanRunning = false,
                sessionCreationInProgress = true,
            )
        check(!creating.allowed)
        check(creating.reason == "LIVE_SESSION_STARTING_OR_ACTIVE")

        val scanRunning = ChannelScanManager.bootEpgSyncStartDecision(activeLiveSessionCount = 0, scanRunning = true)
        check(!scanRunning.allowed)
        check(scanRunning.reason == "SCAN_RUNNING")

        val idle = ChannelScanManager.bootEpgSyncStartDecision(activeLiveSessionCount = 0, scanRunning = false)
        check(idle.allowed)
        check(idle.reason == null)
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun backgroundMaintenanceStartRequiresIdleScanAndNoLiveSession() {
        val active = ChannelScanManager.backgroundMaintenanceStartDecision(activeLiveSessionCount = 1, scanRunning = false)
        check(!active.allowed)
        check(active.reason == "LIVE_SESSION_STARTING_OR_ACTIVE")

        val creating =
            ChannelScanManager.backgroundMaintenanceStartDecision(
                activeLiveSessionCount = 0,
                scanRunning = false,
                sessionCreationInProgress = true,
            )
        check(!creating.allowed)
        check(creating.reason == "LIVE_SESSION_STARTING_OR_ACTIVE")

        val scanRunning = ChannelScanManager.backgroundMaintenanceStartDecision(activeLiveSessionCount = 0, scanRunning = true)
        check(!scanRunning.allowed)
        check(scanRunning.reason == "SCAN_RUNNING")

        val idle = ChannelScanManager.backgroundMaintenanceStartDecision(activeLiveSessionCount = 0, scanRunning = false)
        check(idle.allowed)
        check(idle.reason == null)
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun liveSessionPreemptsBootAndBackgroundButNotSetupScan() {
        check(tunerPriorityHintUseCase(ScanPurpose.SETUP_SCAN) == TvInputService.PRIORITY_HINT_USE_CASE_TYPE_SCAN)
        check(tunerPriorityHintUseCase(ScanPurpose.BOOT_EPG_SYNC) == TvInputService.PRIORITY_HINT_USE_CASE_TYPE_BACKGROUND)
        check(tunerPriorityHintUseCase(ScanPurpose.BACKGROUND_MAINTENANCE) == TvInputService.PRIORITY_HINT_USE_CASE_TYPE_BACKGROUND)

        val idle = ChannelScanManager.liveSessionPreemptDecision(scanRunning = false, purpose = null)
        check(!idle.shouldCancel)
        check(!idle.deferBootEpgSync)

        val setup = ChannelScanManager.liveSessionPreemptDecision(scanRunning = true, purpose = ScanPurpose.SETUP_SCAN)
        check(!setup.shouldCancel)
        check(!setup.deferBootEpgSync)

        val boot = ChannelScanManager.liveSessionPreemptDecision(scanRunning = true, purpose = ScanPurpose.BOOT_EPG_SYNC)
        check(boot.shouldCancel)
        check(boot.deferBootEpgSync)
        check(boot.diagnosticReason == "LIVE_SESSION_PREEMPTED_RUNNING_BOOT_EPG_SYNC")

        val background =
            ChannelScanManager.liveSessionPreemptDecision(
                scanRunning = true,
                purpose = ScanPurpose.BACKGROUND_MAINTENANCE,
            )
        check(background.shouldCancel)
        check(!background.deferBootEpgSync)
        check(background.diagnosticReason == "LIVE_SESSION_PREEMPTED_RUNNING_BACKGROUND_MAINTENANCE")
    }

    @Test fun sectionStatusDiagnosticsAreBucketedByStatus() {
        check(SectionIngestController.statusBucket(SiStatus.OK) == "accepted")
        check(SectionIngestController.statusBucket(SiStatus.INVALID_SECTION) == "invalid_section")
        check(SectionIngestController.statusBucket(SiStatus.MALFORMED_DESCRIPTOR) == "malformed")
        check(SectionIngestController.statusBucket(SiStatus.INTERNAL_ERROR) == "malformed")
        // Sectionの受信は不要。選局単位の配送損失集計だけを検査する。
        val engine = AribSiEngine(object : ContextWrapper(null) {})
        try {
            val sections = SectionIngestController(engine)
            // 実放送のサービス名などを含まない最小構文。CRC-32/MPEG-2は有効。
            val actual =
                "42f00c7fe3c100007fe3ffed225f15"
                    .chunked(2)
                    .map { it.toInt(16).toByte() }
                    .toByteArray()
            val other =
                "46f00c7fe3c100007fe3ff06d36674"
                    .chunked(2)
                    .map { it.toInt(16).toByte() }
                    .toByteArray()
            check(sections.onSection(TsPid(0x11), actual).status == SiStatus.OK)
            check(sections.onSection(TsPid(0x11), other).status == SiStatus.OK)
            check("sdtActualAccepted=1 sdtOtherAccepted=1" in sections.sdtDeliveryDiagnostic())
            sections.recordSdtRead(TsPid(0x11), 0x42)
            sections.recordSdtRead(TsPid(0x11), 0x46)
            sections.recordSdtRead(TsPid(0), 0x42) // 他PIDはSDTとして計上しない
            sections.recordInputDeliveryLoss(TsPid(0x11), tableId = 0x42)
            sections.recordInputDeliveryLoss(TsPid(0))
            check(sections.inputDeliveryLossCount == 2)
            check("sdtPidDropped=1" in sections.sdtDeliveryDiagnostic())
            check("sdtActualRead=1 sdtOtherRead=1" in sections.sdtDeliveryDiagnostic())
            check("sdtActualDropped=1 sdtOtherDropped=0" in sections.sdtDeliveryDiagnostic())
            check("17:1" in sections.diagnosticSummary())
            check("0:1" in sections.diagnosticSummary())
            sections.resetForTune()
            check(sections.inputDeliveryLossCount == 0)
            check(
                sections.sdtDeliveryDiagnostic() ==
                    "sdtActualAccepted=0 sdtOtherAccepted=0 sdtPidDropped=0 " +
                    "sdtActualRead=0 sdtOtherRead=0 sdtActualDropped=0 sdtOtherDropped=0",
            )
        } finally {
            engine.close()
        }
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun sectionShortReadIsDiagnosticAndNotIngest() {
        check(
            SectionFilterPolicy.readDecision(expected = 64, actual = 64, sourceIsCurrent = true) == SectionFilterPolicy.ReadDecision.INGEST,
        )
        check(
            SectionFilterPolicy.readDecision(expected = 64, actual = 12, sourceIsCurrent = true) ==
                SectionFilterPolicy.ReadDecision.SHORT_READ,
        )
        check(
            SectionFilterPolicy.readDecision(expected = 64, actual = 0, sourceIsCurrent = true) ==
                SectionFilterPolicy.ReadDecision.READ_ERROR,
        )
        check(
            SectionFilterPolicy.readDecision(expected = 64, actual = 64, sourceIsCurrent = false) ==
                SectionFilterPolicy.ReadDecision.STALE_SOURCE,
        )
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun firstFrameTimeoutUsesGenerationAndNotificationState() {
        check(PlaybackPipeline.shouldTriggerFirstFrameTimeout(timeoutGeneration = 3, currentGeneration = 3, alreadyNotified = false))
        check(
            !PlaybackPipeline.shouldTriggerFirstFrameTimeout(timeoutGeneration = 2, currentGeneration = 3, alreadyNotified = false),
        )
        check(!PlaybackPipeline.shouldTriggerFirstFrameTimeout(timeoutGeneration = 3, currentGeneration = 3, alreadyNotified = true))
    }

    @Test fun tunerKeyTokenRejectsZeroAndOverSixteenBytes() {
        check(TunerKeyToken.fromOrNull(ByteArray(0)) == null)
        check(TunerKeyToken.fromOrNull(ByteArray(17)) == null)
        check(TunerKeyToken.fromOrNull(ByteArray(16)) != null)
        check(runCatching { TunerKeyToken(ByteArray(0)) }.isFailure)
        check(runCatching { TunerKeyToken(ByteArray(17)) }.isFailure)
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun programColumnsChangeOnlyWhenProjectedContentChanges() {
        val first = listOf(program(key, description = "desc"))
        val same = listOf(program(key, description = "desc"))
        val changedDescription = listOf(program(key, description = "updated"))
        val changedRating =
            listOf(
                program(
                    key,
                    description = "desc",
                    contentRatings =
                        listOf(
                            requireNotNull(
                                AribRatingMapper.toTvContentRatingString(
                                    AribParentalRating("JPN", 15),
                                    AribRatingMapper.BroadcastProfile.BS_CS,
                                ),
                            ),
                        ),
                ),
            )
        check(programColumnsForTest(first) == programColumnsForTest(same))
        check(
            programColumnsForTest(first) !=
                programColumnsForTest(changedDescription),
        )
        check(programColumnsForTest(first) != programColumnsForTest(changedRating))
    }

    @Test fun currentProgramChangeClearsTemporaryUnblocks() {
        val grants = TemporaryContentUnblocks()
        grants.updateProgram(key, 10)
        check(grants.grant(TvContentRating.UNRATED, 300, 100, 0))
        grants.updateProgram(key, 10)
        check(grants.contains(TvContentRating.UNRATED, 101, 1))
        grants.updateProgram(key, 11)
        check(!grants.contains(TvContentRating.UNRATED, 102, 2))
        check(grants.grant(TvContentRating.UNRATED, 300, 102, 2))
        grants.updateProgram(ServiceKey(4, 0x4010, 102), 11)
        check(!grants.contains(TvContentRating.UNRATED, 103, 3))
        check(grants.grant(TvContentRating.UNRATED, 300, 103, 3))
        grants.updateProgram(null, null)
        check(!grants.contains(TvContentRating.UNRATED, 104, 4))
    }

    @Test fun reusedEventIdAndScheduleExtensionCannotExtendAnOldUnblock() {
        val grants = TemporaryContentUnblocks()
        grants.updateProgram(key, 10)
        check(grants.grant(TvContentRating.UNRATED, 300, 100, 1000))
        grants.updateProgram(key, 10)
        check(grants.grant(TvContentRating.UNRATED, 900, 101, 1001))
        check(grants.nextDelayMillis(299, 1199) == 1L)
        check(!grants.contains(TvContentRating.UNRATED, 300, 1200))
        grants.updateProgram(key, 10)
        check(!grants.contains(TvContentRating.UNRATED, 600, 1500))
    }

    @Test fun clockRollbackDoesNotRenewTemporaryUnblockAndInvalidExpiryIsRejected() {
        val grants = TemporaryContentUnblocks()
        grants.updateProgram(key, 10)
        check(grants.grant(TvContentRating.UNRATED, 300, 100, 1000))
        check(!grants.contains(TvContentRating.UNRATED, 50, 1200))
        check(!grants.grant(TvContentRating.UNRATED, 100, 100, 1000))
        check(!grants.grant(TvContentRating.UNRATED, Long.MAX_VALUE, 0, 1000))
        check(grants.nextDelayMillis(100, 1200) == null)
        check(grants.grant(TvContentRating.UNRATED, 500, 100, 2000))
        grants.restrictEnd(200, 100, 2000)
        grants.restrictEnd(800, 101, 2001)
        check(grants.contains(TvContentRating.UNRATED, 199, 2099))
        check(!grants.contains(TvContentRating.UNRATED, 200, 2100))
    }

    private fun aribService(
        pmtPid: TsPid?,
        pcrPid: TsPid?,
        freeCaMode: Boolean?,
        streams: List<AribElementaryStream>,
    ) = com.maleicacid.tvinput.aribsi.AribService(
        serviceKey = key,
        name = "NHK",
        pmtPid = pmtPid,
        pcrPid = pcrPid,
        freeCaMode = freeCaMode,
        streams = streams,
    )

    private fun semanticFacts(
        serviceType: Int = 0x01,
        elementaryStreams: List<AribElementaryStream> = listOf(es(TsPid(0x101), 0x1b)),
        requiresCas: Boolean = false,
        freeCaMode: Boolean? = false,
    ) = ServiceSemanticFacts(
        serviceKey = key,
        serviceType = serviceType,
        pmtPidResolved = true,
        pmtParsed = true,
        pcrPidResolved = true,
        elementaryStreams = elementaryStreams,
        requiresCas = requiresCas,
        caDescriptorsResolved = true,
        freeCaMode = freeCaMode,
        smd =
            SmdSemanticFacts(
                descriptorPresent = true,
                syntaxValid = true,
                systemManagementId = 0,
                broadcastingFlag = 0,
                broadcastingIdentifier = 0,
                broadcastSystem = BroadcastSystem.ISDB_T,
                additionalBroadcastingIdentification = 0,
                additionalIdentificationInfoHex = "",
                semanticState = SmdSemanticState.SUPPORTED_BROADCAST,
                diagnostic = null,
            ),
        missingComponents = emptyList(),
        semanticDiagnostics = emptyList(),
        casFactsCanonicalJson =
            com.maleicacid.tvinput.tis
                .testCasFacts(requiresCas),
    )

    // 独立した既存入力を明示し、引数数だけを理由に別の状態保持型を導入しない。
    @Suppress("LongParameterList")
    private fun es(
        pid: TsPid,
        streamType: Int,
        componentTag: Int? = null,
        language: String? = null,
        dataComponentId: Int? = null,
        isCaption: Boolean = false,
        isSuperimpose: Boolean = false,
    ): AribElementaryStream =
        AribElementaryStream(
            elementaryPid = pid,
            streamType = streamType,
            componentTag = componentTag,
            componentType = null,
            streamContent = null,
            languageCodes = listOfNotNull(language),
            dataComponentId = dataComponentId,
            isCaption = isCaption,
            isSuperimpose = isSuperimpose,
        )

    private fun aribEvent(
        parentalRatings: List<AribParentalRating> = emptyList(),
        descriptorDiagnosticsCanonicalJson: String = "[]",
    ): AribEvent =
        AribEvent(
            serviceKey = key,
            stableIdentity =
                "{\"kind\":\"arib-event-v1\",\"originalNetworkId\":4,\"transportStreamId\":1" +
                    "6400,\"serviceId\":101,\"eventId\":1}",
            eventId = 1,
            startTimeMillis = 1_700_000_000_000L,
            durationMillis = 1_800_000L,
            title = "title",
            description = "desc",
            descriptors =
                AribEventDescriptors(
                    parentalRatings = parentalRatings,
                    diagnostics =
                        com.maleicacid.tvinput.aribsi.AribEventDiagnostics(
                            descriptorDiagnosticsCanonicalJson = descriptorDiagnosticsCanonicalJson,
                        ),
                ),
        )

    private fun AribEvent.withComponents(components: AribComponents): AribEvent =
        copy(descriptors = descriptors.copy(components = components))

    private fun componentsFromJson(obj: org.json.JSONObject): AribComponents =
        AribComponents(
            video = componentEntries(obj.optJSONArray("video")),
            audio = componentEntries(obj.optJSONArray("audio")),
            subtitle = componentEntries(obj.optJSONArray("subtitle")),
            data = componentEntries(obj.optJSONArray("data")),
        )

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    private fun componentEntries(array: org.json.JSONArray?): List<AribComponentEntry> =
        (0 until (array?.length() ?: 0)).mapNotNull { index ->
            val obj = array!!.optJSONObject(index) ?: return@mapNotNull null
            val pid = obj.optInt("esPid", -1)
            if (pid < 0) {
                null
            } else {
                AribComponentEntry(
                    esPid = TsPid(pid),
                    streamType = obj.optInt("streamType").takeIf { obj.has("streamType") },
                    componentTag = obj.optInt("componentTag").takeIf { obj.has("componentTag") },
                    componentType = obj.optInt("componentType").takeIf { obj.has("componentType") },
                    codec = obj.optString("codec").takeIf { !obj.isNull("codec") && it.isNotBlank() },
                    language = obj.optString("language").takeIf { !obj.isNull("language") && it.isNotBlank() },
                    dataComponentId = obj.optInt("dataComponentId").takeIf { obj.has("dataComponentId") && !obj.isNull("dataComponentId") },
                    captionServiceKind =
                        obj
                            .optString(
                                "captionServiceKind",
                            ).takeIf { !obj.isNull("captionServiceKind") && it.isNotBlank() },
                    parseStatus =
                        SiParseStatus.entries.single {
                            it.wireValue == obj.getString("parseStatus")
                        },
                )
            }
        }

    private fun descriptorDiagnosticsCanonicalJson(
        status: String,
        tag: Int,
    ): String =
        org.json
            .JSONArray()
            .put(
                org.json
                    .JSONObject()
                    .put("schema", "maleicacid.tv.descriptorDiagnostic")
                    .put("schemaVersion", 1)
                    .put("severity", "warning")
                    .put("code", status)
                    .put(
                        "scope",
                        org.json
                            .JSONObject()
                            .put("pid", 18)
                            .put("tableId", 78)
                            .put("tableIdExtension", 101)
                            .put("version", org.json.JSONObject.NULL)
                            .put("sectionNumber", org.json.JSONObject.NULL)
                            .put("originalNetworkId", 4)
                            .put("transportStreamId", 16400)
                            .put("serviceId", 101)
                            .put("eventId", 1),
                    ).put(
                        "descriptor",
                        org.json
                            .JSONObject()
                            .put("tag", tag)
                            .put("name", org.json.JSONObject.NULL)
                            .put("offset", 0)
                            .put("declaredLength", 0)
                            .put("actualRemainingLength", 0)
                            .put("parseStatus", status)
                            .put("rawPrefixHex", ""),
                    ).put("message", status),
            ).toString()

    private fun program(
        serviceKey: ServiceKey,
        description: String = "desc",
        contentRatings: List<String> = emptyList(),
    ): ProgramRecord =
        ProgramRecord(
            serviceKey = serviceKey,
            eventId = 1,
            stableIdentity =
                org.json
                    .JSONObject()
                    .put("kind", "arib-event-v1")
                    .put("originalNetworkId", serviceKey.originalNetworkId)
                    .put("transportStreamId", serviceKey.transportStreamId)
                    .put("serviceId", serviceKey.serviceId)
                    .put("eventId", 1)
                    .toString(),
            startTimeMillis = 1_700_000_000_000L,
            durationMillis = 1_800_000L,
            title = "title",
            description = description,
            contentRatings = contentRatings,
            casFactsCanonicalJson =
                com.maleicacid.tvinput.tis
                    .testCasFacts(false),
        )

    private fun makeSps(
        codedWidth: Int,
        codedHeight: Int,
        frameMbsOnly: Boolean,
        cropRight: Int = 0,
        cropBottom: Int = 0,
    ): ByteArray {
        require(codedWidth % 16 == 0)
        val frameMbsFactor = if (frameMbsOnly) 1 else 2
        require(codedHeight % (16 * frameMbsFactor) == 0)
        val bits = BitWriter()
        bits.writeBits(66, 8) // プロファイル識別子 baseline
        bits.writeBits(0, 8) // 制約フラグ
        bits.writeBits(30, 8) // レベル識別子
        bits.writeUE(0) // SPS 識別子
        bits.writeUE(0) // frame_num 上限補正値
        bits.writeUE(0) // 表示順序型
        bits.writeUE(0) // 表示順序 LSB 上限補正値
        bits.writeUE(1) // 参照フレーム数上限
        bits.writeBit(0) // frame_num 欠落許可フラグ
        bits.writeUE(codedWidth / 16 - 1)
        bits.writeUE(codedHeight / (16 * frameMbsFactor) - 1)
        bits.writeBit(if (frameMbsOnly) 1 else 0)
        if (!frameMbsOnly) bits.writeBit(0) // MB 適応フレームフィールドフラグ
        bits.writeBit(1) // 8x8 直接推定フラグ
        val hasCrop = cropRight != 0 || cropBottom != 0
        bits.writeBit(if (hasCrop) 1 else 0)
        if (hasCrop) {
            bits.writeUE(0)
            bits.writeUE(cropRight)
            bits.writeUE(0)
            bits.writeUE(cropBottom)
        }
        return byteArrayOf(0, 0, 0, 1, 0x67) + bits.toRbsp()
    }

    private class BitWriter {
        private val bits = mutableListOf<Int>()

        fun writeBit(value: Int) {
            bits += value and 1
        }

        fun writeBits(
            value: Int,
            count: Int,
        ) {
            for (i in count - 1 downTo 0) writeBit(value ushr i)
        }

        fun writeUE(value: Int) {
            val codeNum = value + 1
            val size = 32 - Integer.numberOfLeadingZeros(codeNum)
            repeat(size - 1) { writeBit(0) }
            writeBits(codeNum, size)
        }

        fun toRbsp(): ByteArray {
            writeBit(1)
            while (bits.size % 8 != 0) writeBit(0)
            return ByteArray(bits.size / 8) { index ->
                var b = 0
                repeat(8) { bit -> b = (b shl 1) or bits[index * 8 + bit] }
                b.toByte()
            }
        }
    }

    private class FakeStore : TvProviderWriter.ChannelStore {
        private var nextChannelId = 1L
        private var nextProgramId = 100L
        val channels = LinkedHashMap<Long, ContentValues>()
        val programs = LinkedHashMap<Long, ContentValues>()

        override fun readCanonicalGenres(
            channelId: Long,
            programIds: Set<Long>,
        ): Result<Map<Long, String?>> =
            Result.success(
                programs
                    .filter { (id, values) ->
                        id in programIds && values.getAsLong(TvContract.Programs.COLUMN_CHANNEL_ID) == channelId
                    }.mapValues { it.value.getAsString(TvContract.Programs.COLUMN_CANONICAL_GENRE) },
            )

        override fun indexInitialBrowsablePendingChannelIds(keys: Set<ServiceKey>): Result<Map<ServiceKey, Long>> =
            Result.success(
                channels.entries
                    .mapNotNull { (id, values) ->
                        if (values.getAsLong(TvContract.Channels.COLUMN_INTERNAL_PROVIDER_FLAG1) != 1L) {
                            null
                        } else {
                            val key =
                                ServiceKey(
                                    values.getAsInteger(TvContract.Channels.COLUMN_ORIGINAL_NETWORK_ID),
                                    values.getAsInteger(TvContract.Channels.COLUMN_TRANSPORT_STREAM_ID),
                                    values.getAsInteger(TvContract.Channels.COLUMN_SERVICE_ID),
                                )
                            if (key in keys) key to id else null
                        }
                    }.toMap(),
            )

        override fun indexExistingChannelIds(
            keys: Set<ServiceKey>,
            satelliteServices: MutableSet<ServiceKey>?,
        ): Result<Map<ServiceKey, Long>> =
            Result.success(
                buildMap {
                    channels.forEach { (id, values) ->
                        val key =
                            ServiceKey(
                                values.getAsInteger(TvContract.Channels.COLUMN_ORIGINAL_NETWORK_ID),
                                values.getAsInteger(TvContract.Channels.COLUMN_TRANSPORT_STREAM_ID),
                                values.getAsInteger(TvContract.Channels.COLUMN_SERVICE_ID),
                            )
                        if (key in keys && !containsKey(key)) put(key, id)
                    }
                },
            )

        override fun insertChannel(values: ContentValues): Result<Long?> {
            val id = nextChannelId++
            channels[id] = ContentValues(values)
            return Result.success(id)
        }

        override fun updateChannel(
            channelId: Long,
            values: ContentValues,
        ): Result<Int> {
            channels.getValue(channelId).putAll(values)
            return Result.success(1)
        }

        // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
        @Suppress("MaxLineLength")
        override fun indexExistingProgramsForService(channelId: Long): Result<Map<String, Long>> =
            Result.success(
                programs.entries
                    .mapNotNull { (id, v) ->
                        if (v.getAsLong(TvContract.Programs.COLUMN_CHANNEL_ID) != channelId) return@mapNotNull null
                        val key =
                            TvProviderWriter.parseProgramKey(v.getAsByteArray(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA))
                                ?: return@mapNotNull null
                        key to id
                    }.toMap(),
            )

        override fun indexExistingProgramEntriesForWindow(
            channelId: Long,
            windowStartMs: Long,
            windowEndMs: Long,
        ): Result<TvProviderWriter.ExistingProgramIndex> =
            Result.success(
                TvProviderWriter.ExistingProgramIndex(
                    programs.entries
                        .mapNotNull { (id, values) ->
                            if (values.getAsLong(TvContract.Programs.COLUMN_CHANNEL_ID) != channelId) {
                                return@mapNotNull null
                            }
                            val start = values.getAsLong(TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS)
                            val end = values.getAsLong(TvContract.Programs.COLUMN_END_TIME_UTC_MILLIS)
                            if (end <= windowStartMs || start >= windowEndMs) return@mapNotNull null
                            val key =
                                TvProviderWriter.parseProgramKey(
                                    values.getAsByteArray(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA),
                                ) ?: return@mapNotNull null
                            key to TvProviderWriter.ExistingProgramIndexEntry(id, start, end)
                        }.groupBy({ it.first }, { it.second }),
                ),
            )

        override fun deleteObsoletePrograms(
            channelId: Long,
            validProgramKeys: Set<String>,
            windowStartMs: Long,
            windowEndMs: Long,
        ): Result<Int> = testDeleteObsoletePrograms(programs, channelId, validProgramKeys, windowStartMs, windowEndMs)

        override fun upsertProgramsBatch(
            requests: List<TvProviderWriter.ProgramUpsertRequest>,
        ): Result<List<TvProviderWriter.ProgramUpsertOutcome>> =
            testUpsertProgramsBatch(
                programs,
                requests,
                allocateId = { nextProgramId++ },
            )
    }
}
