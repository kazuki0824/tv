@file:Suppress("MagicNumber")

package com.maleicacid.tvinput.tis

import android.app.AlarmManager
import android.graphics.Bitmap
import android.graphics.Canvas
import android.media.MediaSync
import android.media.MediaTimestamp
import android.media.tv.TvTrackInfo
import android.media.tv.tuner.Tuner
import android.media.tv.tuner.filter.Filter
import android.media.tv.tuner.filter.FilterEvent
import android.media.tv.tuner.filter.PesEvent
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import com.maleicacid.tvinput.aribsi.AribElementaryStream
import com.maleicacid.tvinput.aribsi.AribService
import com.maleicacid.tvinput.aribsi.AribSiEngine
import com.maleicacid.tvinput.aribsi.BroadcastSystem
import com.maleicacid.tvinput.aribsi.LivePlaybackSnapshot
import com.maleicacid.tvinput.aribsi.NativeAribCaptionFactParser
import com.maleicacid.tvinput.aribsi.NativeAribCaptionRenderer
import com.maleicacid.tvinput.aribsi.SectionIngestController
import com.maleicacid.tvinput.aribsi.ServiceSemanticFacts
import com.maleicacid.tvinput.aribsi.SiStatus
import com.maleicacid.tvinput.aribsi.SmdSemanticFacts
import com.maleicacid.tvinput.aribsi.SmdSemanticState
import com.maleicacid.tvinput.common.CaptionPtsMillis
import com.maleicacid.tvinput.common.CaptionTimestamp
import com.maleicacid.tvinput.common.FrequencyHz
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.common.StreamSelector
import com.maleicacid.tvinput.common.TsPid
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import org.robolectric.shadow.api.Shadow
import org.robolectric.shadows.ShadowAlarmManager
import org.robolectric.shadows.ShadowSystemClock
import org.robolectric.util.ReflectionHelpers
import java.io.File
import java.time.Duration
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
@GraphicsMode(GraphicsMode.Mode.NATIVE)
// 同一Sessionの選択・描画・解放fixtureを共有し、行数だけで境界試験を分割しない。
@Suppress("LargeClass")
class PlaybackSurfaceWaitTest {
    @Test
    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    fun monomediaAudioIsNeitherAdvertisedNorRestoredAsProgramAudio() {
        withSurfaceWaitSession(audioOnly = false, key = ServiceKey(32397, 32397, 23656)) { session, service ->
            val controller = ReflectionHelpers.getField<TunerController>(session, "tunerController")
            val main = AribElementaryStream(TsPid(5124), 0x0f, 0x10, null, null)
            val data = main.copy(elementaryPid = TsPid(4208), componentTag = 0x70)
            val saved = TunerSelectionPolicy.trackIdForAudio(data)
            for (streams in listOf(listOf(data, main), listOf(main, data), listOf(data))) {
                val expected = main.takeIf { it in streams }
                val tracks = controller.tracksFor(streams).filter { it.type == TvTrackInfo.TYPE_AUDIO }
                check(tracks.map { it.pid } == listOfNotNull(expected?.elementaryPid))
                check(controller.selectAvStreams(service.serviceKey, service.pcrPid, streams).audio == expected)
                check(controller.selectAvStreams(service.serviceKey, service.pcrPid, streams, saved).audio == expected)
            }
            for (tag in listOf(0x40, 0x70, 0x7f)) {
                check(!TunerSelectionPolicy.isSupportedAudioStream(data.copy(componentTag = tag)))
            }
            // 番組音声に割り当てられたタグと、タグ未取得の既存互換動作を検査する。
            for (tag in listOf(null, 0x11, 0x2f, 0x83, 0x85)) {
                check(TunerSelectionPolicy.isSupportedAudioStream(main.copy(componentTag = tag)))
            }
        }
    }

    @Test
    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    fun fixedCaptionPesConnectsTunerCallbackToSessionSelectionAndOff() {
        val fixture = File(checkNotNull(System.getProperty("realTs.fixtureDirectory")), "test.ts")
        val payloads = RealTsCaptionFactTest().captionPayloads(fixture.readBytes())
        // 実放送の連続する管理・本文PESを、それぞれ一度だけ受信する。
        verifyTelevisionCaption(payloads[1], payloads[2])
    }

    @Test
    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    fun selectionRetainsManagementWritingFormatBeforeFirstStatement() {
        // AグループのFormat=10 (720×480) と、書式指定を含まない本文「ABC」。
        fun pes(
            hex: String,
            pts: Long,
        ) = RealTsCaptionFactTest.CaptionPes(hex.chunked(2).map { it.toInt(16).toByte() }.toByteArray(), pts)
        verifyTelevisionCaption(
            pes("80fff0000000000a3f011a6a706ea00000008736", 1_000L),
            pes("80fff004000000103f00000c1f200000071c45450e414243c768", 2_000L),
            distinguishUnprimed = true,
        )
    }

    @Test
    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    fun selectedCaptionRestartsAfterManagementReceptionExpires() {
        fun pes(
            hex: String,
            pts: Long,
        ) = RealTsCaptionFactTest.CaptionPes(hex.chunked(2).map { it.toInt(16).toByte() }.toByteArray(), pts)
        verifyTelevisionCaption(
            pes("80fff0000000000a3f011a6a706e80000000b078", 1_000L),
            pes("80fff004000000103f00000c1f200000071c45450e414243c768", 2_000L),
            resumedManagement = pes("80fff0000000000a3f011a6a706ea00000008736", 3_000L),
        )
    }

    @Test
    fun expiredManagementAlarmDoesNotResetNewLinkedStatement() {
        withSurfaceWaitSession(audioOnly = true, caption = true) { session, service ->
            val controller = ReflectionHelpers.getField<TunerController>(session, "tunerController")
            val pipeline = ReflectionHelpers.getField<PlaybackPipeline>(controller, "playbackPipeline")
            val owner = ReflectionHelpers.getField<LifecycleSerialExecutor>(pipeline, "executor")
            val caption = service.streams.single { it.isCaption }
            val stream = caption.copy(isCaption = false, isSuperimpose = true, captionTiming = 0x02)
            val input = beginCaptionInput(controller, stream)
            var expiries = 0
            var timedStatements = 0
            controller.setOnSubtitlePesCallback({ _, _, _ -> expiries++ }) { _, _, _, _, statementTime, _ ->
                if (statementTime != null) timedStatements++
            }
            val callback: (Long, String, PlaybackPipeline.CaptionInput, ByteArray, CaptionTimestamp) -> Unit =
                ReflectionHelpers.getField(pipeline, "onSubtitlePes")

            fun receive(hex: String) {
                owner.callControl(5_000L) {
                    val pes = sectionBytes(hex)
                    callback(pipeline.playbackGeneration, input.sourceId, input, pes, CaptionTimestamp.NoPts)
                }
            }

            receive("81ff00000000000a000100656e671000000099b7")
            val tasks =
                ReflectionHelpers.getField<Map<PlaybackPipeline.CaptionInput, AlarmManager.OnAlarmListener>>(
                    pipeline,
                    "captionManagementExpiryTasks",
                )
            val queued = owner.callControl(5_000L) { tasks.getValue(input) }
            ShadowSystemClock.simulateDeepSleep(Duration.ofMillis(180_001))
            receive("81fff00400010003401200a9ad")
            queued.onAlarm()
            receive("81fff00401010003051230d1c2")
            check(expiries == 1 && timedStatements == 1)
        }
    }

    @Test
    fun subtitleIntentSurvivesExpiryWithAnotherAdvertisedInput() {
        verifySubtitleIntentAfterExpiry(removeInput = false)
        verifySubtitleIntentAfterExpiry(removeInput = true)
        verifySubtitleIntentAfterExpiry(removeInput = true, disableSubtitle = true)
        verifyRetiredSubtitleIntentDoesNotFollowReturnedPid()
        for (retired in listOf(false, true)) {
            verifyRetiredSubtitleIntentDoesNotFollowReturnedPid(retireBeforeManagement = retired)
        }
    }

    @Suppress("LongMethod", "MaxLineLength")
    private fun verifyRetiredSubtitleIntentDoesNotFollowReturnedPid(retireBeforeManagement: Boolean? = null) {
        val management = RealTsCaptionFactTest.CaptionPes(sectionBytes("80fff0000000000f3f021a6a706ea03a656e67a0000000bdf9"), 1_000L)
        withSurfaceWaitSession(
            audioOnly = true,
            caption = true,
            secondCaption = true,
            key = ServiceKey(0x11, 0x11, 1),
        ) { session, service ->
            val controller = ReflectionHelpers.getField<TunerController>(session, "tunerController")
            val (other, wanted) =
                service.streams.filter(TunerSelectionPolicy::isCaptionStream).mapIndexed { index, stream ->
                    stream.copy(componentTag = 0x31 + index, dataComponentId = 8, captionTiming = 1)
                }
            val tuned = service.copy(streams = service.streams.filterNot(TunerSelectionPolicy::isCaptionStream) + listOf(other, wanted))
            val snapshot = ReflectionHelpers.getField<LivePlaybackSnapshot>(session, "latestLiveSnapshot")
            set(session, "latestLiveSnapshot", snapshot.copy(services = listOf(tuned)))
            val channel =
                TunerController.ResolvedChannel(
                    null,
                    "surface-wait-test",
                    service.serviceKey,
                    0x01,
                    "test",
                    "1",
                    "ISDB_T",
                    FrequencyHz(473_000_000L),
                    StreamSelector.NONE,
                    null,
                    null,
                )
            val pmtPid = TsPid(0x100)
            prepareCaptionPmtUpdates(session, controller, channel, pmtPid, audioOnly = true)
            controller.onSection(
                pmtPid,
                sectionBytes("02b02c0001c10000e101f00003e101f00006e114f008520131fd0300080106e115f008520132fd03000801e321b1aa"),
            )
            val published = mutableListOf<List<TvTrackInfo>>()
            val selected = mutableListOf<String?>()
            observeCaptionTracks(session, published, selected)
            session.onSetCaptionEnabled(true)
            awaitSession(session)
            beginCaptionInput(controller, other)
            val original = beginCaptionInput(controller, wanted)
            deliver(session, TunerSelectionPolicy.subtitleSourceId(other), management)
            val twoLanguages =
                RealTsCaptionFactTest.CaptionPes(
                    sectionBytes("80fff0000000000f3f021a6a706ea03a656e67a0000000bdf9"),
                    4_000L,
                )
            deliver(session, TunerSelectionPolicy.subtitleSourceId(wanted), twoLanguages)
            val wantedId = TunerSelectionPolicy.trackIdForSubtitle(wanted, 2)
            check(session.onSelectTrack(TvTrackInfo.TYPE_SUBTITLE, wantedId))
            awaitSession(session)
            check(selected.last() == wantedId)
            if (retireBeforeManagement != null) {
                verifyRetryInputBinding(session, controller, channel, wanted, retireBeforeManagement)
                val expected = TunerSelectionPolicy.trackIdForSubtitle(wanted, if (retireBeforeManagement) 1 else 2)
                check(selected.last() == expected)
                return@withSurfaceWaitSession
            }

            verifyPatRefreshPreservesSubtitleIntent(session, controller, original, twoLanguages)
            controller.onSection(pmtPid, sectionBytes("02b01f0001c50000e101f00003e101f00006e114f008520131fd0300080111b59ac8"))
            controller.onSection(
                pmtPid,
                sectionBytes("02b02c0001c70000e101f00003e101f00006e114f008520131fd0300080106e115f008520132fd03000801d4c5837a"),
            )
            val returned = beginCaptionInput(controller, wanted)
            check(!original.isCurrent && returned !== original)
            val oldIntent = subtitleIntent(session)
            val av = controller.selectAvStreams(service.serviceKey, service.pcrPid, tuned.streams, preferredSubtitleIntent = oldIntent)
            check(av.subtitle?.elementaryPid == other.elementaryPid)
            deliver(session, TunerSelectionPolicy.subtitleSourceId(wanted), twoLanguages, input = returned)
            val otherId = TunerSelectionPolicy.trackIdForSubtitle(other)
            check(published.last().count { it.type == TvTrackInfo.TYPE_SUBTITLE } == 4)
            check(selected.last() == otherId)
        }
    }

    // 通常視聴中のPAT改版と同じPIDのPMT再送・新版で、同じ字幕入力への第2言語希望を保持する。
    @Suppress("LongMethod", "MaxLineLength")
    private fun verifyPatRefreshPreservesSubtitleIntent(
        session: MaleicacidLiveSession,
        controller: TunerController,
        input: PlaybackPipeline.CaptionInput,
        management: RealTsCaptionFactTest.CaptionPes,
    ) {
        val engine = ReflectionHelpers.getField<AribSiEngine>(session, "aribSiEngine")
        val owner = ReflectionHelpers.getField<LifecycleSerialExecutor>(session, "sessionExecutor")
        val pipeline = ReflectionHelpers.getField<PlaybackPipeline>(controller, "playbackPipeline")
        val key = ReflectionHelpers.getField<ServiceKey>(session, "currentService")
        val wanted = checkNotNull(subtitleIntent(session))
        check(wanted.input === input && wanted.languageId == 2)

        fun refreshTracks(pmtParsed: Boolean) {
            val snapshot = engine.publicationSnapshotReader().invoke()
            val current = snapshot.services.single { it.serviceKey == key }
            check(snapshot.semanticFactsByServiceKey.getValue(key).pmtParsed == pmtParsed)
            if (!pmtParsed) check(current.streams.isEmpty())
            owner.callControl(5_000L) {
                set(session, "latestLiveSnapshot", snapshot)
                ReflectionHelpers.callInstanceMethod<Unit>(
                    session,
                    "updateTracks",
                    ReflectionHelpers.ClassParameter.from(AribService::class.java, current),
                )
                check(subtitleIntent(session) == wanted)
                if (!pmtParsed) {
                    check(ReflectionHelpers.getField<Set<TvTrackInfo>>(session, "publishedTracks").isEmpty())
                    check(ReflectionHelpers.getField<String?>(session, "publishedSubtitleTrackId") == null)
                }
            }
            awaitSession(session)
        }

        val sections =
            listOf(
                "00b0110011c300000001e1000002e100c394d871" to
                    "02b02c0001c10000e101f00003e101f00006e114f008520131fd0300080106e115f008520132fd03000801e321b1aa",
                "00b0110011c500000001e1000002e100dffdf37b" to
                    "02b02c0001c30000e101f00003e101f00006e114f008520131fd0300080106e115f008520132fd030008010dc2ab77",
            )
        for ((index, pair) in sections.withIndex()) {
            if (index == 1) {
                ShadowSystemClock.advanceBy(Duration.ofSeconds(181))
                for (alarm in captionAlarms().scheduledAlarms.filter { it.tag == "字幕管理" }) {
                    fireCaptionExpiry(alarm, session, pipeline)
                }
                check(input.languages.isEmpty())
            }
            controller.onSection(TsPid.PAT, sectionBytes(pair.first))
            refreshTracks(pmtParsed = false)
            controller.onSection(TsPid(0x100), sectionBytes(pair.second))
            refreshTracks(pmtParsed = true)
            check(input.isCurrent)
            if (index == 1) {
                for (current in captionInputsOf(controller).values) {
                    deliver(session, current.sourceId, management, input = current)
                }
            }
            check(subtitleIntent(session) == wanted)
            check(
                ReflectionHelpers.getField<String?>(session, "publishedSubtitleTrackId") ==
                    TunerSelectionPolicy.trackIdForSubtitle(input.stream, 2),
            )
        }
    }

    // 内部再試行と管理受信の間にPMTが変わる場合も、最初に成立した実入力の寿命だけで選択する。
    @Suppress("LongMethod", "MaxLineLength")
    private fun verifyRetryInputBinding(
        session: MaleicacidLiveSession,
        controller: TunerController,
        channel: TunerController.ResolvedChannel,
        wanted: AribElementaryStream,
        retireBeforeManagement: Boolean,
    ) {
        val owner = ReflectionHelpers.getField<LifecycleSerialExecutor>(session, "sessionExecutor")
        val busy = CountDownLatch(1)
        val resume = CountDownLatch(1)
        val generation = controller.currentGeneration() + 1L
        val pmtPid = TsPid(0x100)
        val pmt = sectionBytes("02b02c0001c10000e101f00003e101f00006e114f008520131fd0300080106e115f008520132fd03000801e321b1aa")
        val removed = sectionBytes("02b01f0001c30000e101f00003e101f00006e114f008520131fd03000801b51e5a18")
        val returned = sectionBytes("02b02c0001c50000e101f00003e101f00006e114f008520131fd0300080106e115f008520132fd030008013a2699a7")
        owner.executeData {
            busy.countDown()
            check(resume.await(10, TimeUnit.SECONDS))
        }
        val first: PlaybackPipeline.CaptionInput
        val current: PlaybackPipeline.CaptionInput
        try {
            check(busy.await(5, TimeUnit.SECONDS))
            // 旧選局の入力成立通知を遅着させる。新選局controlが先に実行されるため希望に結び付けてはならない。
            ReflectionHelpers.callInstanceMethod<Unit>(controller, "clearCaptionInputs")
            beginCaptionInput(controller, wanted)
            ReflectionHelpers.callInstanceMethod<Unit>(controller, "clearCaptionInputs")
            ReflectionHelpers.getField<AribSiEngine>(session, "aribSiEngine").reset()
            ReflectionHelpers.getField<SectionIngestController>(session, "sectionIngestController").resetForTune()
            prepareCaptionPmtUpdates(session, controller, channel, pmtPid, audioOnly = true)
            // 再選局済みのPMT購読には、PID集合だけでなく開始済みfilterの所有が必要。
            // AVのnative開始は行わず、section handleの公開契約だけをfixtureで満たす。
            val handles =
                ReflectionHelpers.getField<MutableMap<TsPid, TunerController.SectionFilterHandle>>(
                    controller,
                    "sectionFilterHandles",
                )
            handles[pmtPid] =
                object : TunerController.SectionFilterHandle {
                    override val pid = pmtPid
                    override var isOpen = true

                    override fun close() {
                        isOpen = false
                        handles.remove(pid)
                    }
                }
            val prePmt = ReflectionHelpers.getField<AribSiEngine>(session, "aribSiEngine").publicationSnapshotReader().invoke()
            val prePmtService = prePmt.services.single { it.serviceKey == channel.serviceKey }
            check(prePmtService.streams.isEmpty())
            check(prePmt.semanticFactsByServiceKey.getValue(channel.serviceKey).pmtParsed == false)
            set(controller, "tuneGeneration", generation)
            owner.executeControl {
                ReflectionHelpers.callInstanceMethod<Unit>(
                    session,
                    "prepareSessionForTune",
                    ReflectionHelpers.ClassParameter.from(Uri::class.java, Uri.parse("content://android.media.tv/channel/1")),
                    ReflectionHelpers.ClassParameter.from(Boolean::class.javaPrimitiveType, true),
                )
                set(session, "currentService", channel.serviceKey)
                set(session, "currentGeneration", generation)
                // 現PMT未取得の実snapshotでも、切り離した第2言語の希望を維持する。
                val detached = checkNotNull(subtitleIntent(session))
                check(detached.input == null && detached.languageId == 2)
                set(session, "latestLiveSnapshot", prePmt)
                ReflectionHelpers.callInstanceMethod<Unit>(
                    session,
                    "updateTracks",
                    ReflectionHelpers.ClassParameter.from(AribService::class.java, prePmtService),
                )
                check(subtitleIntent(session) == detached)
            }
            controller.setOnSectionIngestedCallback { _, _, value ->
                ReflectionHelpers.callInstanceMethod<Unit>(
                    session,
                    "requestSiRefresh",
                    ReflectionHelpers.ClassParameter.from(Long::class.javaPrimitiveType, value),
                )
            }
            // v0のSI再評価を先に待機させ、入力成立通知よりも早くv2のsnapshotを読む対照を作る。
            controller.onSection(pmtPid, pmt, generation)
            first = beginCaptionInput(controller, wanted)
            if (retireBeforeManagement) {
                controller.onSection(pmtPid, removed, generation)
                controller.onSection(pmtPid, returned, generation)
                current = beginCaptionInput(controller, wanted)
                check(!first.isCurrent && first !== current)
            } else {
                current = first
                check(first.isCurrent)
            }
        } finally {
            resume.countDown()
        }
        awaitSession(session)
        awaitSession(session)
        check(controller.unopenedSectionPids(setOf(pmtPid)).isEmpty())
        check(
            ReflectionHelpers.getField<LivePlaybackSnapshot>(session, "latestLiveSnapshot").services.any {
                it.serviceKey ==
                    channel.serviceKey
            },
        )
        if (retireBeforeManagement) {
            check(subtitleIntent(session)?.input !== current)
        } else {
            check(subtitleIntent(session)?.input === first && subtitleIntent(session)?.languageId == 2)
        }
        check(current.languages.isEmpty())
        val management =
            RealTsCaptionFactTest.CaptionPes(
                sectionBytes("80fff0000000000f3f021a6a706ea03a656e67a0000000bdf9"),
                4_000L,
            )
        deliver(session, TunerSelectionPolicy.subtitleSourceId(wanted), management, input = current)
        val selected = checkNotNull(subtitleIntent(session))
        check(selected.input === current)
        check(selected.languageId == if (retireBeforeManagement) 1 else 2)
    }

    @Suppress("LongMethod")
    private fun verifySubtitleIntentAfterExpiry(
        removeInput: Boolean,
        disableSubtitle: Boolean = false,
    ) {
        val payload = "80fff0000000000a3f011a6a706ea00000008736".chunked(2).map { it.toInt(16).toByte() }.toByteArray()
        val management = RealTsCaptionFactTest.CaptionPes(payload, 1_000L)
        withSurfaceWaitSession(audioOnly = false, caption = true, secondCaption = true) { session, service ->
            val controller = ReflectionHelpers.getField<TunerController>(session, "tunerController")
            val pipeline = ReflectionHelpers.getField<PlaybackPipeline>(controller, "playbackPipeline")
            val caption = ReflectionHelpers.getField<AribCaptionController>(session, "captionController")
            val (other, wanted) = service.streams.filter(TunerSelectionPolicy::isCaptionStream)
            val wantedId = TunerSelectionPolicy.trackIdForSubtitle(wanted)
            val otherId = TunerSelectionPolicy.trackIdForSubtitle(other)
            val published = mutableListOf<List<TvTrackInfo>>()
            val selected = mutableListOf<String?>()
            observeCaptionTracks(session, published, selected)
            session.onSetCaptionEnabled(true)
            awaitSession(session)
            val wantedSource = TunerSelectionPolicy.subtitleSourceId(wanted)
            val selection = controller.selectAvStreams(service.serviceKey, service.pcrPid, service.streams)
            val signature =
                ReflectionHelpers.callInstanceMethod<AvPlaybackSignature>(
                    session,
                    "playbackSignatureFor",
                    ReflectionHelpers.ClassParameter.from(AribService::class.java, service),
                    ReflectionHelpers.ClassParameter.from(TunerController.AvStreamSelection::class.java, selection),
                )
            set(session, "playbackState", PlaybackStartState.Started(signature, 7L))
            set(pipeline, "playbackGeneration", 7L)

            fun effective(): String? {
                ReflectionHelpers.getField<LifecycleSerialExecutor>(caption, "executor").callControl(5_000L) {}
                return ReflectionHelpers.getField<TunerController.TisTrack?>(caption, "selectedTrack")?.id
            }

            beginCaptionInput(controller, wanted)
            deliver(session, wantedSource, management)
            val due = captionAlarms().scheduledAlarms.single { it.tag == "字幕管理" }
            ShadowSystemClock.advanceBy(Duration.ofSeconds(179))
            beginCaptionInput(controller, other)
            deliver(session, TunerSelectionPolicy.subtitleSourceId(other), management)
            check(session.onSelectTrack(TvTrackInfo.TYPE_SUBTITLE, wantedId))
            check(effective() == wantedId)

            ShadowSystemClock.advanceBy(Duration.ofSeconds(2))
            fireCaptionExpiry(due, session, pipeline)
            val remaining = controller.tracksFor(service.streams).filter { it.type == TvTrackInfo.TYPE_SUBTITLE }
            check(remaining.single().id == otherId)
            check(effective() == null)
            val intent = subtitleIntent(session)
            check(subtitleIntentId(session) == wantedId)
            val duringExpiry =
                controller.selectAvStreams(
                    service.serviceKey,
                    service.pcrPid,
                    service.streams,
                    preferredSubtitleIntent = intent,
                )
            check(duringExpiry.subtitle?.elementaryPid == wanted.elementaryPid)

            val remainingTracks = published.last().filter { it.type == TvTrackInfo.TYPE_SUBTITLE }
            check(remainingTracks.single().id == otherId)
            check(selected.last() == null)

            if (removeInput) {
                if (disableSubtitle) check(session.onSelectTrack(TvTrackInfo.TYPE_SUBTITLE, null))
                awaitSession(session)
                selected.clear()
                val before = published.size
                val withoutWanted = service.copy(streams = service.streams - wanted)
                val snapshot = ReflectionHelpers.getField<LivePlaybackSnapshot>(session, "latestLiveSnapshot")
                set(session, "latestLiveSnapshot", snapshot.copy(services = listOf(withoutWanted)))
                ReflectionHelpers.callInstanceMethod<Unit>(
                    session,
                    "updateTracks",
                    ReflectionHelpers.ClassParameter.from(AribService::class.java, withoutWanted),
                )
                check(effective() == otherId.takeUnless { disableSubtitle })
                deliver(session, TunerSelectionPolicy.subtitleSourceId(other), management)
                check(published.size == before)
                check(selected == if (disableSubtitle) emptyList() else listOf(otherId))
                return@withSurfaceWaitSession
            }

            deliver(session, wantedSource, management)
            check(effective() == wantedId)
            check(session.onSelectTrack(TvTrackInfo.TYPE_SUBTITLE, null))
            deliver(session, wantedSource, management)
            check(effective() == null)
            check(subtitleIntentId(session) == null)

            check(session.onSelectTrack(TvTrackInfo.TYPE_SUBTITLE, wantedId))
            val withoutWanted = service.copy(streams = service.streams - wanted)
            ReflectionHelpers.callInstanceMethod<Unit>(
                session,
                "updateTracks",
                ReflectionHelpers.ClassParameter.from(AribService::class.java, withoutWanted),
            )
            check(effective() == otherId)
        }
    }

    @Test
    @Suppress("LongMethod")
    fun managementExpiresWithDetachedSurface() {
        val payload = "80fff0000000000a3f011a6a706ea00000008736".chunked(2).map { it.toInt(16).toByte() }.toByteArray()
        val management = RealTsCaptionFactTest.CaptionPes(payload, 1_000L)
        withSurfaceWaitSession(audioOnly = false, caption = true) { session, service ->
            val controller = ReflectionHelpers.getField<TunerController>(session, "tunerController")
            val pipeline = ReflectionHelpers.getField<PlaybackPipeline>(controller, "playbackPipeline")
            val stream = service.streams.single { it.isCaption }
            val sourceId = TunerSelectionPolicy.subtitleSourceId(stream)
            val trackId = TunerSelectionPolicy.trackIdForSubtitle(stream)
            val published = mutableListOf<List<TvTrackInfo>>()
            val selected = mutableListOf<String?>()
            observeCaptionTracks(session, published, selected)
            val selection = controller.selectAvStreams(service.serviceKey, service.pcrPid, service.streams)
            val signature =
                ReflectionHelpers.callInstanceMethod<AvPlaybackSignature>(
                    session,
                    "playbackSignatureFor",
                    ReflectionHelpers.ClassParameter.from(AribService::class.java, service),
                    ReflectionHelpers.ClassParameter.from(TunerController.AvStreamSelection::class.java, selection),
                )
            set(session, "playbackState", PlaybackStartState.Started(signature, 7L))
            set(pipeline, "playbackGeneration", 7L)
            session.onSetCaptionEnabled(true)
            awaitSession(session)
            val input = beginCaptionInput(controller, stream)
            val receivedAt = SystemClock.elapsedRealtime()
            deliver(session, sourceId, management)
            val due = captionAlarms().scheduledAlarms.single { it.tag == "字幕管理" }
            check(published.last().any { it.id == trackId } && selected.last() == trackId)

            check(session.onSetSurface(null))
            val stopped = ReflectionHelpers.getField<PlaybackStartState>(session, "playbackState")
            check(stopped == PlaybackStartState.Stopped)
            check(input.isCurrent && input.languages.isNotEmpty())
            val lastValid = receivedAt + Duration.ofMinutes(3).toMillis()
            check(due.triggerAtMs == lastValid + 1)
            ShadowSystemClock.advanceBy(Duration.ofMillis(lastValid - SystemClock.elapsedRealtime()))
            check(input.languages.isNotEmpty() && selected.last() == trackId)
            ShadowSystemClock.advanceBy(Duration.ofMillis(1))
            fireCaptionExpiry(due, session, pipeline)
            check(input.languages.isEmpty())
            check(published.last().none { it.id == trackId } && selected.last() == null)

            val resumed = pipeline.playbackGeneration
            set(session, "playbackState", PlaybackStartState.Started(signature, resumed))
            check(beginCaptionInput(controller, stream) === input)
            deliver(session, sourceId, management, generation = resumed)
            check(published.last().any { it.id == trackId } && selected.last() == trackId)

            check(session.onSetSurface(null))
            val continuity: (Long, String, PlaybackPipeline.CaptionInput) -> Unit =
                ReflectionHelpers.getField(pipeline, "onSubtitleContinuityLost")
            continuity(resumed, sourceId, input)
            awaitSession(session)
            check(input.languages.isEmpty() && published.last().none { it.id == trackId } && selected.last() == null)
            deliver(session, sourceId, management, generation = resumed)
            check(published.last().any { it.id == trackId } && selected.last() == trackId)
            set(session, "playbackState", PlaybackStartState.Started(signature, resumed))

            ReflectionHelpers.callInstanceMethod<Unit>(controller, "clearCaptionInputs")
            val replacement = beginCaptionInput(controller, stream)
            check(!input.isCurrent && replacement.isCurrent)
            deliver(session, sourceId, management, generation = resumed, input = replacement)
            val previousCount = published.size
            ReflectionHelpers.callInstanceMethod<Unit>(
                session,
                "onSubtitleInputInvalidated",
                ReflectionHelpers.ClassParameter.from(Long::class.javaPrimitiveType, resumed),
                ReflectionHelpers.ClassParameter.from(String::class.java, sourceId),
                ReflectionHelpers.ClassParameter.from(PlaybackPipeline.CaptionInput::class.java, input),
                ReflectionHelpers.ClassParameter.from(Boolean::class.javaPrimitiveType, true),
            )
            awaitSession(session)
            check(replacement.languages.isNotEmpty() && published.size == previousCount && selected.last() == trackId)
        }
    }

    private fun subtitleIntent(session: MaleicacidLiveSession): TunerController.SubtitleIntent? =
        ReflectionHelpers.getField(session, "selectedSubtitleIntent")

    private fun subtitleIntentId(session: MaleicacidLiveSession): String? =
        subtitleIntent(session)?.let { TunerSelectionPolicy.trackIdForSubtitle(it.stream, it.languageId) }

    private fun observeCaptionTracks(
        session: MaleicacidLiveSession,
        published: MutableList<List<TvTrackInfo>>,
        selected: MutableList<String?>,
    ) {
        val callbackType = Class.forName("android.media.tv.ITvInputSessionCallback")
        val callback =
            java.lang.reflect.Proxy.newProxyInstance(
                callbackType.classLoader,
                arrayOf(callbackType),
            ) { _, method, args ->
                when (method.name) {
                    "onTracksChanged" -> published += (args!![0] as List<*>).filterIsInstance<TvTrackInfo>()
                    "onTrackSelected" -> if (args!![0] == TvTrackInfo.TYPE_SUBTITLE) selected += args[1] as String?
                }
                null
            }
        ReflectionHelpers.setField(session, "mSessionCallback", callback)
        ReflectionHelpers.setField(session, "mHandler", Handler(Looper.getMainLooper()))
    }

    @Suppress("LongMethod", "MaxLineLength")
    private fun verifyTelevisionCaption(
        management: RealTsCaptionFactTest.CaptionPes,
        statement: RealTsCaptionFactTest.CaptionPes,
        distinguishUnprimed: Boolean = false,
        resumedManagement: RealTsCaptionFactTest.CaptionPes? = null,
    ) {
        withSurfaceWaitSession(audioOnly = false, caption = true) { session, service ->
            val controller = ReflectionHelpers.getField<TunerController>(session, "tunerController")
            val stream = service.streams.single { it.isCaption }
            val sourceId = TunerSelectionPolicy.subtitleSourceId(stream)
            val trackId = TunerSelectionPolicy.trackIdForSubtitle(stream)
            val published = mutableListOf<List<TvTrackInfo>>()
            val selected = mutableListOf<String?>()
            observeCaptionTracks(session, published, selected)
            val selection = controller.selectAvStreams(service.serviceKey, service.pcrPid, service.streams)
            val signature =
                checkNotNull(
                    ReflectionHelpers.callInstanceMethod<AvPlaybackSignature?>(
                        session,
                        "playbackSignatureFor",
                        ReflectionHelpers.ClassParameter.from(AribService::class.java, service),
                        ReflectionHelpers.ClassParameter.from(TunerController.AvStreamSelection::class.java, selection),
                    ),
                )
            // 現世代からの再開通知を本番のSession callbackへ渡す。
            val pipeline = ReflectionHelpers.getField<PlaybackPipeline>(controller, "playbackPipeline")
            ReflectionHelpers.setField(session, "playbackState", PlaybackStartState.Started(signature, 6L))
            val restart =
                ReflectionHelpers.getField<
                    (
                        PlaybackPipeline.PlaybackGenerationRestart,
                    ) -> Unit,
                >(pipeline, "onPlaybackGenerationRestarted")
            restart(PlaybackPipeline.PlaybackGenerationRestart(6L, PlaybackPipeline.StartResult(true, true, generation = 7L)))
            awaitSession(session)
            ReflectionHelpers.setField(session, "currentGeneration", 7L)
            ReflectionHelpers.setField(pipeline, "playbackGeneration", 7L)
            ReflectionHelpers.callInstanceMethod<Unit>(
                session,
                "updateTracks",
                ReflectionHelpers.ClassParameter.from(AribService::class.java, service),
            )
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            check(published.last().none { it.type == TvTrackInfo.TYPE_SUBTITLE })

            ReflectionHelpers.callInstanceMethod<Unit>(
                controller,
                "beginCaptionInput",
                ReflectionHelpers.ClassParameter.from(AribElementaryStream::class.java, stream),
            )
            val retiredAlarm =
                resumedManagement?.let { retireCaptionSource(session, controller, pipeline, stream, management) }
            deliver(session, sourceId, management)
            val subtitles = published.last().filter { it.type == TvTrackInfo.TYPE_SUBTITLE }
            check(subtitles.single().id == trackId && subtitles.single().language == "jpn")
            if (resumedManagement != null) ShadowSystemClock.advanceBy(Duration.ofSeconds(179))
            session.onSetCaptionEnabled(true)
            awaitSession(session)
            check(session.onSelectTrack(TvTrackInfo.TYPE_SUBTITLE, trackId))
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            check(selected.last() == trackId)
            val caption = ReflectionHelpers.getField<AribCaptionController>(session, "captionController")
            ReflectionHelpers.getField<LifecycleSerialExecutor>(caption, "executor").callControl(5_000L) {}
            val selectedCaption = checkNotNull(ReflectionHelpers.getField<TunerController.TisTrack?>(caption, "selectedTrack"))
            check(selectedCaption.id == trackId && selectedCaption.pid == stream.elementaryPid)
            check(selectedCaption.captionLanguageId == 1)

            val overlay = ReflectionHelpers.getField<CaptionOverlayView>(session, "captionOverlayView")
            val mediaSync = MediaSync()
            val clock = Shadow.extract<PlaybackStartupCleanupTest.NativeMediaSync>(mediaSync)
            ReflectionHelpers.getField<LifecycleSerialExecutor>(pipeline, "executor").callControl(5_000L) {
                ReflectionHelpers.setField(pipeline, "mediaSync", mediaSync)
            }
            val captionExecutor = ReflectionHelpers.getField<LifecycleSerialExecutor>(caption, "executor")

            fun awaitCaption() {
                val done = CountDownLatch(1)
                captionExecutor.executeData { done.countDown() }
                check(done.await(5, TimeUnit.SECONDS))
                Shadows.shadowOf(Looper.getMainLooper()).idle()
            }

            overlay.layout(0, 0, 1920, 1080)
            awaitCaption()
            check(ReflectionHelpers.getField<AribCaptionController.CaptionViewport?>(caption, "viewport") == null)
            val format = ReflectionHelpers.getField<(Long, PlaybackPipeline.VideoFormatInfo) -> Unit>(pipeline, "onVideoFormatDiscovered")
            format(7L, PlaybackPipeline.VideoFormatInfo(0x02, "video/mpeg2", 720, 480, 4.0 / 3.0))
            awaitSession(session)
            awaitCaption()
            val viewport = AribCaptionController.CaptionViewport(1920, 1080, 240, 0, 1440, 1080)
            val actualViewport = ReflectionHelpers.getField<AribCaptionController.CaptionViewport?>(caption, "viewport")
            check(actualViewport == viewport) { "expected=$viewport actual=$actualViewport" }
            check(overlayPixels(overlay).all { it == 0 })
            clock.mediaTimestamp =
                ReflectionHelpers.callConstructor(
                    MediaTimestamp::class.java,
                    ReflectionHelpers.ClassParameter.from(Long::class.javaPrimitiveType, statement.ptsMillis * 1_000L),
                    ReflectionHelpers.ClassParameter.from(Long::class.javaPrimitiveType, System.nanoTime()),
                    ReflectionHelpers.ClassParameter.from(Float::class.javaPrimitiveType, 0.0f),
                )
            val corrupt = statement.payload.copyOf()
            corrupt[corrupt.lastIndex] = (corrupt.last().toInt() xor 1).toByte()
            deliver(session, sourceId, statement.copy(payload = corrupt))
            awaitCaption()
            check(overlayPixels(overlay).all { it == 0 })
            deliverStatementWithoutTrackProjection(session, service, sourceId, statement)
            awaitCaption()
            val actual = overlayPixels(overlay)
            val expected = referencePixels(viewport, statement, management)
            check(expected.any { it ushr 24 != 0 } && actual.contentEquals(expected))
            if (distinguishUnprimed) {
                check(!actual.contentEquals(referencePixels(viewport, statement, null)))
                val publications = published.size
                val selections = selected.size
                ReflectionHelpers.callInstanceMethod<Unit>(controller, "clearCaptionInputs")
                val replacement = beginCaptionInput(controller, stream)
                deliver(session, sourceId, management, input = replacement)
                awaitCaption()
                val rebound = ReflectionHelpers.getField<TunerController.TisTrack?>(caption, "selectedTrack")
                checkNotNull(replacement.parser)
                check(rebound?.captionFactParser === replacement.parser)
                check(published.size == publications)
                check(selected.size == selections)
            }
            if (resumedManagement != null) {
                fireCaptionExpiry(checkNotNull(retiredAlarm), session, pipeline)
                awaitCaption()
                check(overlayPixels(overlay).contentEquals(actual))
                val beforeSleep = SystemClock.uptimeMillis()
                ShadowSystemClock.simulateDeepSleep(Duration.ofSeconds(2))
                check(SystemClock.uptimeMillis() == beforeSleep)
                awaitManagementExpiry(session, pipeline)
                awaitCaption()
                check(published.last().none { it.type == TvTrackInfo.TYPE_SUBTITLE })
                check(selected.last() == null)
                check(overlayPixels(overlay).all { it == 0 })
                val resumedStatement = statement.copy(ptsMillis = 4_000L)
                clock.mediaTimestamp =
                    ReflectionHelpers.callConstructor(
                        MediaTimestamp::class.java,
                        ReflectionHelpers.ClassParameter.from(Long::class.javaPrimitiveType, resumedStatement.ptsMillis * 1_000L),
                        ReflectionHelpers.ClassParameter.from(Long::class.javaPrimitiveType, System.nanoTime()),
                        ReflectionHelpers.ClassParameter.from(Float::class.javaPrimitiveType, 0.0f),
                    )
                deliver(session, sourceId, resumedManagement)
                deliver(session, sourceId, resumedStatement)
                awaitCaption()
                val resumed = overlayPixels(overlay)
                val reference = referencePixels(viewport, resumedStatement, resumedManagement)
                check(reference.any { it ushr 24 != 0 } && resumed.contentEquals(reference))
                check(!resumed.contentEquals(actual))
                check(ReflectionHelpers.getField<TunerController.TisTrack?>(caption, "selectedTrack")?.id == trackId)
                check(selected.last() == trackId)
                verifyLanguageSelectionAfterSilence(session, pipeline, stream, sourceId)
            }
            check(session.onSelectTrack(TvTrackInfo.TYPE_SUBTITLE, null))
            session.onSetCaptionEnabled(false)
            awaitSession(session)
            ReflectionHelpers.getField<LifecycleSerialExecutor>(caption, "executor").callControl(5_000L) {}
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            check(selected.last() == null)
            check(ReflectionHelpers.getField<TunerController.TisTrack?>(caption, "selectedTrack") == null)
            check(ReflectionHelpers.getField<Map<*, *>>(overlay, "layers").isEmpty())
            check(overlayPixels(overlay).all { it == 0 })
        }
    }

    private fun captionAlarms(): ShadowAlarmManager =
        Shadows.shadowOf(checkNotNull(RuntimeEnvironment.getApplication().getSystemService(AlarmManager::class.java)))

    private fun deliverStatementWithoutTrackProjection(
        session: MaleicacidLiveSession,
        service: AribService,
        sourceId: String,
        statement: RealTsCaptionFactTest.CaptionPes,
    ) {
        val snapshot = ReflectionHelpers.getField<LivePlaybackSnapshot>(session, "latestLiveSnapshot")
        var streamReads = 0
        val streams =
            object : AbstractList<AribElementaryStream>() {
                override val size: Int get() = service.streams.size

                override fun get(index: Int): AribElementaryStream {
                    streamReads++
                    return service.streams[index]
                }
            }
        set(session, "latestLiveSnapshot", snapshot.copy(services = listOf(service.copy(streams = streams))))
        try {
            deliver(session, sourceId, statement)
            check(streamReads == 0)
        } finally {
            set(session, "latestLiveSnapshot", snapshot)
        }
    }

    private fun retireCaptionSource(
        session: MaleicacidLiveSession,
        controller: TunerController,
        pipeline: PlaybackPipeline,
        liveStream: AribElementaryStream,
        management: RealTsCaptionFactTest.CaptionPes,
    ): ShadowAlarmManager.ScheduledAlarm {
        val previousStream = liveStream.copy(elementaryPid = TsPid(0x110))
        ReflectionHelpers.callInstanceMethod<Unit>(
            controller,
            "beginCaptionInput",
            ReflectionHelpers.ClassParameter.from(AribElementaryStream::class.java, previousStream),
        )
        ReflectionHelpers.setField(pipeline, "playbackGeneration", 6L)
        deliver(session, TunerSelectionPolicy.subtitleSourceId(previousStream), management, generation = 6L)
        val alarms = captionAlarms()
        val retired = alarms.scheduledAlarms.single { it.tag == "字幕管理" }
        pipeline.stop()
        check(pipeline.playbackGeneration == 7L)
        check(retired in alarms.scheduledAlarms)
        ShadowSystemClock.advanceBy(Duration.ofSeconds(10))
        return retired
    }

    private fun awaitManagementExpiry(
        session: MaleicacidLiveSession,
        pipeline: PlaybackPipeline,
    ) {
        val due = captionAlarms().scheduledAlarms.single { it.tag == "字幕管理" }
        fireCaptionExpiry(due, session, pipeline)
    }

    private fun fireCaptionExpiry(
        due: ShadowAlarmManager.ScheduledAlarm,
        session: MaleicacidLiveSession,
        pipeline: PlaybackPipeline,
    ) {
        check(due.getType() == AlarmManager.ELAPSED_REALTIME && due.triggerAtMs <= SystemClock.elapsedRealtime())
        captionAlarms().fireAlarm(due)
        Shadows.shadowOf(Looper.getMainLooper()).idle()
        val expiryDelivered = CountDownLatch(1)
        val owner = ReflectionHelpers.getField<LifecycleSerialExecutor>(pipeline, "executor")
        owner.executeData { expiryDelivered.countDown() }
        check(expiryDelivered.await(5L, TimeUnit.SECONDS))
        awaitSession(session)
    }

    private fun verifyLanguageSelectionAfterSilence(
        session: MaleicacidLiveSession,
        pipeline: PlaybackPipeline,
        stream: AribElementaryStream,
        sourceId: String,
    ) {
        val twoLanguages =
            "80fff0000000000f3f021a6a706ea03a656e67a0000000bdf9"
                .chunked(2)
                .map { it.toInt(16).toByte() }
                .toByteArray()
        val management = RealTsCaptionFactTest.CaptionPes(twoLanguages, 4_000L)
        val second = TunerSelectionPolicy.trackIdForSubtitle(stream, 2)
        deliver(session, sourceId, management)
        check(session.onSelectTrack(TvTrackInfo.TYPE_SUBTITLE, second))
        awaitSession(session)
        ShadowSystemClock.advanceBy(Duration.ofSeconds(181))
        awaitManagementExpiry(session, pipeline)
        check(subtitleIntentId(session) == second)
        deliver(session, sourceId, management)
        check(subtitleIntentId(session) == second)
    }

    @Test
    fun unadvertisedCaptionPidDoesNotPublishTrack() {
        val fixture = File(checkNotNull(System.getProperty("realTs.fixtureDirectory")), "test.ts")
        val management = RealTsCaptionFactTest().captionPayloads(fixture.readBytes()).first()
        withSurfaceWaitSession(audioOnly = true, caption = false) { session, service ->
            val controller = ReflectionHelpers.getField<TunerController>(session, "tunerController")
            val selection = controller.selectAvStreams(service.serviceKey, service.pcrPid, service.streams)
            val signature =
                checkNotNull(
                    ReflectionHelpers.callInstanceMethod<AvPlaybackSignature?>(
                        session,
                        "playbackSignatureFor",
                        ReflectionHelpers.ClassParameter.from(AribService::class.java, service),
                        ReflectionHelpers.ClassParameter.from(TunerController.AvStreamSelection::class.java, selection),
                    ),
                )
            ReflectionHelpers.setField(session, "playbackState", PlaybackStartState.Started(signature, 7L))
            val removed = AribElementaryStream(TsPid(0x114), 0x06, 0x31, null, null, isCaption = true)
            set(controller, "tuneAccepted", true)
            val retired = beginCaptionInput(controller, removed)
            ReflectionHelpers.callInstanceMethod<Unit>(controller, "clearCaptionInputs")
            check(!retired.isCurrent)
            deliver(session, "subtitle:276:49", management, input = retired)
            check(controller.tracksFor(service.streams).none { it.type == TvTrackInfo.TYPE_SUBTITLE })
            check(subtitleIntentId(session) == null)
        }
    }

    private fun beginCaptionInput(
        controller: TunerController,
        stream: AribElementaryStream,
    ): PlaybackPipeline.CaptionInput =
        ReflectionHelpers.callInstanceMethod(
            controller,
            "beginCaptionInput",
            ReflectionHelpers.ClassParameter.from(AribElementaryStream::class.java, stream),
        )

    private fun deliver(
        session: MaleicacidLiveSession,
        sourceId: String,
        pes: RealTsCaptionFactTest.CaptionPes,
        generation: Long = 7L,
        input: PlaybackPipeline.CaptionInput? = null,
    ) {
        val controller = ReflectionHelpers.getField<TunerController>(session, "tunerController")
        val pipeline = ReflectionHelpers.getField<PlaybackPipeline>(controller, "playbackPipeline")
        val callback: (Long, String, PlaybackPipeline.CaptionInput, ByteArray, CaptionTimestamp) -> Unit =
            ReflectionHelpers.getField(pipeline, "onSubtitlePes")
        val pid = TsPid(sourceId.substringAfter(':').substringBefore(':').toInt())
        val source = input ?: captionInputsOf(controller).getValue(pid)
        callback(generation, sourceId, source, pes.payload, CaptionTimestamp.Pts(CaptionPtsMillis(pes.ptsMillis)))
        awaitSession(session)
    }

    private fun awaitSession(session: MaleicacidLiveSession) {
        val delivered = CountDownLatch(1)
        val executor = ReflectionHelpers.getField<LifecycleSerialExecutor>(session, "sessionExecutor")
        executor.executeData { delivered.countDown() }
        check(delivered.await(5L, TimeUnit.SECONDS))
        Shadows.shadowOf(Looper.getMainLooper()).idle()
    }

    private fun overlayPixels(view: CaptionOverlayView): IntArray {
        val bitmap = Bitmap.createBitmap(view.width, view.height, Bitmap.Config.ARGB_8888)
        try {
            view.draw(Canvas(bitmap))
            return IntArray(view.width * view.height).also {
                bitmap.getPixels(it, 0, view.width, 0, 0, view.width, view.height)
            }
        } finally {
            bitmap.recycle()
        }
    }

    private fun referencePixels(
        viewport: AribCaptionController.CaptionViewport,
        statement: RealTsCaptionFactTest.CaptionPes,
        management: RealTsCaptionFactTest.CaptionPes?,
    ): IntArray {
        val reference = CaptionOverlayView(RuntimeEnvironment.getApplication())
        reference.layout(0, 0, viewport.overlayWidthPx, viewport.overlayHeightPx)
        NativeAribCaptionRenderer(0x0008, false).use { renderer ->
            check(renderer.setViewport(viewport.contentWidthPx, viewport.contentHeightPx))
            management?.let { renderer.decodePes(it.payload, CaptionTimestamp.Pts(CaptionPtsMillis(it.ptsMillis))) }
            val timestamp = CaptionTimestamp.Pts(CaptionPtsMillis(statement.ptsMillis))
            val frame = renderer.decodePes(statement.payload, timestamp)
            if (frame is NativeAribCaptionRenderer.DecodeResult.Rendered) {
                val images = frame.frame.images
                check(reference.showCaptionFrame("caption", images, viewport.contentLeftPx, viewport.contentTopPx))
            } else {
                check(management == null && frame == NativeAribCaptionRenderer.DecodeResult.NoOutput)
            }
        }
        return overlayPixels(reference).also { reference.clearCaptionLayer("caption") }
    }

    @Suppress("LongMethod")
    @Test
    @Config(
        shadows = [
            PlaybackFilterAdmissionTest.NativeTuner::class,
            PlaybackFilterAdmissionTest.NativeFilter::class,
            PlaybackStartupCleanupTest.NativeMediaSync::class,
        ],
    )
    fun samePidCaptionReplacementReadsNewManagementLanguage() {
        val fixture = File(checkNotNull(System.getProperty("realTs.fixtureDirectory")), "test.ts")
        val management = RealTsCaptionFactTest().captionPayloads(fixture.readBytes()).first().payload
        val superManagement =
            "81ff00000000000a000100656e671000000099b7"
                .chunked(2)
                .map { it.toInt(16).toByte() }
                .toByteArray()
        withSurfaceWaitSession(audioOnly = true, caption = true, key = ServiceKey(0x11, 0x11, 1)) { session, service ->
            val controller = ReflectionHelpers.getField<TunerController>(session, "tunerController")
            val pipeline = ReflectionHelpers.getField<PlaybackPipeline>(controller, "playbackPipeline")
            val executor = ReflectionHelpers.getField<LifecycleSerialExecutor>(pipeline, "executor")
            val tuner = Tuner(RuntimeEnvironment.getApplication(), null, 0)
            val caption = service.streams.single { it.isCaption }.copy(dataComponentId = 0x08, captionTiming = 0x01)
            val captionService = service.copy(streams = service.streams.filterNot { it.isCaption } + caption)
            val superimpose = caption.copy(isCaption = false, isSuperimpose = true, captionTiming = 0x02)
            val createFilter =
                PlaybackPipeline::class.java.declaredMethods
                    .single { it.name.startsWith("createAndStartCaptionPesFilter-") }
                    .apply { isAccessible = true }
            controller.setOnSubtitlePesCallback({ _, _, _ -> }) { _, _, _, _, _, _ -> }

            fun open(
                stream: AribElementaryStream,
                superimposed: Boolean,
            ): Filter =
                executor.callControl(5_000L) {
                    createFilter.invoke(pipeline, tuner, stream, superimposed) as Filter
                }

            fun deliverManagement(
                filter: Filter,
                payload: ByteArray,
                superimposed: Boolean,
            ) {
                val start = if (superimposed) 6 else 9
                val pes = ByteArray(start + payload.size)
                pes[2] = 1
                pes[3] = if (superimposed) 0xbf.toByte() else 0xbd.toByte()
                pes[4] = ((pes.size - 6) shr 8).toByte()
                pes[5] = (pes.size - 6).toByte()
                if (!superimposed) pes[6] = 0x80.toByte()
                payload.copyInto(pes, start)
                Shadow.extract<PlaybackFilterAdmissionTest.NativeFilter>(filter).offer(pes)
                val event =
                    PesEvent::class.java.declaredConstructors
                        .single { it.parameterCount == 3 }
                        .apply { isAccessible = true }
                        .newInstance(0, pes.size, 0) as PesEvent
                ReflectionHelpers.callInstanceMethod<Unit>(
                    filter,
                    "onFilterEvent",
                    ReflectionHelpers.ClassParameter.from(Array<FilterEvent>::class.java, arrayOf<FilterEvent>(event)),
                )
                val delivered = CountDownLatch(1)
                executor.executeData { delivered.countDown() }
                check(delivered.await(5, TimeUnit.SECONDS))
            }

            fun captionLanguage(): String? =
                controller.tracksFor(listOf(caption)).singleOrNull { it.type == TvTrackInfo.TYPE_SUBTITLE }?.language

            val original = open(caption, false)
            deliverManagement(original, management, false)
            check(captionLanguage() == "jpn")
            pipeline.stop()
            check(Shadow.extract<PlaybackFilterAdmissionTest.NativeFilter>(original).closes == 1)

            val reopened = open(caption, false)
            check(captionLanguage() == "jpn")
            pipeline.stop()
            check(Shadow.extract<PlaybackFilterAdmissionTest.NativeFilter>(reopened).closes == 1)

            val replacement = open(superimpose, true)
            check(captionLanguage() == null && controller.superimposeTrackFor(listOf(superimpose)) == null)
            deliverManagement(replacement, superManagement, true)
            check(controller.superimposeTrackFor(listOf(superimpose))?.language == "eng")

            pipeline.stop()
            val selection = controller.selectAvStreams(service.serviceKey, service.pcrPid, captionService.streams)
            val channel =
                TunerController.ResolvedChannel(
                    uri = null,
                    inputId = "surface-wait-test",
                    serviceKey = service.serviceKey,
                    serviceType = checkNotNull(service.serviceType),
                    displayName = checkNotNull(service.name),
                    displayNumber = "1",
                    deliverySystem = "ISDB_T",
                    frequencyHz = FrequencyHz(473_000_000L),
                    streamSelector = StreamSelector.NONE,
                    physicalChannel = null,
                    backendHint = null,
                )
            val initial = pipeline.start(tuner, channel, selection)
            check(initial.startedAudio)
            val beforeTagChange = checkNotNull(captionFilterOf(pipeline))
            deliverManagement(beforeTagChange, management, false)
            check(captionLanguage() == "jpn")
            val signature =
                ReflectionHelpers.callInstanceMethod<AvPlaybackSignature>(
                    session,
                    "playbackSignatureFor",
                    ReflectionHelpers.ClassParameter.from(AribService::class.java, captionService),
                    ReflectionHelpers.ClassParameter.from(TunerController.AvStreamSelection::class.java, selection),
                )
            val generation = initial.generation
            val playing = PlaybackStartState.Started(signature, generation)
            ReflectionHelpers.setField(session, "playbackState", playing)
            val newCaption = caption.copy(componentTag = 0x31)
            val newService = captionService.copy(streams = captionService.streams - caption + newCaption)
            val started =
                ReflectionHelpers.callInstanceMethod<Boolean>(
                    session,
                    "maybeStartPlayback",
                    ReflectionHelpers.ClassParameter.from(AribService::class.java, newService),
                )
            check(started)
            check(ReflectionHelpers.getField<PlaybackStartState>(session, "playbackState") == playing)
            awaitCaptionOwner(pipeline)
            check(Shadow.extract<PlaybackFilterAdmissionTest.NativeFilter>(beforeTagChange).closes == 1)
            check(controller.tracksFor(listOf(caption, newCaption)).isEmpty())
            val afterTagChange = checkNotNull(captionFilterOf(pipeline))
            deliverManagement(afterTagChange, management, false)
            val newTrack = controller.tracksFor(listOf(newCaption)).single()
            check(newTrack.id == TunerSelectionPolicy.trackIdForSubtitle(newCaption) && newTrack.language == "jpn")
            check(captionLanguage() == null)

            executor.callControl(5_000L) {
                ReflectionHelpers.callInstanceMethod<Unit>(
                    pipeline,
                    "restartCurrentPlaybackGeneration",
                    ReflectionHelpers.ClassParameter.from(Long::class.javaPrimitiveType, generation),
                )
            }
            check(ReflectionHelpers.getField<Long>(pipeline, "playbackGeneration") != generation)
            val afterRestart = checkNotNull(captionFilterOf(pipeline))
            check(afterRestart !== afterTagChange)
            deliverManagement(afterRestart, management, false)
            check(controller.tracksFor(listOf(newCaption)).single() == newTrack && captionLanguage() == null)

            val pmtPid = TsPid(0x100)
            prepareCaptionPmtUpdates(session, controller, channel, pmtPid)
            controller.onSection(
                pmtPid,
                sectionBytes("02b01f0001c10000e101f00003e101f00006e114f008520131fd030008012ac7eec5"),
            )
            check(controller.tracksFor(listOf(newCaption)).single() == newTrack)

            val alternateCaption = newCaption.copy(elementaryPid = TsPid(0x110))
            controller.onSection(
                pmtPid,
                sectionBytes("02b01f0001c30000e101f00003e101f00006e110f008520131fd030008015eef6379"),
            )
            awaitCaptionOwner(pipeline)
            check(Shadow.extract<PlaybackFilterAdmissionTest.NativeFilter>(afterRestart).closes == 1)
            deliverManagement(afterRestart, management, false)
            check(controller.tracksFor(listOf(newCaption)).isEmpty())
            check(pipeline.start(tuner, channel, selection.copy(subtitle = alternateCaption)).startedAudio)
            val alternate = checkNotNull(captionFilterOf(pipeline))
            deliverManagement(alternate, management, false)
            check(controller.tracksFor(listOf(alternateCaption)).single().language == "jpn")

            controller.onSection(
                pmtPid,
                sectionBytes("02b01f0001c50000e101f00003e101f00006e114f008520131fd0300080111b59ac8"),
            )
            check(pipeline.start(tuner, channel, selection.copy(subtitle = newCaption)).startedAudio)
            val returned = checkNotNull(captionFilterOf(pipeline))
            check(controller.tracksFor(listOf(newCaption, alternateCaption)).isEmpty())
            val newManagement = superManagement.copyOf().apply { this[0] = 0x80.toByte() }
            deliverManagement(returned, newManagement, false)
            val returnedTrack = controller.tracksFor(listOf(newCaption)).single()
            check(returnedTrack.language == "eng")
            check(returnedTrack.captionFactParser !== newTrack.captionFactParser)

            verifyCoalescedCaptionUpdates(session, controller, pipeline, newService, signature)
            val superOnSamePid = newCaption.copy(isCaption = false, isSuperimpose = true, captionTiming = 0x00)
            val superSelection = selection.copy(subtitle = null, superimpose = superOnSamePid)
            controller.onSection(
                pmtPid,
                sectionBytes("02b01f0001d30000e101f00003e101f00006e114f008520131fd030008005c16979b"),
            )
            check(pipeline.start(tuner, channel, superSelection).startedAudio)
            verifyCoalescedSuperimposeUpdates(controller, pipeline, superSelection, pmtPid)
        }
    }

    @Test
    @Config(
        shadows = [
            PlaybackFilterAdmissionTest.NativeTuner::class,
            PlaybackFilterAdmissionTest.NativeFilter::class,
            PlaybackStartupCleanupTest.NativeMediaSync::class,
        ],
    )
    fun completedPmtRetiresOpeningFilterWithoutBlockingOnUnchangedCaptionSources() {
        withSurfaceWaitSession(audioOnly = true, caption = true, key = ServiceKey(0x11, 0x11, 1)) { session, service ->
            val controller = ReflectionHelpers.getField<TunerController>(session, "tunerController")
            val pipeline = ReflectionHelpers.getField<PlaybackPipeline>(controller, "playbackPipeline")
            val tuner = Tuner(RuntimeEnvironment.getApplication(), null, 0)
            val nativeTuner = Shadow.extract<PlaybackFilterAdmissionTest.NativeTuner>(tuner)
            val channel =
                TunerController.ResolvedChannel(
                    uri = null,
                    inputId = "surface-wait-test",
                    serviceKey = service.serviceKey,
                    serviceType = checkNotNull(service.serviceType),
                    displayName = checkNotNull(service.name),
                    displayNumber = "1",
                    deliverySystem = "ISDB_T",
                    frequencyHz = FrequencyHz(473_000_000L),
                    streamSelector = StreamSelector.NONE,
                    physicalChannel = null,
                    backendHint = null,
                )
            val pmtPid = TsPid(0x100)
            prepareCaptionPmtUpdates(session, controller, channel, pmtPid)
            val caption =
                service.streams
                    .single { it.isCaption }
                    .copy(componentTag = 0x31, dataComponentId = 8, captionTiming = 1)
            val selection =
                controller.selectAvStreams(
                    service.serviceKey,
                    service.pcrPid,
                    service.streams.filterNot { it.isCaption } + caption,
                )
            lateinit var retired: Filter
            nativeTuner.duringPesOpen = { filter ->
                retired = filter
                controller.onSection(pmtPid, sectionBytes("02b0120001c30000e101f00003e101f0008212f21d"))
            }
            check(pipeline.start(tuner, channel, selection).startedAudio)
            nativeTuner.duringPesOpen = null
            check(Shadow.extract<PlaybackFilterAdmissionTest.NativeFilter>(retired).closes == 1)
            check(captionFilterOf(pipeline) == null)
            verifyAudioPmtUpdateWithBusyPlayback(controller, pipeline, selection, pmtPid)
            verifyReturningCaptionStaysRetiredWhileOwnerIsBusy(controller, pipeline, selection, pmtPid)
            verifyOpeningCaptionDoesNotResumeAfterReturning(controller, pipeline, selection, pmtPid, nativeTuner)
            verifyClosedEmptyCaptionDoesNotDelaySi(controller, pipeline, selection, pmtPid)
            verifyPmtReplayRetriesFailedCaptionClose(controller, pipeline, pmtPid)
            verifyPmtRetriesFailedCloseAfterSwitch(controller, pipeline, selection, pmtPid)
            verifyPmtRetriesFailedCloseAfterOpening(controller, pipeline, selection, pmtPid, nativeTuner)
        }
    }

    private fun verifyPmtRetriesFailedCloseAfterSwitch(
        controller: TunerController,
        pipeline: PlaybackPipeline,
        selection: TunerController.AvStreamSelection,
        pmtPid: TsPid,
    ) {
        controller.onSection(
            pmtPid,
            sectionBytes("02b01f0001e30000e102f00003e102f00006e114f008520131fd03000801509f6cea"),
        )
        controller.refreshCaptionInputs(selection, pipeline.playbackGeneration)
        awaitCaptionOwner(pipeline)
        val filter = checkNotNull(captionFilterOf(pipeline))
        val native = Shadow.extract<PlaybackFilterAdmissionTest.NativeFilter>(filter)
        native.offer(byteArrayOf(0, 0, 1, 0))
        native.closeResult = Tuner.RESULT_UNKNOWN_ERROR
        controller.onSection(
            pmtPid,
            sectionBytes(
                "02b02c0001e50000e102f00003e102f00006e114f008520131fd03000801" +
                    "06e112f008520130fd030008010e7b71b6",
            ),
        )
        val preferred = checkNotNull(selection.subtitle).copy(elementaryPid = TsPid(0x112), componentTag = 0x30)
        controller.refreshCaptionInputs(selection.copy(subtitle = preferred), pipeline.playbackGeneration)
        awaitCaptionOwner(pipeline)
        check(native.closes == 1 && native.unreadBytes == 4 && pipeline.hasPendingCaptionClose())
        postCaptionPesEvent(filter, 4)
        native.closeResult = Tuner.RESULT_SUCCESS
        val withoutCaption = sectionBytes("02b0120001e70000e101f00003e101f00063151ec5")
        var notified = false
        controller.setOnSectionIngestedCallback { pid, _, _ -> notified = pid == pmtPid }
        val executor = ReflectionHelpers.getField<LifecycleSerialExecutor>(pipeline, "executor")
        executor.callControl(5_000L) {
            controller.onSection(pmtPid, withoutCaption)
            check(notified && native.closes == 1)
        }
        executor.callControl(5_000L) {}
        check(native.closes == 2 && native.unreadBytes == 0 && native.readSizes.isEmpty())
        check(!pipeline.hasPendingCaptionClose())
        controller.onSection(pmtPid, withoutCaption)
        awaitCaptionOwner(pipeline)
        check(native.closes == 2)
    }

    private fun verifyPmtRetriesFailedCloseAfterOpening(
        controller: TunerController,
        pipeline: PlaybackPipeline,
        selection: TunerController.AvStreamSelection,
        pmtPid: TsPid,
        tuner: PlaybackFilterAdmissionTest.NativeTuner,
    ) {
        controller.onSection(
            pmtPid,
            sectionBytes("02b01f0001e90000e102f00003e102f00006e114f008520131fd03000801b9a2302d"),
        )
        val withoutCaption = sectionBytes("02b0120001eb0000e102f00003e102f000adf21a3a")
        lateinit var cancelled: PlaybackFilterAdmissionTest.NativeFilter
        tuner.duringPesOpen = { filter ->
            cancelled = Shadow.extract<PlaybackFilterAdmissionTest.NativeFilter>(filter)
            cancelled.closeResult = Tuner.RESULT_UNKNOWN_ERROR
            cancelled.onStart = {
                cancelled.offer(byteArrayOf(0, 0, 1, 0))
                postCaptionPesEvent(filter, 4)
                controller.onSection(pmtPid, withoutCaption)
            }
        }
        try {
            controller.refreshCaptionInputs(selection, pipeline.playbackGeneration)
            awaitCaptionOwner(pipeline)
        } finally {
            tuner.duringPesOpen = null
        }
        check(cancelled.closes == 1 && cancelled.unreadBytes == 4 && pipeline.hasPendingCaptionClose())
        check(captionFilterOf(pipeline) == null)
        cancelled.closeResult = Tuner.RESULT_SUCCESS
        var notified = false
        controller.setOnSectionIngestedCallback { pid, _, _ -> notified = pid == pmtPid }
        val executor = ReflectionHelpers.getField<LifecycleSerialExecutor>(pipeline, "executor")
        executor.callControl(5_000L) {
            val updated = sectionBytes("02b0120001ed0000e101f00003e101f000534fc0f9")
            controller.onSection(pmtPid, updated)
            check(notified && cancelled.closes == 1)
            val checked = checkNotNull(ReflectionHelpers.getField<Any?>(controller, "lastCheckedCaptionPmt"))
            repeat(4) {
                controller.onSection(pmtPid, updated)
                check(ReflectionHelpers.getField<Any>(controller, "lastCheckedCaptionPmt") === checked)
            }
            check(cancelled.closes == 1)
        }
        executor.callControl(5_000L) {}
        check(cancelled.closes == 2 && cancelled.unreadBytes == 0 && cancelled.readSizes.isEmpty())
        check(!pipeline.hasPendingCaptionClose())
        controller.onSection(pmtPid, withoutCaption)
        check(cancelled.closes == 2)
    }

    private fun verifyPmtReplayRetriesFailedCaptionClose(
        controller: TunerController,
        pipeline: PlaybackPipeline,
        pmtPid: TsPid,
    ) {
        val filter = checkNotNull(captionFilterOf(pipeline))
        val native = Shadow.extract<PlaybackFilterAdmissionTest.NativeFilter>(filter)
        native.offer(byteArrayOf(0, 0, 1, 0))
        native.closeResult = Tuner.RESULT_UNKNOWN_ERROR
        val withoutCaption = sectionBytes("02b0120001e10000e102f00003e102f0009da8c406")
        var notifications = 0
        controller.setOnSectionIngestedCallback { pid, _, _ -> if (pid == pmtPid) notifications++ }
        controller.onSection(pmtPid, withoutCaption)
        awaitCaptionOwner(pipeline)
        check(notifications == 1 && native.closes == 1 && native.unreadBytes == 4)
        check(captionFilterOf(pipeline) == null)
        postCaptionPesEvent(filter, 4)

        native.closeResult = Tuner.RESULT_SUCCESS
        controller.onSection(pmtPid, withoutCaption)
        awaitCaptionOwner(pipeline)
        check(native.closes == 2 && native.unreadBytes == 0 && native.readSizes.isEmpty())
        controller.onSection(pmtPid, withoutCaption)
        awaitCaptionOwner(pipeline)
        check(native.closes == 2)
    }

    private fun verifyClosedEmptyCaptionDoesNotDelaySi(
        controller: TunerController,
        pipeline: PlaybackPipeline,
        selection: TunerController.AvStreamSelection,
        pmtPid: TsPid,
    ) {
        val previous = checkNotNull(captionFilterOf(pipeline))
        controller.onSection(
            pmtPid,
            sectionBytes(
                "02b02c0001dd0000e101f00003e101f00006e114f008520131fd03000801" +
                    "06e112f008520130fd030008013623e4f3",
            ),
        )
        val preferred = checkNotNull(selection.subtitle).copy(elementaryPid = TsPid(0x112), componentTag = 0x30)
        controller.refreshCaptionInputs(selection.copy(subtitle = preferred), pipeline.playbackGeneration)
        awaitCaptionOwner(pipeline)
        check(Shadow.extract<PlaybackFilterAdmissionTest.NativeFilter>(previous).closes == 1)
        val active = checkNotNull(captionFilterOf(pipeline))
        check(active !== previous)
        var notified = false
        controller.setOnSectionIngestedCallback { pid, _, _ -> notified = pid == pmtPid }
        ReflectionHelpers.getField<LifecycleSerialExecutor>(pipeline, "executor").callControl(5_000L) {
            controller.onSection(
                pmtPid,
                sectionBytes("02b01f0001df0000e102f00003e102f00006e112f008520130fd0300080128d3bb64"),
            )
        }
        check(notified)
        check(checkNotNull(captionFilterOf(pipeline)) === active)
    }

    @Suppress("LongMethod", "MaxLineLength")
    private fun verifyReturningCaptionStaysRetiredWhileOwnerIsBusy(
        controller: TunerController,
        pipeline: PlaybackPipeline,
        selection: TunerController.AvStreamSelection,
        pmtPid: TsPid,
    ) {
        val caption = checkNotNull(selection.subtitle)
        val superimpose =
            caption.copy(elementaryPid = TsPid(0x115), componentTag = 0x38, captionTiming = 2, isCaption = false, isSuperimpose = true)
        val both = sectionBytes("02b02c0001cf0000e101f00003e101f00006e114f008520131fd0300080106e115f008520138fd030008028059993e")
        val changed = sectionBytes("02b02c0001d10000e101f00003e101f00006e110f008520131fd0300080106e115f008520138fd0300080236520bd1")
        val returned = sectionBytes("02b02c0001d30000e101f00003e101f00006e114f008520131fd0300080106e115f008520138fd0300080286ce7a73")
        val generation = ReflectionHelpers.getField<Long>(pipeline, "playbackGeneration")
        controller.onSection(pmtPid, both)
        val restoredSelection = selection.copy(superimpose = superimpose)
        controller.refreshCaptionInputs(restoredSelection, generation)
        awaitCaptionOwner(pipeline)
        val subtitle = checkNotNull(captionFilterOf(pipeline))
        val retained = checkNotNull(captionFilterOf(pipeline, superimpose = true))
        val nativeSubtitle = Shadow.extract<PlaybackFilterAdmissionTest.NativeFilter>(subtitle)
        val executor = ReflectionHelpers.getField<LifecycleSerialExecutor>(pipeline, "executor")
        val busy = CountDownLatch(1)
        val resume = CountDownLatch(1)
        executor.executeData {
            busy.countDown()
            check(resume.await(15, TimeUnit.SECONDS))
        }
        val input = captionInputsOf(controller).getValue(caption.elementaryPid)
        input.languages = listOf(NativeAribCaptionFactParser.Language(0, "jpn", 0, true, null, 0, 0, 0))
        var notifications = 0
        controller.setOnSectionIngestedCallback { pid, _, _ -> if (pid == pmtPid) notifications++ }
        try {
            check(busy.await(5, TimeUnit.SECONDS))
            for ((index, section) in listOf(changed, returned).withIndex()) {
                controller.onSection(pmtPid, section)
                check(notifications == index + 1)
                check(!input.isCurrent && controller.tracksFor(listOf(caption)).isEmpty())
                check(nativeSubtitle.closes == 0)
                controller.refreshCaptionInputs(restoredSelection, generation)
                // 旧Filterへの遅着callbackを投入してもFMQを読まない。
                postCaptionPesEvent(subtitle, 1)
            }
            val queuedBefore = executor.queue.size
            repeat(128) {
                controller.refreshCaptionInputs(restoredSelection.copy(subtitle = null), generation)
                controller.refreshCaptionInputs(restoredSelection, generation)
            }
            check(executor.queue.size == queuedBefore)
        } finally {
            resume.countDown()
        }
        val drained = CountDownLatch(1)
        executor.executeData { drained.countDown() }
        check(drained.await(5, TimeUnit.SECONDS))
        check(nativeSubtitle.readSizes.isEmpty())
        check(nativeSubtitle.closes == 1 && !pipeline.hasPendingCaptionClose())
        check(checkNotNull(captionFilterOf(pipeline)) !== subtitle)
        check(captionInputsOf(controller).getValue(caption.elementaryPid) !== input)
        check(checkNotNull(captionFilterOf(pipeline, superimpose = true)) === retained)
        check(Shadow.extract<PlaybackFilterAdmissionTest.NativeFilter>(retained).closes == 0)
    }

    private fun verifyOpeningCaptionDoesNotResumeAfterReturning(
        controller: TunerController,
        pipeline: PlaybackPipeline,
        selection: TunerController.AvStreamSelection,
        pmtPid: TsPid,
        tuner: PlaybackFilterAdmissionTest.NativeTuner,
    ) {
        controller.onSection(pmtPid, sectionBytes("02b0120001d50000e101f00003e101f000ed4a8869"))
        controller.onSection(
            pmtPid,
            sectionBytes("02b01f0001d70000e101f00003e101f00006e114f008520131fd0300080163a5fe21"),
        )
        val fixture = File(checkNotNull(System.getProperty("realTs.fixtureDirectory")), "test.ts")
        val management = RealTsCaptionFactTest().captionPayloads(fixture.readBytes()).first().payload
        val header = byteArrayOf(0, 0, 1, 0xbd.toByte(), 0, (management.size + 3).toByte(), 0x80.toByte(), 0, 0)
        val pes = header + management
        lateinit var retired: PlaybackFilterAdmissionTest.NativeFilter
        tuner.duringPesOpen = { filter ->
            val native = Shadow.extract<PlaybackFilterAdmissionTest.NativeFilter>(filter)
            retired = native
            native.onStart = {
                // 開設済みのFMQに旧管理と通知がある間に、PMTの削除と復帰が完了する。
                native.offer(pes)
                postCaptionPesEvent(filter, pes.size)
                controller.onSection(pmtPid, sectionBytes("02b0120001d90000e101f00003e101f000cd261c41"))
                controller.onSection(
                    pmtPid,
                    sectionBytes("02b01f0001db0000e101f00003e101f00006e114f008520131fd030008012e336236"),
                )
            }
        }
        val generation = ReflectionHelpers.getField<Long>(pipeline, "playbackGeneration")
        try {
            controller.refreshCaptionInputs(selection, generation)
            awaitCaptionOwner(pipeline)
        } finally {
            tuner.duringPesOpen = null
        }
        val drained = CountDownLatch(1)
        ReflectionHelpers.getField<LifecycleSerialExecutor>(pipeline, "executor").executeData { drained.countDown() }
        check(drained.await(5, TimeUnit.SECONDS))
        check(retired.closes == 1 && retired.readSizes.isEmpty() && retired.unreadBytes == 0)
        check(captionFilterOf(pipeline) == null)
        controller.refreshCaptionInputs(selection, generation)
        awaitCaptionOwner(pipeline)
        checkNotNull(captionFilterOf(pipeline))
        check(controller.tracksFor(listOf(checkNotNull(selection.subtitle))).isEmpty())
    }

    private fun postCaptionPesEvent(
        filter: Filter,
        length: Int,
    ) {
        val event =
            PesEvent::class.java.declaredConstructors
                .single { it.parameterCount == 3 }
                .apply { isAccessible = true }
                .newInstance(0, length, 0) as PesEvent
        ReflectionHelpers.callInstanceMethod<Unit>(
            filter,
            "onFilterEvent",
            ReflectionHelpers.ClassParameter.from(Array<FilterEvent>::class.java, arrayOf<FilterEvent>(event)),
        )
    }

    private fun verifyAudioPmtUpdateWithBusyPlayback(
        controller: TunerController,
        pipeline: PlaybackPipeline,
        selection: TunerController.AvStreamSelection,
        pmtPid: TsPid,
    ) {
        controller.onSection(
            pmtPid,
            sectionBytes("02b01f0001c50000e102f00003e102f00006e114f008520131fd030008012b6611e5"),
        )
        controller.refreshCaptionInputs(selection, ReflectionHelpers.getField<Long>(pipeline, "playbackGeneration"))
        awaitCaptionOwner(pipeline)
        val active = checkNotNull(captionFilterOf(pipeline))
        var notified = false
        controller.setOnSectionIngestedCallback { pid, _, _ -> notified = pid == pmtPid }
        val executor = ReflectionHelpers.getField<LifecycleSerialExecutor>(pipeline, "executor")
        // 字幕維持、未選択の文字スーパー追加、未開設の文字スーパー削除の順に音声とPCRも変更する。
        val sections =
            listOf(
                "02b01f0001c70000e101f00003e101f00006e114f008520131fd030008018e6c2e15",
                "02b02c0001c90000e102f00003e102f00006e114f008520131fd0300080106e115f008520138fd0300080282caf831",
                "02b01f0001cb0000e101f00003e101f00006e114f008520131fd03000801c3fab202",
            )
        for (section in sections) {
            notified = false
            executor.callControl(5_000L) { controller.onSection(pmtPid, sectionBytes(section)) }
            check(notified)
            check(checkNotNull(captionFilterOf(pipeline)) === active)
        }
    }

    private fun verifyCoalescedCaptionUpdates(
        session: MaleicacidLiveSession,
        controller: TunerController,
        pipeline: PlaybackPipeline,
        service: AribService,
        signature: AvPlaybackSignature,
    ) {
        val pmtPid = TsPid(0x100)
        val generation = ReflectionHelpers.getField<Long>(pipeline, "playbackGeneration")
        val playing = PlaybackStartState.Started(signature, generation)
        ReflectionHelpers.setField(session, "playbackState", playing)
        val updates =
            listOf(
                "02b01f0001c70000e101f00003e101f00006e110f008520131fd03000801659d1774" to
                    "02b01f0001c90000e101f00003e101f00006e114f008520131fd030008015c2306df",
                "02b01f0001cb0000e101f00003e101f00006e114f008520132fd03000801ee82a58a" to
                    "02b01f0001cd0000e101f00003e101f00006e114f008520131fd03000801675172d2",
                "02b01f0001cf0000e101f00003e101f00006e114f008520131fd03000800fc49dbb8" to
                    "02b01f0001d10000e101f00003e101f00006e114f008520131fd03000801c70e3ef1",
            )
        for ((intermediate, current) in updates) {
            val before = checkNotNull(captionFilterOf(pipeline))
            controller.onSection(pmtPid, sectionBytes(intermediate))
            awaitCaptionOwner(pipeline)
            check(Shadow.extract<PlaybackFilterAdmissionTest.NativeFilter>(before).closes == 1)
            // Sessionは中間PMTより前に取得したserviceをまだ保持している。
            check(
                ReflectionHelpers.callInstanceMethod<Boolean>(
                    session,
                    "maybeStartPlayback",
                    ReflectionHelpers.ClassParameter.from(AribService::class.java, service),
                ),
            )
            awaitCaptionOwner(pipeline)
            check(captionFilterOf(pipeline) == null)
            controller.onSection(pmtPid, sectionBytes(current))
            check(captionFilterOf(pipeline) == null)
            check(
                ReflectionHelpers.callInstanceMethod<Boolean>(
                    session,
                    "maybeStartPlayback",
                    ReflectionHelpers.ClassParameter.from(AribService::class.java, service),
                ),
            )
            awaitCaptionOwner(pipeline)
            checkNotNull(captionFilterOf(pipeline))
            check(ReflectionHelpers.getField<PlaybackStartState>(session, "playbackState") == playing)
            controller.onSection(pmtPid, sectionBytes(current))
            val reconciled = checkNotNull(ReflectionHelpers.getField<Any?>(controller, "lastCheckedCaptionPmt"))
            // 同じPIDで別のprogram_numberが流れても、選局中サービスの照合結果を保持する。
            controller.onSection(
                pmtPid,
                sectionBytes("02b01f0002c10000e101f00003e101f00006e110f008520131fd03000801e5c32fcd"),
            )
            controller.onSection(pmtPid, sectionBytes(current))
            check(ReflectionHelpers.getField<Any>(controller, "lastCheckedCaptionPmt") === reconciled)
        }
    }

    private fun verifyCoalescedSuperimposeUpdates(
        controller: TunerController,
        pipeline: PlaybackPipeline,
        selection: TunerController.AvStreamSelection,
        pmtPid: TsPid,
    ) {
        val generation = ReflectionHelpers.getField<Long>(pipeline, "playbackGeneration")
        val before = checkNotNull(captionFilterOf(pipeline, superimpose = true))
        controller.onSection(
            pmtPid,
            sectionBytes("02b01f0001d50000e101f00003e101f00006e114f008520131fd03000801fc7c4afc"),
        )
        awaitCaptionOwner(pipeline)
        check(Shadow.extract<PlaybackFilterAdmissionTest.NativeFilter>(before).closes == 1)
        controller.onSection(
            pmtPid,
            sectionBytes("02b01f0001d70000e101f00003e101f00006e114f008520131fd030008006764e396"),
        )
        check(captionFilterOf(pipeline, superimpose = true) == null)
        controller.refreshCaptionInputs(selection, generation)
        awaitCaptionOwner(pipeline)
        checkNotNull(captionFilterOf(pipeline, superimpose = true))
        check(ReflectionHelpers.getField<Long>(pipeline, "playbackGeneration") == generation)
    }

    private fun prepareCaptionPmtUpdates(
        session: MaleicacidLiveSession,
        controller: TunerController,
        channel: TunerController.ResolvedChannel,
        pmtPid: TsPid,
        audioOnly: Boolean = false,
    ) {
        val engine = ReflectionHelpers.getField<AribSiEngine>(session, "aribSiEngine")
        val sdt =
            if (audioOnly) {
                "42f0180011c100000011000001fc8007480502000254318f51d801"
            } else {
                "42f0180011c100000011000001fc80074805010002543154467096"
            }
        val nit =
            if (audioOnly) {
                "40b01c0011c10000f004fe020300f00b00110011f00541030001021fb35f78"
            } else {
                "40b01c0011c10000f004fe020300f00b00110011f005410300010112f079a1"
            }
        val tables =
            listOf(
                TsPid.PAT to "00b0110011c100000001e1000002e100340cca1a",
                TsPid.SDT_BAT to sdt,
                TsPid.NIT to nit,
            )
        for ((pid, section) in tables) {
            check(engine.ingestSection(pid, sectionBytes(section)).status == SiStatus.OK)
        }
        ReflectionHelpers.setField(controller, "currentTune", channel)
        ReflectionHelpers.setField(controller, "tuneAccepted", true)
        ReflectionHelpers.getField<MutableSet<TsPid>>(controller, "dynamicPmtPids").add(pmtPid)
        controller.setOnSectionIngestedCallback(null)
    }

    private fun sectionBytes(hex: String): ByteArray = hex.chunked(2).map { it.toInt(16).toByte() }.toByteArray()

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
                "beginCaptionInput",
                ReflectionHelpers.ClassParameter.from(AribElementaryStream::class.java, caption),
            )
            captionInputsOf(controller).getValue(caption.elementaryPid).languages =
                listOf(NativeAribCaptionFactParser.Language(0, "jpn", 0, true, null, 0, 0, 0))
            session.javaClass
                .getDeclaredMethod("updateTracks", AribService::class.java)
                .apply { isAccessible = true }
                .invoke(session, service)
            check(subtitleIntentId(session) == TunerSelectionPolicy.trackIdForSubtitle(caption))
        }
    }

    @Test
    @Config(shadows = [PlaybackFilterAdmissionTest.NativeTuner::class, PlaybackFilterAdmissionTest.NativeFilter::class])
    fun surfaceWaitDoesNotTurnRepeatedLiveUpdatesIntoPlaybackAttempts() {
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
        verifyUnchangedCaptionRefreshWhilePlaybackOwnerIsBusy(caption = false)
        verifyUnchangedCaptionRefreshWhilePlaybackOwnerIsBusy(caption = true)
    }

    private fun verifyUnchangedCaptionRefreshWhilePlaybackOwnerIsBusy(caption: Boolean) {
        withSurfaceWaitSession(audioOnly = true, caption = caption) { session, service ->
            val controller = ReflectionHelpers.getField<TunerController>(session, "tunerController")
            val pipeline = ReflectionHelpers.getField<PlaybackPipeline>(controller, "playbackPipeline")
            val executor = ReflectionHelpers.getField<LifecycleSerialExecutor>(pipeline, "executor")
            val selection = controller.selectAvStreams(service.serviceKey, service.pcrPid, service.streams)
            val signature =
                ReflectionHelpers.callInstanceMethod<AvPlaybackSignature>(
                    session,
                    "playbackSignatureFor",
                    ReflectionHelpers.ClassParameter.from(AribService::class.java, service),
                    ReflectionHelpers.ClassParameter.from(TunerController.AvStreamSelection::class.java, selection),
                )
            val playing = PlaybackStartState.Started(signature, 7L)
            ReflectionHelpers.setField(session, "playbackState", playing)
            ReflectionHelpers.setField(pipeline, "playbackGeneration", playing.pipelineGeneration)
            val active =
                selection.subtitle?.let { stream ->
                    val tuner = Tuner(RuntimeEnvironment.getApplication(), null, 0)
                    ReflectionHelpers.setField(controller, "tuneAccepted", true)
                    val open =
                        PlaybackPipeline::class.java.declaredMethods
                            .single { it.name.startsWith("createAndStartCaptionPesFilter-") }
                            .apply { isAccessible = true }
                    executor.callControl(5_000L) { open.invoke(pipeline, tuner, stream, false) as Filter }
                }
            check(!caption || active != null)
            val busy = CountDownLatch(1)
            val resume = CountDownLatch(1)
            executor.executeData {
                busy.countDown()
                check(resume.await(10, TimeUnit.SECONDS))
            }
            try {
                check(busy.await(5, TimeUnit.SECONDS))
                check(
                    ReflectionHelpers.callInstanceMethod<Boolean>(
                        session,
                        "maybeStartPlayback",
                        ReflectionHelpers.ClassParameter.from(AribService::class.java, service),
                    ),
                )
                check(ReflectionHelpers.getField<PlaybackStartState>(session, "playbackState") == playing)
                check(captionFilterOf(pipeline) === active)
            } finally {
                resume.countDown()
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
            val signature =
                session.javaClass
                    .getDeclaredMethod(
                        "playbackSignatureFor",
                        AribService::class.java,
                        TunerController.AvStreamSelection::class.java,
                    ).apply { isAccessible = true }
                    .invoke(session, service, selection) as AvPlaybackSignature
            val before = PlaybackStartState.Started(signature, 7L)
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
                    createFilter.invoke(pipeline, tuner, caption, false) as Filter
                }
            val japanese = NativeAribCaptionFactParser.Language(0, "jpn", 0, true, null, 0, 0, 0)
            captionInputsOf(controller).getValue(caption.elementaryPid).languages = listOf(japanese)
            val start =
                session.javaClass
                    .getDeclaredMethod("maybeStartPlayback", AribService::class.java)
                    .apply { isAccessible = true }
            val originalNative = Shadow.extract<PlaybackFilterAdmissionTest.NativeFilter>(original)
            check(start.invoke(session, service) == true)
            awaitCaptionOwner(pipeline)
            check(originalNative.closes == 0)
            check(controller.tracksFor(listOf(caption)).single().language == "jpn")
            val newCaption = caption.copy(componentTag = 0x31)
            val newService = service.copy(streams = service.streams.map { if (it == caption) newCaption else it })
            Shadow.extract<PlaybackFilterAdmissionTest.NativeTuner>(tuner).failNextOpenAt = "start"
            check(start.invoke(session, newService) == true)
            awaitCaptionOwner(pipeline)
            check(originalNative.closes == 1)
            check(captionFilterOf(pipeline) == null)
            check(ReflectionHelpers.getField<Any>(pipeline, "activeSelection") == selection)
            check(start.invoke(session, newService) == true)
            awaitCaptionOwner(pipeline)
            check(originalNative.closes == 1)
            val replacement = checkNotNull(captionFilterOf(pipeline))
            check(replacement !== original)
            val restartSelection = ReflectionHelpers.getField<Any>(pipeline, "activeSelection")
            check(restartSelection == selection.copy(subtitle = newCaption))
            check(controller.tracksFor(listOf(caption, newCaption)).isEmpty())
            captionInputsOf(controller).getValue(caption.elementaryPid).languages =
                listOf(japanese.copy(iso639LanguageCode = "eng"))
            val newTrack = controller.tracksFor(listOf(newCaption)).single()
            check(newTrack.id == TunerSelectionPolicy.trackIdForSubtitle(newCaption) && newTrack.language == "eng")
            check(controller.tracksFor(listOf(caption)).isEmpty())
            check(start.invoke(session, newService) == true)
            awaitCaptionOwner(pipeline)
            check(checkNotNull(captionFilterOf(pipeline)) === replacement)
            check(ReflectionHelpers.getField<Long>(pipeline, "playbackGeneration") == before.pipelineGeneration)
            check(
                session.javaClass
                    .getDeclaredField("playbackState")
                    .apply { isAccessible = true }
                    .get(session) == before,
            )
        }
    }

    // 実Sessionの開始判定を実行する。Controllerの資源は未接続で、不要な開始への到達を失敗にする。
    @Suppress("LongMethod")
    private fun withSurfaceWaitSession(
        audioOnly: Boolean,
        caption: Boolean = false,
        key: ServiceKey = ServiceKey(4, 1, 1),
        secondCaption: Boolean = false,
        block: (MaleicacidLiveSession, AribService) -> Unit,
    ) {
        val context = RuntimeEnvironment.getApplication()
        val session = MaleicacidLiveSession(context, context, "surface-wait-test", "surface-wait-test")
        try {
            val stream = AribElementaryStream(TsPid(0x101), if (audioOnly) 0x03 else 0x02, null, null, null)
            val captionStreams =
                if (caption) {
                    val first = AribElementaryStream(TsPid(0x114), 0x06, null, null, null, isCaption = true)
                    if (secondCaption) listOf(first, first.copy(elementaryPid = TsPid(0x115))) else listOf(first)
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
            if (caption) {
                val controller = ReflectionHelpers.getField<TunerController>(session, "tunerController")
                set(controller, "tuneAccepted", true)
            }
            block(session, service)
        } finally {
            session.releaseAndAwait()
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

internal fun captionInputsOf(controller: TunerController): Map<TsPid, PlaybackPipeline.CaptionInput> =
    ReflectionHelpers.getField(controller, "captionInputs")

internal fun captionFilterOf(
    pipeline: PlaybackPipeline,
    superimpose: Boolean = false,
): Filter? =
    ReflectionHelpers
        .getField<Any?>(pipeline, if (superimpose) "superimposeFilter" else "subtitleFilter")
        ?.let { ReflectionHelpers.getField(it, "filter") }

private fun awaitCaptionOwner(pipeline: PlaybackPipeline) {
    ReflectionHelpers.getField<LifecycleSerialExecutor>(pipeline, "executor").callControl(5_000L) {}
}
