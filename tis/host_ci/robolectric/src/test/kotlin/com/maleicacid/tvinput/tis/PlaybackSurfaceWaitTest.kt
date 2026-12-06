@file:Suppress("MagicNumber")

package com.maleicacid.tvinput.tis

import android.media.tv.tuner.Tuner
import android.media.tv.tuner.filter.Filter
import com.maleicacid.tvinput.aribsi.AribElementaryStream
import com.maleicacid.tvinput.aribsi.AribService
import com.maleicacid.tvinput.aribsi.BroadcastSystem
import com.maleicacid.tvinput.aribsi.NativeAribCaptionFactParser
import com.maleicacid.tvinput.aribsi.ServiceSemanticFacts
import com.maleicacid.tvinput.aribsi.SmdSemanticFacts
import com.maleicacid.tvinput.aribsi.SmdSemanticState
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.common.TsPid
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import org.robolectric.shadow.api.Shadow
import org.robolectric.util.ReflectionHelpers

@RunWith(RobolectricTestRunner::class)
@Config(
    sdk = [35],
    instrumentedPackages = ["com.maleicacid.tvinput.aribsi.AribSiEngine"],
    shadows = [TunerFrontendLeaseTransitionTest.SiEngineBoundary::class],
)
class PlaybackSurfaceWaitTest {
    @Test
    fun audioOnlyServiceAdvertisesAndSelectsItsCaptionLanguage() {
        withSurfaceWaitSession(audioOnly = true, caption = true) { session, service ->
            val controller =
                session.javaClass
                    .getDeclaredField("tunerController")
                    .apply { isAccessible = true }
                    .get(session) as TunerController
            val caption = service.streams.first { it.isCaption }

            ReflectionHelpers.callInstanceMethod<Unit>(
                controller,
                "prepareCaptionInput",
                ReflectionHelpers.ClassParameter.from(AribElementaryStream::class.java, caption),
            )
            @Suppress("UNCHECKED_CAST", "MaxLineLength")
            val languages =
                TunerController::class.java
                    .getDeclaredField("captionLanguagesByPid")
                    .apply { isAccessible = true }
                    .get(controller) as java.util.concurrent.ConcurrentHashMap<TsPid, List<NativeAribCaptionFactParser.Language>>
            languages[caption.elementaryPid] =
                listOf(NativeAribCaptionFactParser.Language(0, "jpn", 0, true, null, 0, 0, 0))
            session.javaClass
                .getDeclaredMethod("updateTracks", AribService::class.java)
                .apply { isAccessible = true }
                .invoke(session, service)
            val selected =
                session.javaClass
                    .getDeclaredField("selectedSubtitleTrackId")
                    .apply { isAccessible = true }
                    .get(session)
            check(selected == TunerSelectionPolicy.trackIdForSubtitle(caption))
        }
    }

    @Test fun surfaceWaitDoesNotTurnRepeatedLiveUpdatesIntoPlaybackAttempts() {
        withSurfaceWaitSession(audioOnly = false) { session, service ->
            val state = session.javaClass.getDeclaredField("playbackState").apply { isAccessible = true }
            val diagnostic =
                session.javaClass
                    .getDeclaredField("lastPlaybackGateDiagnostic")
                    .apply { isAccessible = true }
            val start =
                session.javaClass
                    .getDeclaredMethod("maybeStartPlayback", AribService::class.java)
                    .apply { isAccessible = true }
            for (before in listOf(PlaybackStartState.Idle, PlaybackStartState.Stopped)) {
                state.set(session, before)
                repeat(3) {
                    check(start.invoke(session, service) == false)
                    check(state.get(session) == before)
                    check((diagnostic.get(session) as String).contains("START_WAITING_SURFACE"))
                }
            }
        }
    }

    @Suppress("LongMethod")
    @Test
    @Config(shadows = [PlaybackFilterAdmissionTest.NativeTuner::class, PlaybackFilterAdmissionTest.NativeFilter::class])
    fun audioOnlyPlaybackCanRemainStartedWithoutSurface() {
        withSurfaceWaitSession(audioOnly = true, caption = true) { session, service ->
            val controller =
                session.javaClass
                    .getDeclaredField("tunerController")
                    .apply { isAccessible = true }
                    .get(session) as TunerController
            val selection = controller.selectAvStreams(service.serviceKey, service.pcrPid, service.streams)
            val request = PlaybackStartRequest(selection, requiresCas = false, casLinkageReady = false)
            val before = PlaybackStartState.Started(request, 7L)
            set(session, "playbackState", before)
            val pipeline = ReflectionHelpers.getField<PlaybackPipeline>(controller, "playbackPipeline")
            val executor = ReflectionHelpers.getField<LifecycleSerialExecutor>(pipeline, "executor")
            val tuner = Tuner(RuntimeEnvironment.getApplication(), null, 0)
            val caption = checkNotNull(selection.subtitle)
            val createFilter =
                PlaybackPipeline::class.java.declaredMethods
                    .single { it.name.startsWith("createAndStartCaptionPesFilter-") }
                    .apply { isAccessible = true }
            val original =
                executor.callControl(5_000L) {
                    set(pipeline, "activeTuner", tuner)
                    set(pipeline, "activeSelection", selection)
                    set(pipeline, "playbackGeneration", before.pipelineGeneration)
                    val sourceId = TunerSelectionPolicy.subtitleSourceId(caption)
                    createFilter.invoke(pipeline, tuner, caption, sourceId, false) as Filter
                }
            val languages =
                ReflectionHelpers.getField<MutableMap<TsPid, List<NativeAribCaptionFactParser.Language>>>(
                    controller,
                    "captionLanguagesByPid",
                )
            val japanese = NativeAribCaptionFactParser.Language(0, "jpn", 0, true, null, 0, 0, 0)
            languages[caption.elementaryPid] = listOf(japanese)
            val start =
                session.javaClass
                    .getDeclaredMethod("maybeStartPlayback", AribService::class.java)
                    .apply { isAccessible = true }
            val originalNative = Shadow.extract<PlaybackFilterAdmissionTest.NativeFilter>(original)
            check(start.invoke(session, service) == true && originalNative.closes == 0)
            check(controller.tracksFor(listOf(caption)).single().language == "jpn")
            val newCaption = caption.copy(componentTag = 0x31)
            val newService = service.copy(streams = service.streams.map { if (it == caption) newCaption else it })
            Shadow.extract<PlaybackFilterAdmissionTest.NativeTuner>(tuner).failNextOpenAt = "start"
            check(start.invoke(session, newService) == true && originalNative.closes == 1)
            check(ReflectionHelpers.getField<Filter?>(pipeline, "subtitleFilter") == null)
            check(ReflectionHelpers.getField<Any>(pipeline, "activeSelection") == selection)
            check(start.invoke(session, newService) == true && originalNative.closes == 1)
            val replacement = ReflectionHelpers.getField<Filter>(pipeline, "subtitleFilter")
            check(replacement !== original)
            val restartSelection = ReflectionHelpers.getField<Any>(pipeline, "activeSelection")
            check(restartSelection == selection.copy(subtitle = newCaption))
            check(controller.tracksFor(listOf(caption, newCaption)).isEmpty())
            languages[caption.elementaryPid] = listOf(japanese.copy(iso639LanguageCode = "eng"))
            val newTrack = controller.tracksFor(listOf(newCaption)).single()
            check(newTrack.id == TunerSelectionPolicy.trackIdForSubtitle(newCaption) && newTrack.language == "eng")
            check(controller.tracksFor(listOf(caption)).isEmpty())
            check(start.invoke(session, newService) == true)
            check(ReflectionHelpers.getField<Filter>(pipeline, "subtitleFilter") === replacement)
            check(ReflectionHelpers.getField<Long>(pipeline, "playbackGeneration") == before.pipelineGeneration)
            check(
                session.javaClass
                    .getDeclaredField("playbackState")
                    .apply { isAccessible = true }
                    .get(session) == before,
            )

            val audio = checkNotNull(request.selection.audio)
            val oldAac =
                audio.copy(
                    streamType = 0x0f,
                    codec = "AAC-LC",
                    codecFacts = audio.codecFacts.copy(audioConfigHex = "118004c80000001000"),
                )
            val newAac = oldAac.copy(codecFacts = oldAac.codecFacts.copy(audioConfigHex = "118004c8000000100141"))
            val failedRequest = PlaybackStartRequest(request.selection.copy(audio = oldAac), false, false)
            val failed = PlaybackStartState.Failed(failedRequest, before.pipelineGeneration)
            set(session, "playbackState", failed)
            val updatedService = newService.copy(streams = newService.streams.map { if (it == audio) newAac else it })
            check(
                CodecFormatPolicy.sameAudioConfiguration(
                    failedRequest.selection,
                    failedRequest.selection.copy(audio = newAac),
                ),
            )
            repeat(100) {
                check(start.invoke(session, updatedService) == false)
                val diagnostic = ReflectionHelpers.getField<String>(session, "lastPlaybackGateDiagnostic")
                check(diagnostic.contains(" stage=START_SKIPPED ")) { diagnostic }
            }
            check(failedRequest.selection.audio == newAac)
            check(ReflectionHelpers.getField<PlaybackStartState>(session, "playbackState") === failed)
            check(ReflectionHelpers.getField<Long>(pipeline, "playbackGeneration") == before.pipelineGeneration)
        }
    }

    // 実Sessionの開始判定を実行する。Controllerの資源は未接続で、不要な開始への到達を失敗にする。
    @Suppress("LongMethod")
    private fun withSurfaceWaitSession(
        audioOnly: Boolean,
        caption: Boolean = false,
        block: (MaleicacidLiveSession, AribService) -> Unit,
    ) {
        val context = RuntimeEnvironment.getApplication()
        val session = MaleicacidLiveSession(context, context, "surface-wait-test", "surface-wait-test")
        try {
            val key = ServiceKey(4, 1, 1)
            val stream = AribElementaryStream(TsPid(0x101), if (audioOnly) 0x03 else 0x02, null, null, null)
            val captionStreams =
                if (caption) {
                    listOf(AribElementaryStream(TsPid(0x130), 0x06, null, null, null, isCaption = true))
                } else {
                    emptyList()
                }
            val avStreams =
                if (audioOnly) {
                    listOf(stream)
                } else {
                    listOf(stream, AribElementaryStream(TsPid(0x102), 0x03, null, null, null))
                }
            val streams = avStreams + captionStreams
            val service =
                AribService(
                    serviceKey = key,
                    name = "test",
                    serviceType = if (audioOnly) 0x02 else 0x01,
                    pcrPid = TsPid(0x101),
                    freeCaMode = false,
                    streams = streams,
                )
            val facts =
                ServiceSemanticFacts(
                    serviceKey = key,
                    serviceType = service.serviceType,
                    pmtPidResolved = true,
                    pmtParsed = true,
                    pcrPidResolved = true,
                    elementaryStreams = service.streams,
                    requiresCas = false,
                    caDescriptorsResolved = true,
                    freeCaMode = false,
                    smd =
                        SmdSemanticFacts(
                            true,
                            true,
                            0x0300,
                            0,
                            3,
                            BroadcastSystem.ISDB_T,
                            0,
                            "",
                            SmdSemanticState.SUPPORTED_BROADCAST,
                            null,
                        ),
                    missingComponents = emptyList(),
                    semanticDiagnostics = emptyList(),
                    casFactsCanonicalJson = testCasFacts(false),
                )
            val programs =
                com.maleicacid.tvinput.aribsi.ProgramPublishSnapshot(
                    discoveryProfile = com.maleicacid.tvinput.aribsi.SiDiscoveryProfile.ISDB_T,
                    ingestSequence = 1L,
                    events = emptyList(),
                    updateWindows = emptyList(),
                    semanticFactsByServiceKey = mapOf(key to facts),
                    descriptorDiagnostics = emptyList(),
                    parserDiagnostics = emptyList(),
                )
            val snapshot =
                com.maleicacid.tvinput.aribsi.LivePlaybackSnapshot(
                    1L,
                    programs,
                    1L,
                    listOf(service),
                    emptyList(),
                    emptyMap(),
                    emptyList(),
                    mapOf(key to facts),
                    emptyList(),
                    emptyList(),
                )
            check(
                com.maleicacid.tvinput.aribsi.ServicePolicyEvaluator
                    .evaluateLive(snapshot, key)
                    .livePlaybackEligible(false),
            )
            set(session, "currentService", key)
            set(session, "latestLiveSnapshot", snapshot)
            block(session, service)
        } finally {
            session.onRelease()
        }
    }
}

private fun set(
    target: Any,
    name: String,
    value: Any,
) {
    target.javaClass
        .getDeclaredField(name)
        .apply { isAccessible = true }
        .set(target, value)
}
