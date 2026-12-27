// 実SDK callback lock・時計・MediaEvent寿命を使い、HAL/native境界だけを置換する。
@file:Suppress("MagicNumber", "MaxLineLength")

package com.maleicacid.tvinput.tis

import android.content.Context
import android.content.ContextWrapper
import android.content.Intent
import android.database.MatrixCursor
import android.graphics.SurfaceTexture
import android.media.AudioFormat
import android.media.AudioTrack
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.media.MediaFormat
import android.media.MediaSync
import android.media.tv.ITvInputManager
import android.media.tv.TvContentRating
import android.media.tv.TvContract
import android.media.tv.TvInputInfo
import android.media.tv.TvInputManager
import android.media.tv.TvInputService
import android.media.tv.TvTrackInfo
import android.media.tv.tuner.Tuner
import android.media.tv.tuner.TunerUtils
import android.media.tv.tuner.filter.Filter
import android.media.tv.tuner.filter.FilterCallback
import android.media.tv.tuner.filter.FilterConfiguration
import android.media.tv.tuner.filter.FilterEvent
import android.media.tv.tuner.filter.MediaEvent
import android.media.tv.tuner.filter.PesEvent
import android.media.tv.tuner.filter.RestartEvent
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.view.Surface
import com.maleicacid.tvinput.aribsi.AribAvcSignaling
import com.maleicacid.tvinput.aribsi.AribCodecFacts
import com.maleicacid.tvinput.aribsi.AribComponentEntry
import com.maleicacid.tvinput.aribsi.AribComponents
import com.maleicacid.tvinput.aribsi.AribElementaryStream
import com.maleicacid.tvinput.aribsi.AribEvent
import com.maleicacid.tvinput.aribsi.AribEventDescriptors
import com.maleicacid.tvinput.aribsi.AribService
import com.maleicacid.tvinput.aribsi.AribSiEngine
import com.maleicacid.tvinput.aribsi.BroadcastSystem
import com.maleicacid.tvinput.aribsi.LivePlaybackSnapshot
import com.maleicacid.tvinput.aribsi.ProgramPublishSnapshot
import com.maleicacid.tvinput.aribsi.ProviderDataBridge
import com.maleicacid.tvinput.aribsi.ServicePolicyEvaluator
import com.maleicacid.tvinput.aribsi.ServiceSemanticFacts
import com.maleicacid.tvinput.aribsi.SiDiscoveryProfile
import com.maleicacid.tvinput.aribsi.SmdSemanticFacts
import com.maleicacid.tvinput.aribsi.SmdSemanticState
import com.maleicacid.tvinput.common.FrequencyHz
import com.maleicacid.tvinput.common.LogTags
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.common.StreamSelector
import com.maleicacid.tvinput.common.TsPid
import org.json.JSONObject
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows
import org.robolectric.annotation.Config
import org.robolectric.annotation.Implementation
import org.robolectric.annotation.Implements
import org.robolectric.annotation.RealObject
import org.robolectric.shadow.api.Shadow
import org.robolectric.shadows.MediaCodecInfoBuilder
import org.robolectric.shadows.ShadowLog
import org.robolectric.shadows.ShadowMediaCodec
import org.robolectric.shadows.ShadowMediaCodecList
import org.robolectric.shadows.ShadowSystemClock
import org.robolectric.util.ReflectionHelpers
import java.io.DataInputStream
import java.io.File
import java.nio.ByteBuffer
import java.nio.file.Files
import java.time.Duration
import java.util.concurrent.CompletableFuture
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executor
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.test.assertContentEquals
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue

@RunWith(RobolectricTestRunner::class)
@Config(
    sdk = [35],
    instrumentedPackages = ["com.maleicacid.tvinput.aribsi"],
    shadows = [
        PlaybackFilterAdmissionTest.NativeTuner::class,
        PlaybackFilterAdmissionTest.NativeFilter::class,
        PlaybackFilterAdmissionTest.NativeMediaEvent::class,
        PlaybackFilterAdmissionTest.NativeLinearBlock::class,
        PlaybackFilterAdmissionTest.NativeCodec::class,
        PlaybackFilterAdmissionTest.DualMonoAudioTrack::class,
        TunerFrontendLeaseTransitionTest.SiEngineBoundary::class,
    ],
)
// 同じproduction ownerとAndroid境界fixtureを共有する。
@Suppress("TooManyFunctions", "LargeClass")
class PlaybackFilterAdmissionTest {
    @Test
    fun repeatedAllowedEvaluationAndFirstOutputNotifyOnlyOnce() {
        RetryFixture().use { fixture ->
            val notifications = mutableListOf<String>()
            captureSessionNotifications(fixture.session, notifications)
            fixture.executor.callControl(5_000L) {
                repeat(100) {
                    reevaluateParentalControls(fixture.session)
                }
                ReflectionHelpers.setField(
                    fixture.session,
                    "playbackState",
                    PlaybackStartState.WaitingFirstOutput(fixture.signature, 7L),
                )
                val controller = ReflectionHelpers.getField<TunerController>(fixture.session, "tunerController")
                val pipeline = ReflectionHelpers.getField<PlaybackPipeline>(controller, "playbackPipeline")
                for (currentGeneration in listOf(8L, 7L)) {
                    ReflectionHelpers.setField(pipeline, "playbackGeneration", currentGeneration)
                    ReflectionHelpers.callInstanceMethod<Unit>(
                        fixture.session,
                        "handleFirstFrameAvailable",
                        ReflectionHelpers.ClassParameter.from(Long::class.javaPrimitiveType, 7L),
                    )
                    assertEquals(currentGeneration == 7L, fixture.state() is PlaybackStartState.Started)
                }
            }
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            assertEquals(1, notifications.count { it == "onContentAllowed" })
            assertEquals(1, notifications.count { it == "onVideoAvailable" })
        }
    }

    @Test
    fun allowedTransitionAndExplicitUnblockResponseAreNotSuppressed() {
        RetryFixture().use { fixture ->
            val notifications = mutableListOf<String>()
            captureSessionNotifications(fixture.session, notifications)
            fixture.executor.callControl(5_000L) {
                val field =
                    MaleicacidLiveSession::class.java
                        .getDeclaredField("lastParentalAccessState")
                        .apply { isAccessible = true }
                for (state in listOf("UNKNOWN", "BLOCKED", "UNKNOWN")) {
                    // 新しい選局と遮断状態からの遷移を、同じSessionの通知境界で検査する。
                    field.set(fixture.session, field.type.enumConstants.single { it.toString() == state })
                    repeat(2) {
                        reevaluateParentalControls(fixture.session)
                    }
                }
                ReflectionHelpers.callInstanceMethod<Unit>(
                    fixture.session,
                    "notifyAllowedContent",
                    ReflectionHelpers.ClassParameter.from(Boolean::class.javaPrimitiveType, true),
                )
                reevaluateParentalControls(fixture.session)
            }
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            assertEquals(4, notifications.count { it == "onContentAllowed" })
        }
    }

    @Test
    @Config(shadows = [CurrentProgramIdentity::class])
    fun unblockingOneRatingKeepsContentBlockedWhenTheNextProviderQueryFails() {
        RetryFixture(context = parentalControlsContext()).use { fixture ->
            val first = TvContentRating.createRating("test", "test", "first")
            val second = TvContentRating.createRating("test", "test", "second")
            val notifications = mutableListOf<String>()
            captureSessionNotifications(fixture.session, notifications)
            fixture.executor.callControl(5_000L) {
                var queries = 0
                val now = System.currentTimeMillis()
                val resolver =
                    CurrentProgramRatingResolver { _, projection, _, _, _ ->
                        if (++queries == 3) {
                            null
                        } else {
                            MatrixCursor(projection).apply {
                                val ratings = "${first.flattenToString()},${second.flattenToString()}"
                                addRow(arrayOf(1L, 1, now - 1_000L, now + 60_000L, ratings, byteArrayOf(1)))
                            }
                        }
                    }
                ReflectionHelpers.setField(fixture.session, "currentProgramRatingResolver", resolver)
                ReflectionHelpers.setField(fixture.session, "currentChannelUri", TvContract.buildChannelUri(1L))
                ReflectionHelpers.setField(fixture.session, "currentService", fixture.signature.serviceKey)
                reevaluateParentalControls(fixture.session)
                unblockOnOwner(fixture.session, first)
                assertEquals(3, queries)
                assertEquals("BLOCKED", ReflectionHelpers.getField<Any>(fixture.session, "lastParentalAccessState").toString())
                assertEquals(PlaybackStartState.Stopped, ReflectionHelpers.getField<PlaybackStartState>(fixture.session, "playbackState"))
                reevaluateParentalControls(fixture.session)
                assertEquals("BLOCKED", ReflectionHelpers.getField<Any>(fixture.session, "lastParentalAccessState").toString())
            }
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            assertEquals(3, notifications.count { it == "onContentBlocked" })
            assertFalse("onContentAllowed" in notifications)
            fixture.executor.callControl(5_000L) { unblockOnOwner(fixture.session, second) }
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            assertEquals(1, notifications.count { it == "onContentAllowed" })
        }
    }

    // 実際のSI入口・設定通知・一時解除を同じSession上で比べ、設定と番組の照会を区別する。
    @Suppress("LongMethod")
    @Test
    @Config(shadows = [CurrentProgramIdentity::class])
    fun liveSiRefreshQueriesRatingsOnlyForAccessOrAnActiveGrant() {
        var controlsEnabled = false
        var settingReads = 0
        val context =
            parentalControlsContext {
                settingReads++
                controlsEnabled
            }
        RetryFixture(surfaceReady = false, context = context).use { fixture ->
            val session = fixture.session
            val serviceKey = fixture.signature.serviceKey
            val controller = ReflectionHelpers.getField<TunerController>(session, "tunerController")
            val engine = ReflectionHelpers.getField<AribSiEngine>(session, "aribSiEngine")
            val snapshot = liveRatingTestSnapshot(serviceKey)
            val rating = TvContentRating.createRating("test", "test", "blocked")
            val now = System.currentTimeMillis()
            var programEnd = now + 60_000L
            var queries = 0
            fixture.executor.callControl(5_000L) {
                Shadow.extract<TunerFrontendLeaseTransitionTest.SiEngineBoundary>(engine).liveSnapshot = snapshot
                val resolver =
                    CurrentProgramRatingResolver { _, projection, _, _, _ ->
                        queries++
                        MatrixCursor(projection).apply {
                            addRow(arrayOf(1L, 1, now - 1_000L, programEnd, rating.flattenToString(), byteArrayOf(1)))
                        }
                    }
                ReflectionHelpers.setField(session, "currentProgramRatingResolver", resolver)
                ReflectionHelpers.setField(session, "currentChannelUri", TvContract.buildChannelUri(1L))
                ReflectionHelpers.setField(session, "currentService", serviceKey)
                ReflectionHelpers.setField(controller, "tuneAccepted", true)
                ReflectionHelpers.setField(controller, "tuneGeneration", 1L)
            }

            fun refreshSi() {
                controller.onSection(TsPid.PAT, leaseTransitionPatFixture(), 1L)
                drainRatingData(fixture.executor)
            }

            fun accessState(): String = ReflectionHelpers.getField<Any>(session, "lastParentalAccessState").toString()

            assertTrue(ServicePolicyEvaluator.evaluateLive(snapshot, serviceKey).registrationReady)
            refreshSi()
            assertEquals("ALLOWED", accessState())
            assertEquals(0, queries)
            assertEquals(1, settingReads)

            controlsEnabled = true
            context.sendBroadcast(Intent(TvInputManager.ACTION_PARENTAL_CONTROLS_ENABLED_CHANGED))
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            drainRatingData(fixture.executor)
            assertEquals("BLOCKED", accessState())
            assertEquals(1, queries)
            refreshSi()
            assertEquals(2, queries)
            assertEquals(3, settingReads)

            session.onUnblockContent(rating)
            drainRatingData(fixture.executor)
            val temporaryUnblocks = ReflectionHelpers.getField<TemporaryContentUnblocks>(session, "temporaryUnblocks")
            val queriesAfterGrant = queries
            controlsEnabled = false
            val shortenedEnd = now + 30_000L
            fixture.executor.callControl(5_000L) {
                assertTrue(temporaryUnblocks.hasGrants)
                programEnd = shortenedEnd
            }
            refreshSi()
            fixture.executor.callControl(5_000L) {
                assertEquals(queriesAfterGrant + 1, queries)
                val elapsed = android.os.SystemClock.elapsedRealtime()
                assertTrue(temporaryUnblocks.contains(rating, shortenedEnd - 1L, elapsed))
                assertFalse(temporaryUnblocks.contains(rating, shortenedEnd, elapsed))
            }
            refreshSi()
            assertEquals(queriesAfterGrant + 1, queries)
        }
    }

    private fun drainRatingData(executor: LifecycleSerialExecutor) {
        // 優先される制御キューではSI更新や設定通知を追い越すため、同じデータキューの末尾まで待つ。
        val drained = CountDownLatch(1)
        executor.executeData { drained.countDown() }
        assertTrue(drained.await(5, TimeUnit.SECONDS))
    }

    private fun liveRatingTestSnapshot(key: ServiceKey): LivePlaybackSnapshot {
        val video = AribElementaryStream(TsPid(0x101), 0x1b, null, null, null)
        val facts =
            ServiceSemanticFacts(
                serviceKey = key,
                serviceType = 1,
                pmtPidResolved = true,
                pmtParsed = true,
                pcrPidResolved = true,
                elementaryStreams = listOf(video),
                requiresCas = false,
                caDescriptorsResolved = true,
                freeCaMode = false,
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
                casFactsCanonicalJson = testCasFacts(false),
            )
        val factsByService = mapOf(key to facts)
        return LivePlaybackSnapshot(
            programs =
                ProgramPublishSnapshot(
                    discoveryProfile = SiDiscoveryProfile.ISDB_T,
                    ingestSequence = 1L,
                    events = emptyList(),
                    updateWindows = emptyList(),
                    semanticFactsByServiceKey = factsByService,
                    descriptorDiagnostics = emptyList(),
                    parserDiagnostics = emptyList(),
                ),
            ingestSequence = 1L,
            services = listOf(AribService(key, "視聴制限の試験局", serviceType = 1, pcrPid = TsPid(0x100), streams = listOf(video))),
            caMetadata = emptyList(),
            pmtPids = emptyMap(),
            catEmmPids = emptyList(),
            semanticFactsByServiceKey = factsByService,
            descriptorDiagnostics = emptyList(),
            parserDiagnostics = emptyList(),
        )
    }

    private fun reevaluateParentalControls(session: MaleicacidLiveSession) {
        ReflectionHelpers.callInstanceMethod<Unit>(
            session,
            "reevaluateParentalControls",
            ReflectionHelpers.ClassParameter.from(Boolean::class.javaPrimitiveType, false),
        )
    }

    private fun unblockOnOwner(
        session: MaleicacidLiveSession,
        rating: TvContentRating,
    ) {
        ReflectionHelpers.callInstanceMethod<Unit>(
            session,
            "onUnblockContentOnSessionExecutor",
            ReflectionHelpers.ClassParameter.from(TvContentRating::class.java, rating),
        )
    }

    private fun parentalControlsContext(isEnabled: () -> Boolean = { true }): Context {
        val service =
            object : ITvInputManager.Default() {
                override fun getTvInputList(userId: Int): List<TvInputInfo> = emptyList()

                override fun isParentalControlsEnabled(userId: Int): Boolean = userId == 0 && isEnabled()

                override fun isRatingBlocked(
                    rating: String,
                    userId: Int,
                ): Boolean = userId == 0 && TvContentRating.unflattenFromString(rating).domain == "test"
            }
        val manager = TvInputManager(service, 0)
        return object : ContextWrapper(RuntimeEnvironment.getApplication()) {
            override fun getApplicationContext(): Context = this

            override fun getSystemServiceName(serviceClass: Class<*>): String? =
                if (serviceClass == TvInputManager::class.java) Context.TV_INPUT_SERVICE else super.getSystemServiceName(serviceClass)

            override fun getSystemService(name: String): Any? =
                if (name == Context.TV_INPUT_SERVICE) manager else super.getSystemService(name)
        }
    }

    // この回帰で固定した一番組のSI JNI境界だけを置き換える。
    @Implements(ProviderDataBridge::class)
    class CurrentProgramIdentity {
        @Implementation
        fun extractProgramKeyResult(providerData: ByteArray?): ProviderDataBridge.ProgramKeyResult? =
            if (providerData?.contentEquals(byteArrayOf(1)) == true) {
                ProviderDataBridge.ProgramKeyResult(ServiceKey(4, 0x4010, 101), 1, "test-program")
            } else {
                null
            }

        @Implementation
        fun buildProgramKey(
            serviceKey: ServiceKey,
            eventId: Int,
        ): String {
            check(serviceKey == ServiceKey(4, 0x4010, 101) && eventId == 1)
            return "test-program"
        }
    }

    private fun captureSessionNotifications(
        session: MaleicacidLiveSession,
        notifications: MutableList<String>,
        onUnavailable: (Int) -> Unit = {},
    ) {
        val callbackType = Class.forName("android.media.tv.ITvInputSessionCallback")
        val callback =
            java.lang.reflect.Proxy.newProxyInstance(callbackType.classLoader, arrayOf(callbackType)) { _, method, args ->
                notifications += method.name
                if (method.name == "onVideoUnavailable") onUnavailable(args[0] as Int)
                null
            }
        ReflectionHelpers.setField(session, "mSessionCallback", callback)
    }

    @Test
    fun holdingParentalPermissionDoesNotCommitVideoAvailability() {
        RetryFixture().use { fixture ->
            val session = fixture.session
            val field =
                MaleicacidLiveSession::class.java
                    .getDeclaredField("lastParentalAccessState")
                    .apply { isAccessible = true }
            val allowed = field.type.enumConstants.single { it.toString() == "ALLOWED" }
            field.set(session, allowed)
            ReflectionHelpers.setField(session, "playbackState", PlaybackStartState.Idle)
            ReflectionHelpers.callInstanceMethod<Unit>(
                session,
                "holdPreviousParentalAccessState",
                ReflectionHelpers.ClassParameter.from(String::class.java, "回復後のプロバイダー照会失敗"),
            )
            assertEquals(allowed, field.get(session))
            assertEquals(PlaybackStartState.Idle, ReflectionHelpers.getField<PlaybackStartState>(session, "playbackState"))
        }
    }

    @Test
    fun compressedInputLossReportsBufferingOnlyWithScheduledRetry() {
        for (surfaceReady in listOf(false, true)) {
            RetryFixture(surfaceReady = surfaceReady).use { fixture ->
                val reasons = mutableListOf<Int>()
                captureSessionNotifications(fixture.session, mutableListOf()) { reasons.add(it) }
                fixture.executor.callControl(5_000L) {
                    ReflectionHelpers.setField(fixture.session, "playbackState", PlaybackStartState.Started(fixture.signature, 7L))
                    val loss =
                        PlaybackPipeline.PlaybackUnavailable(
                            PlaybackPipeline.PlaybackUnavailableReason.COMPRESSED_INPUT_LOSS,
                            "full",
                            7L,
                        )
                    ReflectionHelpers.callInstanceMethod<Unit>(
                        fixture.session,
                        "handlePlaybackUnavailable",
                        ReflectionHelpers.ClassParameter.from(PlaybackPipeline.PlaybackUnavailable::class.java, loss),
                    )
                }
                Shadows.shadowOf(Looper.getMainLooper()).idle()
                assertEquals(surfaceReady, fixture.hasReservation())
                val expected =
                    if (surfaceReady) TvInputManager.VIDEO_UNAVAILABLE_REASON_BUFFERING else TvInputManager.VIDEO_UNAVAILABLE_REASON_UNKNOWN
                assertEquals(listOf(expected), reasons)
                if (surfaceReady) {
                    fixture.runReservation()
                    val retry =
                        ShadowLog.getLogsForTag(LogTags.TIS).map { it.msg }.filter {
                            it.startsWith("PLAYBACK_RETRY ") && "generation=7 reason=COMPRESSED_INPUT_LOSS" in it
                        }
                    assertEquals(
                        listOf("scheduled", "timer", "owner", "eligible"),
                        retry.map { it.substringAfter("stage=").substringBefore(' ') },
                    )
                    assertTrue("delayMs=300" in retry.first())
                    assertTrue("ownerWaitMs=" in retry[2])
                }
            }
        }
    }

    @Test
    fun laterRecoverableFailureInSameTuneCanBecomeEligibleAgain() {
        RetryFixture().use { fixture ->
            fixture.failAndSchedule(7L)
            fixture.runReservation()
            assertEquals(PlaybackStartState.Idle, fixture.state())
            // 再開後の別世代で同種の障害が再発しても、過去の再試行だけで打ち切らない。
            fixture.failAndSchedule(9L)
            fixture.runReservation()
            assertEquals(PlaybackStartState.Idle, fixture.state())
        }
    }

    private fun checkRecoverableFailuresReleaseEachGenerationBeforeRetry() {
        RetryFixture().use { retry ->
            Fixture().use { playback ->
                val controller = ReflectionHelpers.getField<TunerController>(retry.session, "tunerController")
                val sessionPipeline = ReflectionHelpers.getField<PlaybackPipeline>(controller, "playbackPipeline")
                val onFailure =
                    ReflectionHelpers.getField<(PlaybackPipeline.PlaybackUnavailable) -> Unit>(
                        sessionPipeline,
                        "onVideoUnavailable",
                    )
                // CodecとMediaSyncのnative境界だけを模擬し、停止からSessionへの通知まで本番経路を通す。
                ReflectionHelpers.setField(playback.pipeline, "onVideoUnavailable", onFailure)
                for (generation in listOf(7L, 9L)) {
                    val sync = MediaSync()
                    val nativeSync = Shadow.extract<PlaybackMediaSyncReleaseTest.NativeMediaSync>(sync)
                    val codec =
                        playback.executor.callControl(5_000L) {
                            ReflectionHelpers.setField(playback.pipeline, "playbackGeneration", generation)
                            playback.decoder(audio = false, stopOnFailure = true)
                            playback.attachCodec(audio = false).also {
                                ReflectionHelpers.setField(playback.pipeline, "mediaSync", sync)
                            }
                        }
                    retry.executor.callControl(5_000L) {
                        val started = PlaybackStartState.Started(retry.signature, generation)
                        ReflectionHelpers.setField(retry.session, "playbackState", started)
                    }
                    playback.executor.callControl(5_000L) {
                        playback.invoke(
                            "failPlayback",
                            generation,
                            PlaybackPipeline.PlaybackUnavailableReason.FIRST_FRAME_TIMEOUT,
                            "初回映像停止を注入",
                            emptyList<Any>(),
                        )
                    }
                    retry.advanceClock(0L)
                    retry.advanceClock(299L)
                    assertEquals(PlaybackStartState.Failed(retry.signature, generation), retry.state())
                    assertTrue(retry.hasReservation())
                    assertEquals(1, nativeSync.events.count { it == "release" })
                    assertEquals(1, Shadow.extract<NativeCodec>(codec).decoderReleases)
                    playback.codecSurface?.release()
                    playback.codecTexture?.release()
                    playback.codecSurface = null
                    playback.codecTexture = null
                    assertNull(ReflectionHelpers.getField<Any?>(playback.pipeline, "videoDecoder"))
                    assertNull(ReflectionHelpers.getField<MediaSync?>(playback.pipeline, "mediaSync"))
                    assertFalse(ReflectionHelpers.getField<ResourceCleanup>(playback.pipeline, "resourceCleanup").hasPending)
                    retry.advanceClock(1L)
                    assertEquals(PlaybackStartState.Idle, retry.state())
                    assertFalse(retry.hasReservation())
                }
            }
        }
    }

    @Test
    @Config(shadows = [PlaybackMediaSyncReleaseTest.NativeMediaSync::class])
    fun successiveRecoveryTimersAreCancelledByRetuneOrRelease() {
        checkRecoverableFailuresReleaseEachGenerationBeforeRetry()
        for (release in listOf(false, true)) {
            RetryFixture().use { fixture ->
                for (generation in listOf(7L, 9L)) {
                    fixture.reportFailure(generation)
                    fixture.advanceClock(299L)
                    assertEquals(PlaybackStartState.Failed(fixture.signature, generation), fixture.state())
                    assertTrue(fixture.hasReservation())
                    fixture.advanceClock(1L)
                    assertEquals(PlaybackStartState.Idle, fixture.state())
                    assertFalse(fixture.hasReservation())
                }

                fixture.reportFailure(11L)
                val timer = fixture.pendingTimer()
                val handler = ReflectionHelpers.getField<Handler>(fixture.session, "unblockTimerHandler")
                assertTrue(handler.hasCallbacks(timer))
                if (release) {
                    fixture.session.onRelease()
                    assertTrue(fixture.executor.awaitTermination(5, TimeUnit.SECONDS))
                } else {
                    // 新しい選局を受付し、登録チャンネルがない場合でも旧予約が残らないことを確認する。
                    fixture.executor.callControl(5_000L) {
                        ReflectionHelpers.callInstanceMethod<Boolean>(
                            fixture.session,
                            "onTuneOnSessionExecutor",
                            ReflectionHelpers.ClassParameter.from(Uri::class.java, TvContract.buildChannelUri(1L)),
                        )
                    }
                    assertFalse(fixture.hasReservation())
                }
                // 期限到達でRunnableが自然に消える前に、Handlerから取り消されたことを検査する。
                assertFalse(handler.hasCallbacks(timer))
                assertNull(ReflectionHelpers.getField<Runnable?>(fixture.session, "playbackRetryTask"))
                if (release) {
                    Shadows.shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(301L))
                    assertEquals(
                        PlaybackStartState.Stopped,
                        ReflectionHelpers.getField<PlaybackStartState>(fixture.session, "playbackState"),
                    )
                } else {
                    val retuneState = fixture.state()
                    fixture.runReservation()
                    assertEquals(retuneState, fixture.state())
                }
            }
        }
    }

    @Test
    fun audioOnlyRecoverableFailureCanRetryWithoutVideoSurface() {
        RetryFixture(audioOnly = true, surfaceReady = false).use { fixture ->
            for (generation in listOf(7L, 9L)) {
                fixture.failAndSchedule(generation, PlaybackPipeline.PlaybackUnavailableReason.RECOVERABLE_CODEC_ERROR)
                assertTrue(fixture.hasReservation())
                fixture.runReservation()
                assertEquals(PlaybackStartState.Idle, fixture.state())
            }
        }
    }

    @Test
    fun audioOnlySurfaceChangesPreserveFailedGenerationAndPendingRetry() {
        RetryFixture(audioOnly = true, surfaceReady = false).use { fixture ->
            fixture.failAndSchedule(7L, PlaybackPipeline.PlaybackUnavailableReason.RECOVERABLE_CODEC_ERROR)
            val failed = fixture.state()
            fixture.changeAudioOnlySurface(attach = true)
            assertEquals(failed, fixture.state())
            assertTrue(fixture.hasReservation())
            fixture.changeAudioOnlySurface(attach = false)
            assertEquals(failed, fixture.state())
            assertTrue(fixture.hasReservation())
            fixture.runReservation()
            assertFalse(fixture.hasReservation())
            assertEquals(PlaybackStartState.Idle, fixture.state())
        }
    }

    @Test
    fun audioOnlySurfaceChangesPreserveRetryWhileServiceFactsAreMissing() {
        RetryFixture(audioOnly = true, surfaceReady = false).use { fixture ->
            fixture.failAndSchedule(7L, PlaybackPipeline.PlaybackUnavailableReason.RECOVERABLE_CODEC_ERROR)
            val failed = fixture.state()
            fixture.changeAudioOnlySurface(attach = true, serviceAvailable = false)
            assertEquals(failed, fixture.state())
            assertTrue(fixture.hasReservation())
            fixture.changeAudioOnlySurface(attach = false, serviceAvailable = false)
            assertEquals(failed, fixture.state())
            assertTrue(fixture.hasReservation())
            fixture.runReservation()
            assertFalse(fixture.hasReservation())
            assertEquals(PlaybackStartState.Idle, fixture.state())
        }
    }

    @Suppress("LongMethod")
    @Test
    @Config(shadows = [CurrentProgramIdentity::class, PlaybackStartupCleanupTest.NativeMediaSync::class])
    fun parentalReevaluationPreservesPendingRecoveryUnlessBlocked() {
        for (block in listOf(false, true)) {
            var controlsEnabled = false
            val context = parentalControlsContext { controlsEnabled }
            RetryFixture(context = context).use { fixture ->
                val session = fixture.session
                val key = fixture.signature.serviceKey
                val controller = ReflectionHelpers.getField<TunerController>(session, "tunerController")
                fixture.executor.callControl(5_000L) {
                    val channel =
                        TunerController.ResolvedChannel(
                            null,
                            "retry",
                            key,
                            1,
                            "test",
                            "1",
                            "ISDB_T",
                            FrequencyHz(473_000_000L),
                            StreamSelector.NONE,
                            null,
                            null,
                        )
                    ReflectionHelpers.setField(session, "currentService", key)
                    ReflectionHelpers.setField(controller, "currentTune", channel)
                    ReflectionHelpers.setField(controller, "tuneAccepted", true)
                    ReflectionHelpers.setField(controller, "tuneGeneration", 1L)
                    controller.setSurface(ReflectionHelpers.getField<Surface>(session, "surface"))
                    val resolver =
                        CurrentProgramRatingResolver { _, projection, _, _, _ ->
                            MatrixCursor(projection).apply {
                                val now = System.currentTimeMillis()
                                val rating = TvContentRating.createRating("test", "test", "blocked")
                                addRow(arrayOf(1L, 1, now - 1_000L, now + 60_000L, rating.flattenToString(), byteArrayOf(1)))
                            }
                        }
                    ReflectionHelpers.setField(session, "currentProgramRatingResolver", resolver)
                    ReflectionHelpers.setField(session, "currentChannelUri", TvContract.buildChannelUri(1L))
                    // 許可状態が既に確定している失敗世代を用いる。開始処理をここでは発火しない。
                    reevaluateParentalControls(session)
                    ReflectionHelpers.setField(session, "latestLiveSnapshot", liveRatingTestSnapshot(key))
                }
                fixture.reportFailure(7L)
                val failed = fixture.state()
                assertTrue(failed is PlaybackStartState.Failed)
                val reservation = fixture.pendingTimer()
                controlsEnabled = block
                context.sendBroadcast(Intent(TvInputManager.ACTION_PARENTAL_CONTROLS_ENABLED_CHANGED))
                Shadows.shadowOf(Looper.getMainLooper()).idle()
                drainRatingData(fixture.executor)
                if (block) {
                    assertFalse(fixture.hasReservation())
                    assertEquals(PlaybackStartState.Stopped, fixture.state())
                    reservation.run()
                    drainRatingData(fixture.executor)
                    assertEquals(PlaybackStartState.Stopped, fixture.state())
                } else {
                    assertEquals(failed, fixture.state())
                    assertTrue(reservation === fixture.pendingTimer())
                    fixture.runReservation()
                    assertFalse(fixture.hasReservation())
                    assertTrue(fixture.state() is PlaybackStartState.WaitingFirstOutput)
                }
            }
        }
    }

    @Test
    fun videoRecoveryRequiresValidSurfaceBothWhenScheduledAndWhenRun() {
        RetryFixture(surfaceReady = false).use { fixture ->
            fixture.failAndSchedule(7L)
            assertFalse(fixture.hasReservation())
            assertEquals(PlaybackStartState.Failed(fixture.signature, 7L), fixture.state())
        }
        ShadowLog.setLoggable(LogTags.TIS, android.util.Log.DEBUG)
        RetryFixture().use { fixture ->
            fixture.failAndSchedule(7L)
            assertTrue(fixture.hasReservation())
            fixture.detachSurface()
            fixture.runReservation()
            assertTrue(
                ShadowLog.getLogsForTag(LogTags.TIS).any {
                    "generation=7 reason=FIRST_FRAME_TIMEOUT stage=skipped cause=surface_invalid" in it.msg
                },
            )
            assertEquals(PlaybackStartState.Failed(fixture.signature, 7L), fixture.state())
        }
    }

    @Test
    fun delayedRecoveryCannotReplaceStoppedReleasedOrNewTuneState() {
        for (boundary in listOf("stop", "release", "tune")) {
            RetryFixture().use { fixture ->
                fixture.failAndSchedule(7L)
                val next = PlaybackStartState.Stopped
                fixture.executor.callControl(5_000L) {
                    ReflectionHelpers.setField(fixture.session, "playbackState", next)
                    if (boundary == "release") fixture.released.set(true)
                    if (boundary == "tune") {
                        ReflectionHelpers.setField(fixture.session, "currentGeneration", 2L)
                        ReflectionHelpers.setField(
                            fixture.session,
                            "playbackState",
                            PlaybackStartState.Failed(fixture.signature, 9L),
                        )
                    }
                }
                val expected = fixture.state()
                fixture.runReservation()
                assertEquals(expected, fixture.state())
            }
        }
    }

    // native SIのみShadowに委ね、SessionとControllerは本番コンストラクタで初期化する。
    // SIは未取得とし、再試行受付までを検査する。実Codec再開・描画の証明ではない。
    private class RetryFixture(
        audioOnly: Boolean = false,
        surfaceReady: Boolean = true,
        context: Context = RuntimeEnvironment.getApplication(),
    ) : AutoCloseable {
        val session =
            MaleicacidLiveSession(
                context,
                RuntimeEnvironment.getApplication(),
                "session-recovery-test",
                "retry-fixture",
            )
        val executor = ReflectionHelpers.getField<LifecycleSerialExecutor>(session, "sessionExecutor")
        val released = ReflectionHelpers.getField<AtomicBoolean>(session, "releaseOnce")
        val signature =
            AvPlaybackSignature(
                serviceKey = ServiceKey(4, 0x4010, 101),
                pcrPid = TsPid(0x100),
                videoPid = if (audioOnly) null else TsPid(0x101),
                videoStreamType = if (audioOnly) null else 0x1b,
                audioPid = if (audioOnly) TsPid(0x102) else null,
                audioStreamType = if (audioOnly) 0x03 else null,
                clear = true,
                keyTokenAvailable = false,
            )
        private val texture = SurfaceTexture(0)
        private val surface = Surface(texture)

        init {
            ReflectionHelpers.setField(session, "surface", surface.takeIf { surfaceReady })
            ReflectionHelpers.setField(session, "currentGeneration", 1L)
            check(surface.isValid)
        }

        fun failAndSchedule(
            generation: Long,
            reason: PlaybackPipeline.PlaybackUnavailableReason = PlaybackPipeline.PlaybackUnavailableReason.FIRST_FRAME_TIMEOUT,
        ) {
            executor.callControl(5_000L) {
                ReflectionHelpers.setField(session, "playbackState", PlaybackStartState.Failed(signature, generation))
                MaleicacidLiveSession::class.java
                    .getDeclaredMethod(
                        "scheduleRecoverablePlaybackRetry",
                        PlaybackPipeline.PlaybackUnavailable::class.java,
                    ).apply { isAccessible = true }
                    .invoke(
                        session,
                        PlaybackPipeline.PlaybackUnavailable(
                            reason,
                            "injected",
                            generation,
                        ),
                    )
            }
        }

        fun hasReservation(): Boolean =
            executor.callControl(5_000L) { ReflectionHelpers.getField<Any?>(session, "playbackRetryTask") != null }

        fun pendingTimer(): Runnable = executor.callControl(5_000L) { ReflectionHelpers.getField(session, "playbackRetryTask") }

        fun reportFailure(generation: Long) {
            executor.callControl(5_000L) {
                ReflectionHelpers.setField(session, "playbackState", PlaybackStartState.Started(signature, generation))
                val failure =
                    PlaybackPipeline.PlaybackUnavailable(
                        PlaybackPipeline.PlaybackUnavailableReason.FIRST_FRAME_TIMEOUT,
                        "injected",
                        generation,
                    )
                ReflectionHelpers.callInstanceMethod<Unit>(
                    session,
                    "handlePlaybackUnavailable",
                    ReflectionHelpers.ClassParameter.from(PlaybackPipeline.PlaybackUnavailable::class.java, failure),
                )
            }
        }

        // 同じ予約のSurface接続・切断を既存Session境界へ注入するfixtureを保つ。
        @Suppress("LongMethod")
        fun changeAudioOnlySurface(
            attach: Boolean,
            serviceAvailable: Boolean = true,
        ) {
            val programs =
                com.maleicacid.tvinput.aribsi.ProgramPublishSnapshot(
                    discoveryProfile = 0,
                    ingestSequence = 0L,
                    events = emptyList(),
                    updateWindows = emptyList(),
                    semanticFactsByServiceKey = emptyMap(),
                    descriptorDiagnostics = emptyList(),
                    parserDiagnostics = emptyList(),
                )
            val service =
                com.maleicacid.tvinput.aribsi
                    .AribService(signature.serviceKey, "audio-only", serviceType = 2)
            executor.callControl(5_000L) {
                ReflectionHelpers.setField(session, "currentService", signature.serviceKey)
                ReflectionHelpers.setField(
                    session,
                    "latestLiveSnapshot",
                    com.maleicacid.tvinput.aribsi.LivePlaybackSnapshot(
                        programs,
                        0L,
                        if (serviceAvailable) listOf(service) else emptyList(),
                        emptyList(),
                        emptyMap(),
                        emptyList(),
                        emptyMap(),
                        emptyList(),
                        emptyList(),
                    ),
                )
                val reserved = ReflectionHelpers.getField<Runnable>(session, "playbackRetryTask")
                assertTrue(
                    ReflectionHelpers.callInstanceMethod<Boolean>(
                        session,
                        "onSetSurfaceOnSessionExecutor",
                        ReflectionHelpers.ClassParameter.from(Surface::class.java, surface.takeIf { attach }),
                    ),
                )
                assertTrue(reserved === ReflectionHelpers.getField<Runnable?>(session, "playbackRetryTask"))
                // 再開条件のSIは未取得へ戻し、実予約消費→通常開始受付のIdle境界を確認する。
                ReflectionHelpers.setField(session, "latestLiveSnapshot", null)
            }
        }

        fun detachSurface() {
            executor.callControl(5_000L) { ReflectionHelpers.setField(session, "surface", null) }
        }

        fun runReservation() = advanceClock(301L)

        fun advanceClock(millis: Long) {
            Shadows.shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(millis))
            val drained = CountDownLatch(1)
            executor.executeData { drained.countDown() }
            check(drained.await(5, TimeUnit.SECONDS))
        }

        fun state(): PlaybackStartState = executor.callControl(5_000L) { ReflectionHelpers.getField(session, "playbackState") }

        override fun close() {
            Shadows.shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(301L))
            session.onRelease()
            check(released.get())
            val cleanup = ReflectionHelpers.getField<ResourceCleanup?>(session, "releaseCleanup")
            if (!executor.isShutdown) {
                val error = runCatching { checkNotNull(cleanup).requireComplete() }.exceptionOrNull()
                val causes = error?.suppressed?.joinToString { "${it.javaClass.simpleName}: ${it.message}" }
                throw IllegalStateException("正規生成Sessionの解放が未完了です: $causes", error)
            }
            check(executor.awaitTermination(5, TimeUnit.SECONDS))
            surface.release()
            texture.release()
        }
    }

    @Test
    fun largeVideoPayloadReachesCodecInput() {
        // 結合CIではHALが配送した符号化AUを使用し、通常CIでは受付長だけを検査する。
        val source = System.getenv("LARGE_AV_ES")
        val bytes = source?.let { java.io.File(it).readBytes() } ?: ByteArray(1024 * 1024 + 1)
        val pts90k =
            source?.let {
                java.io
                    .File("$it.pts")
                    .readText()
                    .toLong()
            } ?: 90_000L
        assertTrue(bytes.size > 1024 * 1024)
        Fixture().use { fixture ->
            fixture.decoder()
            val codec = fixture.attachCodec()
            fixture.executor.callControl(5_000L) {
                ReflectionHelpers
                    .getField<PlaybackPipeline.PtsEpochCoordinator>(fixture.pipeline, "ptsEpochCoordinator")
                    .normalize(PlaybackPipeline.PtsTrack.AUDIO, 0L)
            }
            val sample = mediaEvent(bytes.size.toLong(), pts90k)
            val block = ReflectionHelpers.callConstructor(MediaCodec.LinearBlock::class.java)
            Shadow.extract<NativeLinearBlock>(block).data = bytes
            Shadow.extract<NativeMediaEvent>(sample).block = block
            deliver(fixture.avFilter(false), sample)
            postCodecCallback(codec, 1, 0, null)
            assertTrue(Shadow.extract<NativeCodec>(codec).inputQueued.await(5, TimeUnit.SECONDS))
            fixture.drain()
            assertEquals(1, Shadow.extract<NativeMediaEvent>(sample).blockReads)
            val nativeCodec = Shadow.extract<NativeCodec>(codec)
            assertEquals(bytes.size, nativeCodec.lastInputSize)
            assertEquals(((1L shl 32) + pts90k) * 1_000_000L / 90_000L, nativeCodec.lastInputPtsUs)
            assertTrue(nativeCodec.lastInputBlock === block)
            assertEquals(bytes.size, block.map().remaining())
        }
    }

    @Test
    fun secondOverflowMustInvalidatePartialHeader() {
        Fixture().use { fixture ->
            fixture.decoder(videoKind = PlaybackPipeline.VideoCodecKind.MPEG2)
            val filter = fixture.avFilter(false)
            status(filter, Filter.STATUS_OVERFLOW)
            fixture.drain()
            val event = mediaEvent(4L)
            val block = ReflectionHelpers.callConstructor(MediaCodec.LinearBlock::class.java)
            Shadow.extract<NativeLinearBlock>(block).data = byteArrayOf(0, 0, 1, 0xb3.toByte())
            Shadow.extract<NativeMediaEvent>(event).block = block
            deliver(filter, event)
            fixture.drain()
            status(filter, Filter.STATUS_OVERFLOW)
            fixture.drain()
            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "videoDecoder")
            val getProbe =
                decoder.javaClass.superclass
                    .getDeclaredMethod("getConfigurationProbe")
                    .apply { isAccessible = true }
            val probe = getProbe.invoke(decoder) as CodecHeaderProbe
            var fabricated = false
            fixture.executor.callControl(5000L) {
                probe.find(ByteBuffer.wrap(byteArrayOf(0x5a, 4, 0x38, 0x30))) {
                    fabricated = true
                    true
                }
            }
            assertFalse(fabricated, "overflowを跨いだ非連続バイトからsequence headerを構成してはならない")
        }
    }

    @Test
    fun mpegAudioProbeRejectsReservedHeadersAndContinuesToValidFormat() {
        val probe = CodecHeaderProbe(CodecHeaderProbe.Kind.MPEG_AUDIO)
        val formats = mutableListOf<MediaFormat?>()

        fun accept(candidate: CodecHeaderProbe.Candidate): Boolean {
            val format = PlaybackPipeline.EsHeaderParser.mpegAudioFormat((candidate as CodecHeaderProbe.Candidate.Header).bytes)
            formats.add(format)
            return format != null
        }
        assertFalse(probe.find(ByteBuffer.wrap(byteArrayOf(0xff.toByte(), 0xeb.toByte(), 0x90.toByte(), 0x64)), ::accept))
        assertFalse(probe.find(ByteBuffer.wrap(byteArrayOf(0xff.toByte(), 0xf9.toByte(), 0x90.toByte(), 0x64)), ::accept))
        assertEquals(listOf<MediaFormat?>(null, null), formats)
        assertFalse(probe.find(ByteBuffer.wrap(byteArrayOf(0xff.toByte(), 0xfb.toByte())), ::accept))
        assertTrue(probe.find(ByteBuffer.wrap(byteArrayOf(0x90.toByte(), 0x64)), ::accept))
        val format = requireNotNull(formats.last())
        assertEquals(MediaFormat.MIMETYPE_AUDIO_MPEG, format.getString(MediaFormat.KEY_MIME))
        assertEquals(44100, format.getInteger(MediaFormat.KEY_SAMPLE_RATE))
        assertEquals(2, format.getInteger(MediaFormat.KEY_CHANNEL_COUNT))
        assertEquals(3, formats.size)
    }

    // flush前後と次の入力欠落を同じFilterの一連の操作として検査する。
    @Suppress("LongMethod")
    @Test
    fun avOverflowDiscardsPreFlushAndInFlightInputAndAcceptsPostFlushInput() {
        for ((audio, afterClear) in listOf(false to false, false to true, true to false, true to true)) {
            val newInput = mappedMediaEvent()
            Fixture().use { fixture ->
                fixture.decoder(audio)
                val filter = fixture.avFilter(audio)
                val decoderField = if (audio) "audioDecoder" else "videoDecoder"
                val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, decoderField)
                val native = Shadow.extract<NativeFilter>(filter)
                val pending = mappedMediaEvent()
                deliver(filter, pending)
                fixture.drain()
                assertEquals(listOf(pending), fixture.pendingEvents(audio))
                val old = mappedMediaEvent()
                val beforeExecution = mappedMediaEvent()
                val duringFlush = mappedMediaEvent()
                val (started, allow) = native.blockNextReclamation(afterClear)
                try {
                    fixture.whileOwnerBlocked {
                        deliver(filter, old)
                        status(filter, Filter.STATUS_OVERFLOW)
                        deliver(filter, beforeExecution)
                    }
                    assertTrue(started.await(5, TimeUnit.SECONDS))
                    deliver(filter, duringFlush)
                } finally {
                    allow.countDown()
                }
                fixture.drain()
                assertEquals(emptyList(), fixture.pendingEvents(audio))
                for (event in listOf(old, beforeExecution, duringFlush)) {
                    assertEquals(0, Shadow.extract<NativeMediaEvent>(event).blockReads)
                    assertEquals(1, Shadow.extract<NativeMediaEvent>(event).releases)
                }
                assertEquals(1, Shadow.extract<NativeMediaEvent>(pending).releases)
                // 回復後に新しいsampleが届くまで、さらにOVERFLOWを受けても同じflushは行わない。
                status(filter, Filter.STATUS_OVERFLOW)
                fixture.drain()
                assertEquals(1, native.flushes)
                deliver(filter, newInput)
                fixture.drain()
                assertEquals(listOf(newInput), fixture.pendingEvents(audio))
                assertEquals(1, Shadow.extract<NativeMediaEvent>(newInput).blockReads)
                assertEquals(0, Shadow.extract<NativeMediaEvent>(newInput).releases)
                assertEquals(7L, fixture.pipeline.currentPlaybackGenerationForTest())
                assertTrue(decoder === ReflectionHelpers.getField<Any>(fixture.pipeline, decoderField))
                assertEquals(0, native.closes)
                status(filter, Filter.STATUS_OVERFLOW)
                fixture.drain()
                // 構成前でも新しい入力を受理した後の欠落は再び回収する。
                assertEquals(2, native.flushes)
                assertEquals(emptyList(), fixture.pendingEvents(audio))
                assertEquals(1, Shadow.extract<NativeMediaEvent>(newInput).releases)
                val progress = fixture.progress()
                assertTrue(progress.count(PlaybackDataPathProgress.Stage.OVERFLOW, audio) > 0L)
                assertEquals(0L, progress.count(PlaybackDataPathProgress.Stage.CODEC_OUTPUT, audio))
                assertEquals(0L, progress.count(PlaybackDataPathProgress.Stage.FLUSH_FAILED, audio))
                assertEquals(2L, progress.count(PlaybackDataPathProgress.Stage.VALID_SAMPLE, audio))
                assertTrue(fixture.failures.isEmpty())
            }
            assertEquals(1, Shadow.extract<NativeMediaEvent>(newInput).releases)
        }
    }

    @Test
    fun overflowWithConfiguredCodecRetiresItsReferencesInsteadOfContinuingAfterFilterFlush() {
        Fixture().use { fixture ->
            fixture.decoder()
            fixture.attachCodec()
            val filter = fixture.avFilter(false)
            val nativeFilter = Shadow.extract<NativeFilter>(filter)
            val pending = mappedMediaEvent()
            deliver(filter, pending)
            fixture.drain()
            status(filter, Filter.STATUS_OVERFLOW)
            fixture.drain()
            assertEquals(0, nativeFilter.flushes)
            assertNull(ReflectionHelpers.getField<Any?>(fixture.pipeline, "videoDecoder"))
            assertNull(ReflectionHelpers.getField<Filter?>(fixture.pipeline, "videoFilter"))
            assertEquals(1, Shadow.extract<NativeMediaEvent>(pending).releases)
            // 停止完了後、失敗した元世代と入力欠落の種別をSessionへ渡す。
            assertTrue(
                fixture.unavailable.any {
                    it.reason == PlaybackPipeline.PlaybackUnavailableReason.COMPRESSED_INPUT_LOSS && it.generation == 7L
                },
            )
        }
    }

    @Test
    fun failedAvFlushKeepsInputClosedUntilSuccessfulFlush() {
        for (audio in listOf(false, true)) {
            Fixture().use { fixture ->
                fixture.decoder(audio)
                val filter = fixture.avFilter(audio)
                val native = Shadow.extract<NativeFilter>(filter)
                native.flushResult = Tuner.RESULT_UNKNOWN_ERROR
                status(filter, Filter.STATUS_OVERFLOW)
                fixture.drain()
                val rejected = mappedMediaEvent()
                deliver(filter, rejected)
                fixture.drain()
                assertEquals(emptyList(), fixture.pendingEvents(audio))
                assertEquals(0, Shadow.extract<NativeMediaEvent>(rejected).blockReads)
                assertEquals(1, Shadow.extract<NativeMediaEvent>(rejected).releases)
                val progress = fixture.progress()
                assertTrue(progress.count(PlaybackDataPathProgress.Stage.FLUSH_FAILED, audio) > 0L)
                assertEquals(0L, progress.count(PlaybackDataPathProgress.Stage.FLUSH_FAILED, !audio))
                assertTrue(fixture.unavailable.any { it.detail.contains("FLUSH_FAILED=") })
                native.flushResult = Tuner.RESULT_SUCCESS
                status(filter, Filter.STATUS_OVERFLOW)
                fixture.drain()
                val accepted = mappedMediaEvent()
                deliver(filter, accepted)
                fixture.drain()
                assertEquals(listOf(accepted), fixture.pendingEvents(audio))
                assertTrue(progress.count(PlaybackDataPathProgress.Stage.FLUSH_SUCCEEDED, audio) > 0L)
            }
        }
    }

    @Test
    fun normalVideoAudioCaptionAndStatusBurstsReturnWithoutClosingPlayback() {
        Fixture().use { fixture ->
            val video = fixture.avFilter(false)
            val audio = fixture.avFilter(true)
            val caption = fixture.captionFilter()
            val events = List(130) { mediaEvent(1L) }
            fixture.whileOwnerBlocked {
                repeat(65) { index ->
                    deliver(video, events[index])
                    deliver(audio, events[index + 65])
                    deliver(caption, restartEvent())
                    status(video, Filter.STATUS_DATA_READY)
                    status(audio, Filter.STATUS_DATA_READY)
                    status(caption, Filter.STATUS_DATA_READY)
                }
                assertFalse(fixture.released())
            }
            fixture.drain()
            assertEquals(65, fixture.captionDiscontinuities)
            events.forEach {
                val native = Shadow.extract<NativeMediaEvent>(it)
                assertEquals(1, native.blockReads)
                assertEquals(1, native.releases)
                assertTrue(native.releaseThread.orEmpty().startsWith("maleicacid-playback-"))
            }
            assertEquals(7L, fixture.pipeline.currentPlaybackGenerationForTest())
            assertTrue(fixture.failures.isEmpty())
            for (filter in listOf(video, audio, caption)) assertEquals(0, Shadow.extract<NativeFilter>(filter).closes)
        }
    }

    @Test
    fun nearAndMaxSizedHevcEventsRemainAdmissibleAndReleaseOnce() {
        val maximum = 16L * 1024 * 1024
        for (length in listOf(maximum - 2048L, maximum - 2047L, maximum - 1L, maximum)) {
            Fixture().use { fixture ->
                fixture.decoder(videoKind = PlaybackPipeline.VideoCodecKind.HEVC)
                val filter = fixture.avFilter(false, PlaybackPipeline.VideoCodecKind.HEVC)
                val event = mediaEvent(length)
                val processed = CountDownLatch(1)
                Shadow.extract<NativeMediaEvent>(event).onRelease = { processed.countDown() }
                fixture.whileOwnerBlocked { deliver(filter, event) }
                // 最大近傍でも拒否されず、ownerが処理した後だけreleaseへ到達する。
                assertTrue(processed.await(5, TimeUnit.SECONDS))
                fixture.executor.callControl(5_000L) { Unit }
                assertEquals(1, Shadow.extract<NativeMediaEvent>(event).blockReads)
                assertEquals(1, Shadow.extract<NativeMediaEvent>(event).releases)
                assertFalse(fixture.released())
            }
        }
    }

    @Test
    fun malformedHevcSpsStopsAndReleasesInputBeforePpsArrives() {
        val headers = hevcHeaders()
        val incomplete = mappedMediaEvent(headers[0] + headers[1].copyOf(10) + byteArrayOf(0, 0))
        val delimiter = mappedMediaEvent(byteArrayOf(1, 0x46, 0x01, 0x10))
        val accepted = listOf(incomplete, delimiter)
        Fixture().use { fixture ->
            fixture.decoder(videoKind = PlaybackPipeline.VideoCodecKind.HEVC)
            val filter = fixture.avFilter(false, PlaybackPipeline.VideoCodecKind.HEVC)
            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "videoDecoder")
            deliver(filter, incomplete)
            fixture.drain()
            // 構成待ちは有限probe内に保持し、先行event本体は解放する。
            assertTrue(fixture.pendingEvents(false).isEmpty())
            assertTrue(fixture.failures.isEmpty())
            assertTrue(fixture.unavailable.isEmpty())
            assertEquals(1, Shadow.extract<NativeMediaEvent>(incomplete).releases)
            deliver(filter, delimiter)
            fixture.drain()
            // PPSも起動期限も待たず、完結した不正SPSを既存の停止・解放経路へ渡す。
            assertEquals(PlaybackPipeline.PlaybackUnavailableReason.VIDEO_CODEC_ERROR, fixture.failures.single().first)
            assertEquals(PlaybackPipeline.PlaybackUnavailableReason.VIDEO_CODEC_ERROR, fixture.unavailable.single().reason)
            fixture.assertStoppedVideo(decoder, filter, accepted)
            accepted.forEach { event ->
                val native = Shadow.extract<NativeMediaEvent>(event)
                assertEquals(1, Shadow.extract<NativeLinearBlock>(requireNotNull(native.block)).recycles)
            }
        }
        accepted.forEach { event ->
            val native = Shadow.extract<NativeMediaEvent>(event)
            assertEquals(1, native.releases)
            assertEquals(1, Shadow.extract<NativeLinearBlock>(requireNotNull(native.block)).recycles)
        }
    }

    @Test
    fun hevcStartupAdmissionLossStopsAndInvalidatesOldInput() {
        for (oversized in listOf(false, true)) {
            Fixture().use { fixture ->
                val kind = PlaybackPipeline.VideoCodecKind.HEVC
                fixture.decoder(videoKind = kind)
                val filter = fixture.avFilter(false, kind)
                val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "videoDecoder")
                val headers = mappedMediaEvent(hevcHeaders().reduce(ByteArray::plus) + byteArrayOf(0, 0, 1))
                deliver(filter, headers)
                fixture.drain()
                assertTrue(fixture.pendingEvents(false).isEmpty())
                assertEquals(1, Shadow.extract<NativeMediaEvent>(headers).releases)
                val rejected = if (oversized) mediaEvent(16L * 1024 * 1024 + 1) else mappedMediaEvent()
                val late = mappedMediaEvent(byteArrayOf(0x26, 1, 0xbf.toByte(), 0xff.toByte()))
                fixture.whileOwnerBlocked {
                    if (!oversized) {
                        fixture.executor.executeCallback(
                            isReleased = { false },
                            onFailure = { throw it },
                            // 拒否対象の3 slotは入れず、試験のdrain marker用1 slotは残す。
                            dataSlots = 16 * 1024 - 2,
                        ) {}
                    }
                    deliver(filter, rejected)
                    deliver(filter, late)
                }
                fixture.drain()
                assertEquals(PlaybackPipeline.PlaybackUnavailableReason.VIDEO_CODEC_ERROR, fixture.failures.single().first)
                assertTrue(
                    fixture.failures
                        .single()
                        .second
                        .contains("HEVC_STARTUP_INPUT_LOSS"),
                )
                assertEquals(0, Shadow.extract<NativeMediaEvent>(rejected).blockReads)
                assertEquals(0, Shadow.extract<NativeMediaEvent>(late).blockReads)
                fixture.assertStoppedVideo(decoder, filter, listOf(headers, rejected, late))
                val delegate = ReflectionHelpers.getField<Lazy<CodecHeaderProbe>>(decoder, "configurationProbe\$delegate")
                assertNull(delegate.value.findHevc(ByteBuffer.wrap(byteArrayOf(0, 0, 1, 0x26, 1, 0xbf.toByte(), 0xff.toByte()))))
            }
        }
    }

    @Test
    fun avNonEmptyMaterializationLossInvalidatesConfiguredInputAndHevcStartup() {
        for (kind in PlaybackPipeline.VideoCodecKind.entries) {
            for (rejected in materializationFailures()) {
                assertVideoMaterializationLossStops(kind, configured = true, rejected)
            }
        }
        for (rejected in materializationFailures()) {
            assertVideoMaterializationLossStops(PlaybackPipeline.VideoCodecKind.HEVC, configured = false, rejected)
        }
        for (rejected in materializationFailures()) assertAudioMaterializationLossStops(rejected)
        assertMpeg2ContractRejectionDoesNotRequestInputLossRecovery()
    }

    private fun materializationFailures(): List<MediaEvent> {
        val getterFailure =
            mediaEvent(2L).also {
                Shadow.extract<NativeMediaEvent>(it).onBlockRead = { throw IllegalStateException("injected LinearBlock getter failure") }
            }
        val missing = mediaEvent(2L)
        val unmappable =
            mappedMediaEvent(byteArrayOf(1, 2)).also {
                Shadow
                    .extract<NativeLinearBlock>(requireNotNull(Shadow.extract<NativeMediaEvent>(it).block))
                    .mapFailure = IllegalStateException("injected map failure")
            }
        val outOfBounds =
            mappedMediaEvent(byteArrayOf(1, 2)).also {
                Shadow
                    .extract<NativeLinearBlock>(requireNotNull(Shadow.extract<NativeMediaEvent>(it).block))
                    .data = byteArrayOf(1)
            }
        return listOf(getterFailure, missing, unmappable, outOfBounds)
    }

    private fun assertVideoMaterializationLossStops(
        kind: PlaybackPipeline.VideoCodecKind,
        configured: Boolean,
        rejected: MediaEvent,
    ) {
        Fixture().use { fixture ->
            ShadowMediaCodecList.reset()
            fixture.decoder(videoKind = kind)
            val filter = fixture.avFilter(false, kind)
            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "videoDecoder")
            val headers =
                if (configured) {
                    null
                } else {
                    mappedMediaEvent(hevcHeaders().reduce(ByteArray::plus) + byteArrayOf(0, 0, 1, 0x46, 1, 0x10))
                }
            val empty = mediaEvent(0L)
            if (headers == null) {
                fixture.attachCodec(videoKind = kind)
            } else {
                deliver(filter, headers)
                fixture.drain()
            }
            deliver(filter, empty)
            fixture.drain()
            assertTrue(fixture.failures.isEmpty())
            assertTrue(fixture.unavailable.isEmpty())
            val late = mappedMediaEvent(byteArrayOf(0, 0, 1, 0x26, 1, 0xa0.toByte(), 1))
            deliver(filter, arrayOf(rejected, late))
            fixture.drain()
            val reason =
                if (configured) {
                    PlaybackPipeline.PlaybackUnavailableReason.COMPRESSED_INPUT_LOSS
                } else {
                    PlaybackPipeline.PlaybackUnavailableReason.VIDEO_CODEC_ERROR
                }
            assertEquals(reason, fixture.unavailable.single().reason)
            assertTrue(
                fixture.unavailable
                    .single()
                    .detail
                    .contains("MEDIA_EVENT_MATERIALIZATION_FAILED"),
            )
            val events = listOfNotNull(headers, empty, rejected, late)
            fixture.assertStoppedVideo(decoder, filter, events)
            assertEquals(0, Shadow.extract<NativeMediaEvent>(late).blockReads)
            assertEquals(1, Shadow.extract<NativeMediaEvent>(rejected).blockReads)
            val failedBlock = Shadow.extract<NativeMediaEvent>(rejected).block
            if (failedBlock != null) assertEquals(1, Shadow.extract<NativeLinearBlock>(failedBlock).recycles)
            if (kind == PlaybackPipeline.VideoCodecKind.HEVC) {
                val delegate = ReflectionHelpers.getField<Lazy<CodecHeaderProbe>>(decoder, "configurationProbe\$delegate")
                assertNull(delegate.value.findHevc(ByteBuffer.wrap(byteArrayOf(0, 0, 1, 0x26, 1, 0xbf.toByte(), 0xff.toByte()))))
            }
        }
    }

    private fun assertAudioMaterializationLossStops(rejected: MediaEvent) {
        Fixture().use { fixture ->
            ShadowMediaCodecList.reset()
            fixture.decoder(audio = true)
            fixture.attachCodec(audio = true)
            val filter = fixture.avFilter(true)
            val empty = mediaEvent(0L)
            deliver(filter, empty)
            fixture.drain()
            assertTrue(fixture.unavailable.isEmpty())
            val late = mappedMediaEvent()
            deliver(filter, arrayOf(rejected, late))
            fixture.drain()
            val failure = fixture.unavailable.single()
            assertEquals(PlaybackPipeline.PlaybackUnavailableReason.COMPRESSED_INPUT_LOSS, failure.reason)
            assertEquals(7L, failure.generation)
            assertTrue(failure.detail.contains("MEDIA_EVENT_MATERIALIZATION_FAILED"))
            assertNull(ReflectionHelpers.getField<Any?>(fixture.pipeline, "audioDecoder"))
            assertNull(ReflectionHelpers.getField<Any?>(fixture.pipeline, "audioFilter"))
            assertEquals(1, Shadow.extract<NativeFilter>(filter).closes)
            assertEquals(0, Shadow.extract<NativeMediaEvent>(late).blockReads)
            val stale = mappedMediaEvent()
            deliver(filter, stale)
            fixture.drain()
            assertEquals(0, Shadow.extract<NativeMediaEvent>(stale).blockReads)
            listOf(empty, rejected, late, stale).forEach {
                assertEquals(1, Shadow.extract<NativeMediaEvent>(it).releases)
            }
            assertEquals(1, Shadow.extract<NativeMediaEvent>(rejected).blockReads)
            Shadow.extract<NativeMediaEvent>(rejected).block?.let {
                assertEquals(1, Shadow.extract<NativeLinearBlock>(it).recycles)
            }
        }
    }

    private fun assertMpeg2ContractRejectionDoesNotRequestInputLossRecovery() {
        Fixture().use { fixture ->
            ShadowMediaCodecList.reset()
            val kind = PlaybackPipeline.VideoCodecKind.MPEG2
            fixture.decoder(videoKind = kind)
            fixture.attachCodec(videoKind = kind)
            val filter = fixture.avFilter(false, kind)
            val invalid = mappedMediaEvent(pts90k = -1L)
            val secure = mediaEvent(1L, secure = true)
            deliver(filter, arrayOf(invalid, secure))
            fixture.drain()
            assertEquals(
                listOf(
                    PlaybackPipeline.PlaybackUnavailableReason.INVALID_MEDIA_TIMESTAMP,
                    PlaybackPipeline.PlaybackUnavailableReason.VIDEO_CODEC_ERROR,
                ),
                fixture.unavailable.map { it.reason },
            )
            assertStartupEventReturned(invalid)
            assertEquals(0, Shadow.extract<NativeMediaEvent>(secure).blockReads)
            assertEquals(1, Shadow.extract<NativeMediaEvent>(secure).releases)
        }
    }

    @Test
    fun hevcNonKeyStartupInputDoesNotFillThePendingQueue() {
        Fixture().use { fixture ->
            val kind = PlaybackPipeline.VideoCodecKind.HEVC
            fixture.decoder(videoKind = kind)
            val filter = fixture.avFilter(false, kind)
            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "videoDecoder")
            val headers = mappedMediaEvent(hevcHeaders().reduce(ByteArray::plus) + byteArrayOf(0, 0, 1, 0x46, 1))
            val nonKey = byteArrayOf(0, 0, 1, 0x02, 1, 0xff.toByte(), 0xff.toByte())
            val samples = listOf(headers) + List(40) { mappedMediaEvent(nonKey) }
            samples.forEach {
                deliver(filter, it)
                fixture.drain()
                assertTrue(fixture.pendingEvents(false).isEmpty())
                assertEquals(1, Shadow.extract<NativeMediaEvent>(it).releases)
            }
            assertNull(ReflectionHelpers.getField<MediaCodec?>(decoder, "codec"))
            assertTrue(fixture.failures.isEmpty())
        }
    }

    @Test
    fun hevcSliceConfiguresCodecAndQueuesTheOriginalMediaBlock() {
        val headers = hevcHeaders().reduce(ByteArray::plus)
        // PPS 0を参照するslice先頭だけを用意し、後続payloadの復号成功は主張しない。
        val bytes = byteArrayOf(0, 0, 1, 0x26, 1, 0xa0.toByte(), 1) + ByteArray(64) { 0x55 }
        val packet = mappedMediaEvent(bytes)
        val event = Shadow.extract<NativeMediaEvent>(packet)
        val block = Shadow.extract<NativeLinearBlock>(requireNotNull(event.block))
        Fixture().use { fixture ->
            val kind = PlaybackPipeline.VideoCodecKind.HEVC
            fixture.decoder(videoKind = kind)
            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "videoDecoder")
            val texture = SurfaceTexture(0)
            val surface = Surface(texture)
            fixture.codecTexture = texture
            fixture.codecSurface = surface
            ReflectionHelpers.setField(decoder, "outputSurface", surface)
            registerTestDecoder("maleicacid.test.hevc.incompatible", false, kind, MediaCodecInfo.CodecProfileLevel.HEVCProfileMain10)
            registerTestDecoder("maleicacid.test.hevc.decoder", false, kind)
            val discovered = mutableListOf<PlaybackPipeline.VideoFormatInfo>()
            ReflectionHelpers
                .setField(fixture.pipeline, "onVideoFormatDiscovered", { generation: Long, format: PlaybackPipeline.VideoFormatInfo ->
                    assertEquals(7L, generation)
                    discovered += format
                })
            val filter = fixture.avFilter(false, kind)
            assertHevcRejectsPrecedingEvents(fixture, filter, decoder, headers, bytes)
            deliver(filter, packet)
            fixture.drain()
            assertEquals(emptyList(), fixture.failures)
            val codec = requireNotNull(ReflectionHelpers.getField<MediaCodec?>(decoder, "codec"))
            val configured = codec.inputFormat
            assertEquals("maleicacid.test.hevc.decoder", codec.name)
            assertEquals(MediaCodecInfo.CodecProfileLevel.HEVCProfileMain, configured.getInteger(MediaFormat.KEY_PROFILE))
            assertEquals(kind.mime, configured.getString(MediaFormat.KEY_MIME))
            assertEquals(1920, configured.getInteger(MediaFormat.KEY_WIDTH))
            assertEquals(1080, configured.getInteger(MediaFormat.KEY_HEIGHT))
            assertEquals(ByteBuffer.wrap(headers), configured.getByteBuffer("csd-0"))
            assertEquals(listOf(PlaybackPipeline.VideoFormatInfo(kind.streamType, kind.mime, 1920, 1080)), discovered)
            val native = Shadow.extract<NativeCodec>(codec)
            postCodecCallback(codec, 1, 0, null)
            assertTrue(native.inputQueued.await(5, TimeUnit.SECONDS))
            fixture.drain()
            assertTrue(native.lastInputBlock === event.block)
            assertEquals(bytes.size, native.lastInputSize)
            assertEquals(0, event.releases)
            assertEquals(0, block.recycles)
            returnCodecInputAndAwaitEventRelease(codec, packet)
        }
        assertEquals(1, event.releases)
        assertEquals(1, block.recycles)
    }

    private fun assertHevcRejectsPrecedingEvents(
        fixture: Fixture,
        filter: Filter,
        decoder: Any,
        headers: ByteArray,
        keyEvent: ByteArray,
    ) {
        val nonKey = byteArrayOf(0, 0, 1, 0x02, 1, 0xff.toByte(), 0xff.toByte())
        val firstFalse = byteArrayOf(0, 0, 1, 0x26, 1, 0x3f, 0xff.toByte())
        val preceding =
            listOf(
                mappedMediaEvent(headers + nonKey),
                mappedMediaEvent(firstFalse),
                mappedMediaEvent(nonKey + keyEvent),
                mappedMediaEvent(byteArrayOf(0, 0)),
                mappedMediaEvent(byteArrayOf(1, 0x26, 1, 0xa0.toByte(), 1)),
                // PPS 1を最後に受け取っても、後続のIDRが参照するPPS 0を置き換えない。
                mappedMediaEvent(byteArrayOf(0, 0, 1, 0x44, 1, 0x58) + nonKey),
            )
        preceding.forEach {
            deliver(filter, it)
            fixture.drain()
            assertNull(ReflectionHelpers.getField<MediaCodec?>(decoder, "codec"))
            assertEquals(1, Shadow.extract<NativeMediaEvent>(it).releases)
            assertTrue(fixture.pendingEvents(false).isEmpty())
        }
    }

    @Test(timeout = 60000)
    fun realHevcTsReachesCodecInHalEventOrderAfterKeyPicture() {
        val directory = File(checkNotNull(System.getProperty("realTs.fixtureDirectory")))
        val expected = JSONObject(File(directory, "hevc_expected.json").readText())
        val input = File(directory, expected.getString("fixture"))
        assertEquals(expected.getLong("size_bytes"), input.length())
        assertEquals(expected.getString("sha256"), sha256(input.readBytes()))
        val references = objects(expected.getJSONArray("section_reference"))
        val output = Files.createTempFile("hevc-hal-", ".bin").toFile()
        try {
            val sections = runHal(input, expected, references, output)
            verifySections(sections, references)
            val frames = readHevcFrames(output, expected)
            verifyHevcPlayback(frames, expected.getString("csd_sha256"))
        } finally {
            check(output.delete())
        }
    }

    private class HevcFrame(
        val pts90k: Long,
        val bytes: ByteArray,
    )

    private fun readHevcFrames(
        output: File,
        expected: JSONObject,
    ): List<HevcFrame> =
        DataInputStream(output.inputStream().buffered()).use { stream ->
            check(output.length() in 8..1048576)
            val frames =
                objects(expected.getJSONArray("frames")).mapIndexed { index, frame ->
                    assertEquals(index, stream.readInt())
                    assertEquals(index + 1L, stream.readLong())
                    val pts = stream.readLong()
                    assertEquals(frame.getLong("pts90k"), pts)
                    assertEquals(0, stream.readInt())
                    val length = stream.readInt()
                    assertEquals(frame.getInt("length"), length)
                    val bytes = ByteArray(length)
                    stream.readFully(bytes)
                    assertEquals(frame.getString("sha256"), sha256(bytes))
                    HevcFrame(pts, bytes)
                }
            assertEquals(-1, stream.readInt())
            assertEquals(frames.size, stream.readInt())
            assertEquals(-1, stream.read())
            frames
        }

    private fun verifyHevcPlayback(
        frames: List<HevcFrame>,
        csdSha256: String,
    ) {
        val kind = requireNotNull(PlaybackPipeline.VideoCodecKind.fromStreamType(0x24))
        Fixture().use { fixture ->
            fixture.decoder(videoKind = kind)
            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "videoDecoder")
            val texture = SurfaceTexture(0)
            val surface = Surface(texture)
            fixture.codecTexture = texture
            fixture.codecSurface = surface
            ReflectionHelpers.setField(decoder, "outputSurface", surface)
            registerTestDecoder("maleicacid.test.hevc.real.ts", false, kind)
            val filter = fixture.avFilter(false, kind, TsPid(0x100))
            fixture.executor.callControl(5_000L) {
                ReflectionHelpers
                    .getField<PlaybackPipeline.PtsEpochCoordinator>(fixture.pipeline, "ptsEpochCoordinator")
                    .normalize(PlaybackPipeline.PtsTrack.AUDIO, 0L)
            }
            // 選局を2番目の非key pictureの到着から開始する。
            val nonKey = mappedMediaEvent(frames[1].bytes, frames[1].pts90k)
            deliver(filter, nonKey)
            fixture.drain()
            assertNull(ReflectionHelpers.getField<MediaCodec?>(decoder, "codec"))
            assertEquals(1, Shadow.extract<NativeMediaEvent>(nonKey).releases)
            var codec: MediaCodec? = null
            for (frame in frames.drop(2)) {
                val event = mappedMediaEvent(frame.bytes, frame.pts90k)
                val shadow = Shadow.extract<NativeMediaEvent>(event)
                val block = requireNotNull(shadow.block)
                deliver(filter, event)
                fixture.drain()
                val current = requireNotNull(ReflectionHelpers.getField<MediaCodec?>(decoder, "codec"))
                if (codec == null) {
                    codec = current
                    assertHevcFixtureFormat(current.inputFormat, kind, csdSha256)
                    postCodecCallback(current, 1, 0, null)
                    assertTrue(Shadow.extract<NativeCodec>(current).inputQueued.await(5, TimeUnit.SECONDS))
                    fixture.drain()
                }
                assertTrue(codec === current)
                val native = Shadow.extract<NativeCodec>(current)
                assertTrue(native.lastInputBlock === block)
                assertEquals(0, native.lastInputOffset)
                assertEquals(frame.bytes.size, native.lastInputSize)
                assertEquals(((1L shl 32) + frame.pts90k) * 1_000_000L / 90_000L, native.lastInputPtsUs)
                assertEquals(0, shadow.releases)
                returnCodecInputAndAwaitEventRelease(current, event)
                fixture.drain()
                assertEquals(1, shadow.releases)
                assertEquals(1, Shadow.extract<NativeLinearBlock>(block).recycles)
            }
            assertTrue(fixture.failures.isEmpty())
        }
    }

    private fun assertHevcFixtureFormat(
        format: MediaFormat,
        kind: PlaybackPipeline.VideoCodecKind,
        csdSha256: String,
    ) {
        assertEquals(kind.mime, format.getString(MediaFormat.KEY_MIME))
        assertEquals(1920, format.getInteger(MediaFormat.KEY_WIDTH))
        assertEquals(1080, format.getInteger(MediaFormat.KEY_HEIGHT))
        assertEquals(MediaCodecInfo.CodecProfileLevel.HEVCProfileMain, format.getInteger(MediaFormat.KEY_PROFILE))
        assertEquals(MediaCodecInfo.CodecProfileLevel.HEVCMainTierLevel41, format.getInteger(MediaFormat.KEY_LEVEL))
        val csd = requireNotNull(format.getByteBuffer("csd-0")).duplicate()
        val csdBytes = ByteArray(csd.remaining()).also { csd.get(it) }
        assertEquals(csdSha256, sha256(csdBytes))
    }

    private fun hevcHeaders(): List<ByteArray> =
        RuntimeEnvironment.getApplication().assets.open("hevc_1080p_headers.hex").bufferedReader().use { reader ->
            reader.readLines().filter { it.isNotBlank() }.map { line ->
                line.chunked(2).map { it.toInt(16).toByte() }.toByteArray()
            }
        }

    @Test
    fun callbackBatchBeyondTheSharedLimitIsNotAcceptedByClampingItsCharge() {
        Fixture().use { fixture ->
            val filter = fixture.avFilter(false)
            val mib = 1024L * 1024
            val oversizedLengths = listOf(listOf(16 * mib + 1), listOf(17 * mib), listOf(12 * mib, 12 * mib), listOf(Long.MAX_VALUE, mib))
            for (lengths in oversizedLengths) {
                val oversized = lengths.map(::mediaEvent).toTypedArray()
                fixture.whileOwnerBlocked { deliver(filter, oversized) }
                fixture.drain()
                oversized.forEach { event ->
                    assertEquals(0, Shadow.extract<NativeMediaEvent>(event).blockReads)
                    assertEquals(1, Shadow.extract<NativeMediaEvent>(event).releases)
                }
            }
        }
    }

    @Test
    fun progressCallbackRunsWhileFilterDataBudgetIsFull() {
        Fixture().use { fixture ->
            val video = fixture.avFilter(false)
            val progress = CountDownLatch(1)
            val samples = listOf(4_194_304L, 4_194_304L, 4_194_304L, 4_186_112L).map(::mediaEvent)
            val releasedSamples = CountDownLatch(samples.size)
            samples.forEach { Shadow.extract<NativeMediaEvent>(it).onRelease = { releasedSamples.countDown() } }
            // 共有16,384 slotをAVC単一sample上限内の入力だけで満たす。
            fixture.whileOwnerBlocked {
                samples.forEach { deliver(video, it) }
                fixture.invoke("enqueuePlaybackAction", { progress.countDown() })
                assertFalse(fixture.released())
            }
            assertTrue(progress.await(5, TimeUnit.SECONDS))
            assertTrue(releasedSamples.await(5, TimeUnit.SECONDS))
            // 最後のdata taskのfinallyでpermitを返してからdrain用dataを受理させる。
            fixture.executor.callControl(5_000L) { Unit }
            fixture.drain()
            samples.forEach {
                val native = Shadow.extract<NativeMediaEvent>(it)
                assertEquals(1, native.blockReads)
                assertEquals(1, native.releases)
            }
            assertFalse(fixture.released())
        }
    }

    @Test
    fun transientVideoAdmissionLossRecoversAndPersistentLossUsesExistingDeadline() {
        Fixture().use { fixture ->
            fixture.decoder()
            val video = fixture.avFilter(false)
            val first = fixture.capacityLoss(video)
            assertTrue(fixture.failures.isEmpty())
            assertFalse(fixture.released())
            assertEquals(1, Shadow.extract<NativeMediaEvent>(first).releases)
            // 再開後の本番RestartEventは既存decoderの入力停滞を解除する。
            deliver(video, restartEvent())
            fixture.drain()
            ShadowSystemClock.advanceBy(Duration.ofSeconds(6))
            val recovered = mediaEvent(1L)
            deliver(video, recovered)
            fixture.drain()
            assertEquals(1, Shadow.extract<NativeMediaEvent>(recovered).blockReads)
            assertTrue(fixture.failures.isEmpty())
            val second = fixture.capacityLoss(video)
            assertTrue(fixture.failures.isEmpty())
            ShadowSystemClock.advanceBy(Duration.ofSeconds(6))
            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "videoDecoder")
            val accepted = mappedMediaEvent()
            val rejected = mappedMediaEvent()
            fixture.whileOwnerBlocked {
                deliver(video, accepted)
                // 次のcallbackに必要な3枠は残さず、試験のdrain marker用1枠だけを残す。
                fixture.executor.executeCallback(
                    isReleased = { false },
                    onFailure = { throw it },
                    dataSlots = 16 * 1024 - 4,
                ) {}
                deliver(video, rejected)
            }
            fixture.executor.callControl(5_000L) { Unit }
            fixture.drain()
            assertEquals(1, fixture.failures.size)
            assertEquals(PlaybackPipeline.PlaybackUnavailableReason.VIDEO_CODEC_ERROR, fixture.failures.single().first)
            assertTrue(
                fixture.failures
                    .single()
                    .second
                    .contains("OWNER_INPUT_FULL"),
            )
            assertFalse(fixture.released())
            fixture.assertStoppedVideo(decoder, video, listOf(accepted, rejected))
            for (event in listOf(first, second)) {
                assertEquals(1, Shadow.extract<NativeMediaEvent>(event).releases)
            }
        }
    }

    @Test
    fun codecInputAvailabilityInsideAFilterBatchPreventsArtificialFortyEightSampleOverflow() {
        Fixture().use { fixture ->
            fixture.decoder(videoKind = PlaybackPipeline.VideoCodecKind.MPEG2)
            val codec = fixture.attachCodec(videoKind = PlaybackPipeline.VideoCodecKind.MPEG2)
            val filter = fixture.avFilter(false)
            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "videoDecoder")
            val samples = List(49) { mappedMediaEvent() }
            Shadow.extract<NativeMediaEvent>(samples.first()).onBlockRead = {
                // Codecの公開callbackをAndroid標準の非同期配送で発火する。
                // ownerが次eventの予算判定に入る前に、index到着を確認する。
                postCodecCallback(codec, 1, 0, null)
                val inbox =
                    ReflectionHelpers.getField<java.util.concurrent.ConcurrentLinkedQueue<*>>(
                        decoder,
                        "inboundCodecInputIndexes",
                    )
                val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(2)
                while (inbox.isEmpty() && System.nanoTime() < deadline) Thread.yield()
                assertTrue(inbox.isNotEmpty(), "コーデック入力コールバックが到着している必要があります")
            }
            samples[1].let { second ->
                Shadow.extract<NativeMediaEvent>(second).onBlockRead = {
                    // 投入中1件も予算に含むため、模擬native完了を次のsample受付前に確定する。
                    val completed = CountDownLatch(1)
                    ReflectionHelpers
                        .getField<android.os.Handler>(fixture.pipeline, "videoInputHandler")
                        .post { completed.countDown() }
                    assertTrue(completed.await(5, TimeUnit.SECONDS))
                }
            }
            deliver(filter, samples.toTypedArray())
            fixture.drain()
            assertEquals(0L, fixture.progress().count(PlaybackDataPathProgress.Stage.INPUT_REJECTED, false))
            assertEquals(48, fixture.pendingEvents(false).size)
            assertEquals(7L, fixture.pipeline.currentPlaybackGenerationForTest())
            assertTrue(fixture.unavailable.isEmpty())
            assertTrue(fixture.failures.isEmpty())
            assertEquals(0, Shadow.extract<NativeFilter>(filter).closes)
            fixture.pipeline.stop()
            samples.forEach { assertEquals(1, Shadow.extract<NativeMediaEvent>(it).releases) }
        }
    }

    @Test
    fun configuredVideoUsesOtherReturnedIndexesBeforeOwnerAcknowledgesFirstInput() {
        Fixture().use { fixture ->
            fixture.decoder(videoKind = PlaybackPipeline.VideoCodecKind.MPEG2)
            val codec = fixture.attachCodec(videoKind = PlaybackPipeline.VideoCodecKind.MPEG2)
            val filter = fixture.avFilter(false, videoKind = PlaybackPipeline.VideoCodecKind.MPEG2)
            val native = Shadow.extract<NativeCodec>(codec)
            val events = List(48) { mappedMediaEvent(pts90k = (it + 1L) * 90L) }
            val queuedPts = mutableListOf<Long>()
            val queuedBlocks = mutableListOf<MediaCodec.LinearBlock?>()
            val entered = CountDownLatch(1)
            val resume = CountDownLatch(1)
            native.onInputQueue = {
                queuedPts += native.lastInputPtsUs
                queuedBlocks += native.lastInputBlock
                if (queuedPts.size == 1) {
                    entered.countDown()
                    check(resume.await(15, TimeUnit.SECONDS))
                }
            }
            try {
                deliver(filter, events.toTypedArray())
                fixture.drain()
                postCodecCallback(codec, 1, 0, null)
                assertTrue(entered.await(5, TimeUnit.SECONDS))
                // 0は借用中、1と2は同一Codecから貸し出された別の入力index。
                postCodecCallback(codec, 1, 0, null)
                reserveOtherVideoIndexes(fixture, codec)
                fixture.executor.callControl(5_000L) {
                    assertEquals(3, reservedVideoInputs(fixture))
                    assertEquals(45, fixture.pendingEvents(false).size)
                    assertEquals(0, Shadow.extract<NativeMediaEvent>(events.first()).releases)
                    // ownerが完了結果を消費できない間にも、3件を元の順序で投入する。
                    resume.countDown()
                    awaitHandler(ReflectionHelpers.getField(fixture.pipeline, "videoInputHandler"))
                    // PTS epochの初回基準は2^32 tick。元の90 tick間隔を維持していること。
                    val expectedPts = List(3) { ((1L shl 32) + it * 90L) * 1_000_000L / 90_000L }
                    assertEquals(expectedPts, queuedPts)
                    events.take(3).zip(queuedBlocks).forEach { (event, block) ->
                        assertTrue(Shadow.extract<NativeMediaEvent>(event).block === block)
                    }
                    assertEquals(0, Shadow.extract<NativeMediaEvent>(events.first()).releases)
                }
                fixture.drain()
                assertEquals(1, Shadow.extract<NativeMediaEvent>(events.first()).releases)
                val next = List(3) { mappedMediaEvent() }
                deliver(filter, next.toTypedArray())
                fixture.drain()
                assertEquals(0L, fixture.progress().count(PlaybackDataPathProgress.Stage.INPUT_REJECTED, false))
                assertTrue(fixture.failures.isEmpty())
                fixture.pipeline.stop()
                (events + next).forEach { assertEquals(1, Shadow.extract<NativeMediaEvent>(it).releases) }
            } finally {
                resume.countDown()
            }
        }
    }

    @Test
    fun failedFirstVideoInputCancelsAllAlreadyReservedInputsBeforeOwnerAcknowledgment() {
        Fixture().use { fixture ->
            fixture.decoder()
            val codec = fixture.attachCodec()
            val events = List(3) { mappedMediaEvent() }
            val entered = CountDownLatch(1)
            val resume = CountDownLatch(1)
            var calls = 0
            Shadow.extract<NativeCodec>(codec).onInputQueue = {
                calls++
                entered.countDown()
                check(resume.await(15, TimeUnit.SECONDS))
                error("模擬native入力失敗")
            }
            try {
                deliver(fixture.avFilter(false), events.toTypedArray())
                fixture.drain()
                postCodecCallback(codec, 1, 0, null)
                assertTrue(entered.await(5, TimeUnit.SECONDS))
                reserveOtherVideoIndexes(fixture, codec)
                fixture.executor.callControl(5_000L) {
                    assertEquals(3, reservedVideoInputs(fixture))
                    resume.countDown()
                    awaitHandler(ReflectionHelpers.getField(fixture.pipeline, "videoInputHandler"))
                    assertEquals(1, calls)
                }
                fixture.drain()
                assertEquals(1, calls)
                assertEquals(listOf(PlaybackPipeline.PlaybackUnavailableReason.VIDEO_CODEC_ERROR), fixture.unavailable.map { it.reason })
                events.forEach { assertEquals(1, Shadow.extract<NativeMediaEvent>(it).releases) }
            } finally {
                resume.countDown()
            }
        }
    }

    @Test
    fun reservedVideoInputsRemainChargedAgainstBothPendingBudgets() {
        checkReservationBudget(sampleLimit = true)
        checkReservationBudget(sampleLimit = false)
    }

    private fun checkReservationBudget(sampleLimit: Boolean) {
        Fixture().use { fixture ->
            fixture.decoder()
            val codec = fixture.attachCodec()
            fixture.withVideoInputWaiting(codec) { resume ->
                val filter = ReflectionHelpers.getField<Filter>(fixture.pipeline, "videoFilter")
                val events = List(2) { mappedMediaEvent() }
                deliver(filter, events.toTypedArray())
                reserveOtherVideoIndexes(fixture, codec)
                fixture.executor.callControl(5_000L) {
                    assertEquals(3, reservedVideoInputs(fixture))
                    val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "videoDecoder")
                    val budget = ReflectionHelpers.getField<Any>(decoder, "budget")
                    val pending = ReflectionHelpers.getField<Any>(budget, "pending")
                    if (sampleLimit) {
                        ReflectionHelpers.setField(pending, "maxSamples", 3)
                    } else {
                        ReflectionHelpers.setField(pending, "maxBytes", 3L)
                    }
                }
                val rejected = mappedMediaEvent()
                val received = CountDownLatch(1)
                Shadow.extract<NativeMediaEvent>(rejected).onRelease = {
                    // 診断は解放の前に作られ、終了処理はnativeの終了を待てる。
                    resume.countDown()
                    received.countDown()
                }
                deliver(filter, rejected)
                assertTrue(received.await(5, TimeUnit.SECONDS))
                fixture.drain()
                val detail = ShadowLog.getLogsForTag(LogTags.TIS).last { it.msg.startsWith("PLAYBACK_INPUT_LOSS ") }.msg
                assertTrue(detail.contains("submittingSamples=3 submittingBytes=3"))
                assertTrue(detail.contains("sampleLimitExceeded=$sampleLimit"))
                assertTrue(detail.contains("byteLimitExceeded=${!sampleLimit}"))
                assertEquals(1, Shadow.extract<NativeMediaEvent>(rejected).releases)
                events.forEach { assertEquals(1, Shadow.extract<NativeMediaEvent>(it).releases) }
            }
        }
    }

    @Test
    fun videoBeforeMediaSyncStartStillReservesOneInputAtATime() {
        Fixture().use { fixture ->
            fixture.decoder()
            val codec = fixture.attachCodec()
            ReflectionHelpers.setField(fixture.pipeline, "mediaSyncStarted", false)
            val filter = fixture.avFilter(false)
            val native = Shadow.extract<NativeCodec>(codec)
            val events = List(3) { mappedMediaEvent() }
            val entered = CountDownLatch(1)
            val resume = CountDownLatch(1)
            var calls = 0
            native.onInputQueue = {
                calls++
                entered.countDown()
                check(resume.await(15, TimeUnit.SECONDS))
            }
            try {
                deliver(filter, events.toTypedArray())
                fixture.drain()
                postCodecCallback(codec, 1, 0, null)
                assertTrue(entered.await(5, TimeUnit.SECONDS))
                reserveOtherVideoIndexes(fixture, codec)
                fixture.executor.callControl(5_000L) {
                    assertEquals(1, reservedVideoInputs(fixture))
                    resume.countDown()
                    awaitHandler(ReflectionHelpers.getField(fixture.pipeline, "videoInputHandler"))
                    assertEquals(1, calls)
                }
                fixture.drain()
                assertEquals(3, calls)
                fixture.pipeline.stop()
                events.forEach { assertEquals(1, Shadow.extract<NativeMediaEvent>(it).releases) }
            } finally {
                resume.countDown()
            }
        }
    }

    private fun reserveOtherVideoIndexes(
        fixture: Fixture,
        codec: MediaCodec,
    ) {
        postCodecCallback(codec, 1, 1, null)
        postCodecCallback(codec, 1, 2, null)
        awaitHandler(ReflectionHelpers.getField(fixture.pipeline, "codecCallbackHandler"))
        val inputDelivered = CountDownLatch(1)
        fixture.executor.executeData { inputDelivered.countDown() }
        assertTrue(inputDelivered.await(5, TimeUnit.SECONDS))
    }

    private fun reservedVideoInputs(fixture: Fixture): Int {
        val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "videoDecoder")
        return ReflectionHelpers.getField<java.util.ArrayDeque<Any>>(decoder, "inputSubmissions").size
    }

    @Test
    fun sustainedMpegVideoInputBeyondThreeSecondsDoesNotTriggerAdmissionRecovery() {
        Fixture().use { fixture ->
            fixture.decoder(videoKind = PlaybackPipeline.VideoCodecKind.MPEG2)
            val codec = fixture.attachCodec(videoKind = PlaybackPipeline.VideoCodecKind.MPEG2)
            val nativeCodec = Shadow.extract<NativeCodec>(codec)
            val outputsReturned = CountDownLatch(120)
            nativeCodec.onOutputRelease = { outputsReturned.countDown() }
            val rendered = ReflectionHelpers.getField<MediaCodec.OnFrameRenderedListener>(codec, "mOnFrameRenderedListener")
            val video = fixture.avFilter(false)
            val samples = mutableListOf<MediaEvent>()
            // 約4秒間、29.97 fps相当のPTSで入力する。Codecからinput indexが戻る限り
            // 累積PTSの幅そのものを過負荷扱いしないことをproduction経路で固定する。
            repeat(120) { frame ->
                val event =
                    mediaEvent(1L, 90_000L + frame * 3_003L).also {
                        Shadow.extract<NativeMediaEvent>(it).block =
                            ReflectionHelpers.callConstructor(MediaCodec.LinearBlock::class.java)
                    }
                val previous = samples.lastOrNull()
                val released = CountDownLatch(1)
                previous?.let { Shadow.extract<NativeMediaEvent>(it).onRelease = { released.countDown() } }
                samples += event
                deliver(video, event)
                fixture.drain()
                postCodecCallback(codec, 1, 0, null)
                if (previous == null) {
                    assertTrue(nativeCodec.inputQueued.await(5, TimeUnit.SECONDS))
                } else {
                    assertTrue(released.await(5, TimeUnit.SECONDS), "旧入力が返却される必要があります")
                }
                fixture.drain()
                // Android側callbackによる出力・描画進捗も同じdecoder generationで120件継続させる。
                val ptsUs = frame * 33_367L
                postCodecCallback(codec, 2, frame % 4, MediaCodec.BufferInfo().apply { set(0, 1, ptsUs, 0) })
                rendered.onFrameRendered(codec, ptsUs, System.nanoTime())
            }
            assertTrue(outputsReturned.await(5, TimeUnit.SECONDS), "模擬コーデックが映像出力を120件返却する必要があります")
            returnCodecInputAndAwaitEventRelease(codec, samples.last())
            fixture.drain()
            assertEquals(120L, fixture.progress().count(PlaybackDataPathProgress.Stage.CODEC_INPUT, false))
            assertEquals(120L, fixture.progress().count(PlaybackDataPathProgress.Stage.CODEC_OUTPUT, false))
            assertEquals(120L, fixture.progress().count(PlaybackDataPathProgress.Stage.FRAME_RENDERED, false))
            assertEquals(121L, fixture.progress().count(PlaybackDataPathProgress.Stage.CODEC_INPUT_AVAILABLE, false))
            assertEquals(120L, fixture.progress().count(PlaybackDataPathProgress.Stage.CODEC_INPUT_RETURNED, false))
            assertEquals(0L, fixture.progress().count(PlaybackDataPathProgress.Stage.INPUT_REJECTED, false))
            assertEquals(7L, fixture.pipeline.currentPlaybackGenerationForTest())
            assertTrue(fixture.failures.isEmpty())
            assertTrue(fixture.unavailable.isEmpty())
            assertEquals(0, Shadow.extract<NativeFilter>(video).closes)
            samples.forEach { assertEquals(1, Shadow.extract<NativeMediaEvent>(it).releases) }
        }
    }

    @Test
    fun sparseAudioPtsBeyondThreeSecondsDoesNotRejectBoundedCodecInput() {
        Fixture().use { fixture ->
            fixture.decoder(audio = true)
            fixture.attachCodec(audio = true)
            val filter = fixture.avFilter(true)
            // MediaEventは8件・8byteだけ。PTSの離隔は処理遅延や確保メモリ量ではない。
            val samples =
                List(8) { index ->
                    mediaEvent(1L, 90_000L + index * 45_000L).also { event ->
                        Shadow.extract<NativeMediaEvent>(event).block =
                            ReflectionHelpers.callConstructor(MediaCodec.LinearBlock::class.java)
                    }
                }
            samples.forEach { event ->
                deliver(filter, event)
                fixture.drain()
            }
            assertEquals(8, fixture.pendingEvents(true).size)
            assertEquals(0L, fixture.progress().count(PlaybackDataPathProgress.Stage.INPUT_REJECTED, true))
            assertEquals(7L, fixture.pipeline.currentPlaybackGenerationForTest())
            assertTrue(fixture.unavailable.isEmpty())
            assertTrue(fixture.failures.isEmpty())
            assertEquals(0, Shadow.extract<NativeFilter>(filter).closes)
            // 停止処理では受付済みeventを重複解放せずすべて返す。
            fixture.pipeline.stop()
            samples.forEach { assertEquals(1, Shadow.extract<NativeMediaEvent>(it).releases) }
        }
    }

    @Test
    fun mpeg2HeaderProbeAdvancesBeyondTheFirst256KiB() {
        Fixture().use { fixture ->
            fixture.decoder(videoKind = PlaybackPipeline.VideoCodecKind.MPEG2)
            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "videoDecoder")
            val type = PlaybackPipeline::class.java.declaredClasses.single { it.simpleName == "MediaSample" }
            val constructor = type.declaredConstructors.single { it.parameterCount == 6 }.apply { isAccessible = true }
            val probe =
                decoder.javaClass.superclass
                    .getDeclaredMethod("probeHeader", type)
                    .apply { isAccessible = true }
            repeat(7) { chunk ->
                val bytes = ByteArray(64 * 1024)
                if (chunk == 6) {
                    bytes[10] = 0
                    bytes[11] = 0
                    bytes[12] = 1
                    bytes[13] = 0xb3.toByte()
                    bytes[14] = 0x5a
                    bytes[15] = 0x04
                    bytes[16] = 0x38
                    bytes[17] = 0x30
                }
                val event = mediaEvent(bytes.size.toLong())
                val block = ReflectionHelpers.callConstructor(MediaCodec.LinearBlock::class.java)
                Shadow.extract<NativeLinearBlock>(block).data = bytes
                val sample = constructor.newInstance(event, block, 0, bytes.size, 0L, false)
                val result = probe.invoke(decoder, sample)
                val format = result?.let { ReflectionHelpers.getField<MediaFormat>(it, "format") }
                if (chunk < 6) {
                    assertEquals(null, format)
                } else {
                    assertEquals(1440, requireNotNull(format).getInteger(MediaFormat.KEY_WIDTH))
                    assertEquals(1080, format.getInteger(MediaFormat.KEY_HEIGHT))
                }
            }
        }
    }

    @Test
    @Config(shadows = [AvailableDecoder::class])
    fun mpeg2StartupOffersTheTwentyFifthEventWithItsOriginalRange() {
        val kind = PlaybackPipeline.VideoCodecKind.MPEG2
        registerTestDecoder(kind.mime, false, kind)
        Fixture().use { fixture ->
            fixture.decoder(videoKind = kind)
            val filter = fixture.avFilter(false, videoKind = kind)
            val old = List(24) { mappedMediaEvent(byteArrayOf(0, 0, 1, 0, 0, 0x10)) }
            old.forEach { deliver(filter, it) }
            fixture.drain()
            assertEquals(old, fixture.pendingEvents(false))
            val headerAndPicture =
                byteArrayOf(0, 0, 1, 0xb3.toByte(), 0x5a, 4, 0x38, 0x30, 0, 0, 1, 0, 0, 0x0f)
            val offset = 16
            val first = mappedMediaEvent(headerAndPicture, 90_000L, offset)
            assertEquals(offset.toLong(), first.offset)
            assertEquals(headerAndPicture.size.toLong(), first.dataLength)
            deliver(filter, first)
            fixture.drain()
            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "videoDecoder")
            val codec = ReflectionHelpers.getField<MediaCodec>(decoder, "codec")
            val native = Shadow.extract<NativeCodec>(codec)
            assertEquals(listOf(first), fixture.pendingEvents(false))
            old.forEach(::assertStartupEventReturned)
            postCodecCallback(codec, 1, 0, null)
            assertTrue(native.inputQueued.await(5, TimeUnit.SECONDS))
            fixture.drain()
            assertTrue(native.lastInputBlock === Shadow.extract<NativeMediaEvent>(first).block)
            assertEquals(offset, native.lastInputOffset)
            assertEquals(headerAndPicture.size, native.lastInputSize)
            assertEquals(24L, fixture.progress().count(PlaybackDataPathProgress.Stage.INPUT_REJECTED, false))
            assertTrue(fixture.unavailable.isEmpty())
            returnCodecInputAndAwaitEventRelease(codec, first)
            fixture.drain()
            assertStartupEventReturned(first)
        }
    }

    @Test
    @Config(shadows = [AvailableDecoder::class])
    fun mpeg2ConfigurationDiscardsOnlyWholeSamplesBeforeTheHeader() {
        val kind = PlaybackPipeline.VideoCodecKind.MPEG2
        registerTestDecoder(kind.mime, false, kind)
        val bytes = byteArrayOf(0, 0, 1, 0xb3.toByte(), 0x5a, 4, 0x38, 0x30)
        val fragments =
            (1 until bytes.size).map { split ->
                listOf(bytes.copyOfRange(0, split), bytes.copyOfRange(split, bytes.size))
            } + listOf(listOf(bytes), bytes.map { byteArrayOf(it) })
        fragments.forEach { chunks ->
            verifyMpeg2HeaderInput(chunks, kind)
        }
    }

    private fun verifyMpeg2HeaderInput(
        chunks: List<ByteArray>,
        kind: PlaybackPipeline.VideoCodecKind,
    ) {
        Fixture().use { fixture ->
            fixture.decoder(videoKind = kind)
            fixture.executor.callControl(5_000L) {
                ReflectionHelpers
                    .getField<PlaybackPipeline.PtsEpochCoordinator>(fixture.pipeline, "ptsEpochCoordinator")
                    .normalize(PlaybackPipeline.PtsTrack.AUDIO, 0L)
            }
            val filter = fixture.avFilter(false, videoKind = kind)
            val old = List(3) { mappedMediaEvent(byteArrayOf(0, 0, 1, 0, 0x55), (it + 1L) * 90_000L) }
            val header =
                chunks.mapIndexed { index, chunk ->
                    val prefix = if (index == 0) byteArrayOf(0x55, 0x55) else byteArrayOf()
                    val suffix = if (index == chunks.lastIndex) byteArrayOf(0, 0, 1, 0, 0, 0x0f) else byteArrayOf()
                    mappedMediaEvent(prefix + chunk + suffix, (index + 4L) * 90_000L, offset = index + 1)
                }
            (old + header.dropLast(1)).forEach { deliver(filter, it) }
            fixture.drain()
            assertEquals(old + header.dropLast(1), fixture.pendingEvents(false))
            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "videoDecoder")
            assertEquals(null, ReflectionHelpers.getField<Any?>(decoder, "codec"))
            deliver(filter, header.last())
            fixture.drain()
            assertEquals(header, fixture.pendingEvents(false))
            old.forEach(::assertStartupEventReturned)
            val following = mappedMediaEvent(byteArrayOf(0, 0, 1, 0, 0x55), (header.size + 4L) * 90_000L, offset = 12)
            deliver(filter, following)
            fixture.drain()
            val codec = ReflectionHelpers.getField<MediaCodec>(decoder, "codec")
            val native = Shadow.extract<NativeCodec>(codec)
            (header + following).forEachIndexed { index, event ->
                val submitted = CountDownLatch(1)
                native.onInputQueue = { submitted.countDown() }
                postCodecCallback(codec, 1, index, null)
                assertTrue(submitted.await(5, TimeUnit.SECONDS))
                fixture.drain()
                assertTrue(native.lastInputBlock === Shadow.extract<NativeMediaEvent>(event).block)
                assertEquals(event.offset.toInt(), native.lastInputOffset)
                assertEquals(event.dataLength.toInt(), native.lastInputSize)
                assertEquals(((1L shl 32) + event.pts) * 1_000_000L / 90_000L, native.lastInputPtsUs)
                assertEquals(0, Shadow.extract<NativeMediaEvent>(event).releases)
            }
            assertEquals(old.size.toLong(), fixture.progress().count(PlaybackDataPathProgress.Stage.INPUT_REJECTED, false))
            assertTrue(fixture.unavailable.isEmpty())
            fixture.pipeline.stop()
            (old + header + following).forEach(::assertStartupEventReturned)
        }
    }

    @Test
    fun mpeg2StartupRestartsAfterRealDiscontinuityWithoutExtendingDeadline() {
        Fixture().use { fixture ->
            val kind = PlaybackPipeline.VideoCodecKind.MPEG2
            fixture.decoder(videoKind = kind)
            val filter = fixture.avFilter(false, videoKind = kind)
            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "videoDecoder")
            val arm =
                decoder.javaClass.superclass
                    .getDeclaredMethod("armStartupDeadline")
                    .apply { isAccessible = true }
            fixture.executor.callControl(5_000L) { arm.invoke(decoder) }
            val first = List(23) { mappedMediaEvent(byteArrayOf(0x55)) } + mappedMediaEvent(byteArrayOf(0, 0, 1, 0xb3.toByte()))
            val second = listOf(mappedMediaEvent(byteArrayOf(0x5a, 4, 0x38, 0x30))) + List(23) { mappedMediaEvent(byteArrayOf(0x55)) }
            val third = List(24) { mappedMediaEvent(byteArrayOf(0x55)) }
            val fourth = mappedMediaEvent()
            first.forEach { deliver(filter, it) }
            fixture.drain()
            Shadows.shadowOf(Looper.getMainLooper()).idleFor(1, TimeUnit.SECONDS)
            deliver(filter, restartEvent())
            fixture.drain()
            first.forEach(::assertStartupEventReturned)
            second.forEach { deliver(filter, it) }
            fixture.drain()
            assertEquals(second, fixture.pendingEvents(false))
            assertEquals(null, ReflectionHelpers.getField<Any?>(decoder, "codec"))
            Shadows.shadowOf(Looper.getMainLooper()).idleFor(1, TimeUnit.SECONDS)
            third.forEach { deliver(filter, it) }
            fixture.drain()
            assertEquals(third, fixture.pendingEvents(false))
            second.forEach(::assertStartupEventReturned)
            Shadows.shadowOf(Looper.getMainLooper()).idleFor(1, TimeUnit.SECONDS)
            deliver(filter, fourth)
            fixture.drain()
            assertEquals(listOf(fourth), fixture.pendingEvents(false))
            third.forEach(::assertStartupEventReturned)
            assertEquals(48L, fixture.progress().count(PlaybackDataPathProgress.Stage.INPUT_REJECTED, false))
            Shadows.shadowOf(Looper.getMainLooper()).idleFor(1, TimeUnit.SECONDS)
            fixture.drain()
            assertTrue(fixture.unavailable.any { it.reason == PlaybackPipeline.PlaybackUnavailableReason.CODEC_CONFIG_TIMEOUT })
            assertStartupEventReturned(fourth)
        }
    }

    @Test
    @Config(shadows = [AvailableDecoder::class])
    fun mpeg2WindowOverflowKeepsTheOriginalContiguousHeaderSamples() {
        val kind = PlaybackPipeline.VideoCodecKind.MPEG2
        registerTestDecoder(kind.mime, false, kind)
        for (byteBudget in listOf(false, true)) {
            Fixture().use { fixture ->
                fixture.decoder(videoKind = kind)
                val filter = fixture.avFilter(false, videoKind = kind)
                val old =
                    if (byteBudget) {
                        List(3) { mappedMediaEvent(ByteArray(6 * 1024 * 1024) { 0x55 }) } +
                            mappedMediaEvent(ByteArray(6 * 1024 * 1024 - 4) { 0x55 })
                    } else {
                        List(22) { mappedMediaEvent(byteArrayOf(0x55)) }
                    }
                val header =
                    listOf(
                        mappedMediaEvent(byteArrayOf(0, 0)),
                        mappedMediaEvent(byteArrayOf(1, 0xb3.toByte())),
                        mappedMediaEvent(byteArrayOf(0x5a, 4, 0x38, 0x30, 0, 0, 1, 0, 0, 0x0f)),
                    )
                (old + header.dropLast(1)).forEach {
                    deliver(filter, it)
                    fixture.drain()
                }
                assertEquals(old + header.dropLast(1), fixture.pendingEvents(false))
                val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "videoDecoder")
                assertEquals(null, ReflectionHelpers.getField<Any?>(decoder, "codec"))
                deliver(filter, header.last())
                fixture.drain()
                assertEquals(header, fixture.pendingEvents(false))
                old.forEach(::assertStartupEventReturned)
                val codec = ReflectionHelpers.getField<MediaCodec>(decoder, "codec")
                val native = Shadow.extract<NativeCodec>(codec)
                header.forEachIndexed { index, event ->
                    val submitted = CountDownLatch(1)
                    native.onInputQueue = { submitted.countDown() }
                    postCodecCallback(codec, 1, index, null)
                    assertTrue(submitted.await(5, TimeUnit.SECONDS))
                    fixture.drain()
                    assertTrue(native.lastInputBlock === Shadow.extract<NativeMediaEvent>(event).block)
                    assertEquals(event.offset.toInt(), native.lastInputOffset)
                    assertEquals(event.dataLength.toInt(), native.lastInputSize)
                }
                assertEquals(old.size.toLong(), fixture.progress().count(PlaybackDataPathProgress.Stage.INPUT_REJECTED, false))
                fixture.pipeline.stop()
                header.forEach(::assertStartupEventReturned)
            }
        }
    }

    @Test
    @Config(shadows = [AvailableDecoder::class])
    fun mpeg2StartupRejectsAHeaderSpanningMaterializationOrSampleLoss() {
        val kind = PlaybackPipeline.VideoCodecKind.MPEG2
        registerTestDecoder(kind.mime, false, kind)
        for (gap in materializationFailures() + mappedMediaEvent(ByteArray(6 * 1024 * 1024 + 1) { 0x55 })) {
            Fixture().use { fixture ->
                fixture.decoder(videoKind = kind)
                val filter = fixture.avFilter(false, videoKind = kind)
                val prefix = mappedMediaEvent(byteArrayOf(0, 0, 1, 0xb3.toByte()))
                val suffix = mappedMediaEvent(byteArrayOf(0x5a, 4, 0x38, 0x30))
                deliver(filter, prefix)
                fixture.drain()
                deliver(filter, gap)
                fixture.drain()
                assertStartupEventReturned(prefix)
                assertEquals(1, Shadow.extract<NativeMediaEvent>(gap).releases)
                assertTrue(fixture.unavailable.isEmpty())
                assertEquals(7L, fixture.pipeline.currentPlaybackGenerationForTest())
                deliver(filter, suffix)
                fixture.drain()
                val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "videoDecoder")
                assertEquals(null, ReflectionHelpers.getField<Any?>(decoder, "codec"))
                assertEquals(listOf(suffix), fixture.pendingEvents(false))
                val fresh = mappedMediaEvent(byteArrayOf(0, 0, 1, 0xb3.toByte(), 0x5a, 4, 0x38, 0x30))
                deliver(filter, fresh)
                fixture.drain()
                assertTrue(ReflectionHelpers.getField<Any?>(decoder, "codec") is MediaCodec)
                fixture.pipeline.stop()
                listOf(suffix, fresh).forEach(::assertStartupEventReturned)
            }
        }
    }

    @Test
    @Config(shadows = [AvailableDecoder::class])
    fun mpeg2CallbackLossRetiresOldQueuedInputBeforeResumingHeaderSearch() {
        val kind = PlaybackPipeline.VideoCodecKind.MPEG2
        registerTestDecoder(kind.mime, false, kind)
        Fixture().use { fixture ->
            fixture.decoder(videoKind = kind)
            val filter = fixture.avFilter(false, videoKind = kind)
            val prefix = mappedMediaEvent(byteArrayOf(0, 0, 1, 0xb3.toByte()))
            val queued = mappedMediaEvent(byteArrayOf(0, 0, 1, 0xb3.toByte()))
            val rejected = mappedMediaEvent(byteArrayOf(0x55))
            deliver(filter, prefix)
            fixture.drain()
            fixture.whileOwnerBlocked {
                deliver(filter, queued)
                // 次のcallbackに必要な3枠は残さず、試験のdrain marker用1枠だけを残す。
                fixture.executor.executeCallback(
                    isReleased = { false },
                    onFailure = { throw it },
                    dataSlots = 16 * 1024 - 4,
                ) {}
                deliver(filter, rejected)
            }
            fixture.executor.callControl(5_000L) { Unit }
            fixture.drain()
            assertStartupEventReturned(prefix)
            listOf(queued, rejected).forEach {
                val native = Shadow.extract<NativeMediaEvent>(it)
                assertEquals(1, native.releases)
                assertEquals(0, native.blockReads)
            }
            val suffix = mappedMediaEvent(byteArrayOf(0x5a, 4, 0x38, 0x30))
            deliver(filter, suffix)
            fixture.drain()
            assertEquals(listOf(suffix), fixture.pendingEvents(false))
            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "videoDecoder")
            assertEquals(null, ReflectionHelpers.getField<Any?>(decoder, "codec"))
            val fresh = mappedMediaEvent(byteArrayOf(0, 0, 1, 0xb3.toByte(), 0x5a, 4, 0x38, 0x30))
            deliver(filter, fresh)
            fixture.drain()
            assertTrue(ReflectionHelpers.getField<Any?>(decoder, "codec") is MediaCodec)
            fixture.pipeline.stop()
            listOf(suffix, fresh).forEach(::assertStartupEventReturned)
        }
    }

    @Test
    @Config(shadows = [AvailableDecoder::class])
    fun mpegAudioStartupHeaderMustNotCrossCallbackCapacityLoss() {
        registerTestDecoder(MediaFormat.MIMETYPE_AUDIO_MPEG, true, PlaybackPipeline.VideoCodecKind.MPEG2)
        for (lost in listOf(false, true)) {
            Fixture().use { fixture ->
                fixture.decoder(audio = true)
                val filter = fixture.avFilter(true)
                val prefix = mappedMediaEvent(byteArrayOf(0xff.toByte(), 0xfb.toByte()))
                deliver(filter, prefix)
                fixture.drain()
                val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
                assertEquals(null, ReflectionHelpers.getField<Any?>(decoder, "codec"))
                if (lost) {
                    val queued = mappedMediaEvent(byteArrayOf(0xff.toByte(), 0xfb.toByte()))
                    val rejected = mappedMediaEvent(byteArrayOf(0x55))
                    fixture.whileOwnerBlocked {
                        deliver(filter, queued)
                        // 次のcallbackに必要な3枠は残さず、試験のdrain marker用1枠だけを残す。
                        fixture.executor.executeCallback(
                            isReleased = { false },
                            onFailure = { throw it },
                            dataSlots = 16 * 1024 - 4,
                        ) {}
                        deliver(filter, rejected)
                    }
                    fixture.executor.callControl(5_000L) { Unit }
                    fixture.drain()
                    assertStartupEventReturned(prefix)
                    listOf(queued, rejected).forEach {
                        val native = Shadow.extract<NativeMediaEvent>(it)
                        assertEquals(1, native.releases)
                        assertEquals(0, native.blockReads)
                    }
                }
                val suffix = mappedMediaEvent(byteArrayOf(0x90.toByte(), 0x64))
                deliver(filter, suffix)
                fixture.drain()
                if (lost) {
                    assertEquals(null, ReflectionHelpers.getField<Any?>(decoder, "codec"))
                    assertEquals(listOf(suffix), fixture.pendingEvents(true))
                    val fresh = mappedMediaEvent(byteArrayOf(0xff.toByte(), 0xfb.toByte(), 0x94.toByte(), 0xc4.toByte()))
                    deliver(filter, fresh)
                    fixture.drain()
                    assertTrue(ReflectionHelpers.getField<Any?>(decoder, "codec") is MediaCodec)
                    assertEquals(48_000, ReflectionHelpers.getField<Int>(decoder, "outputSampleRate"))
                    assertEquals(1, ReflectionHelpers.getField<Int>(decoder, "outputChannels"))
                    fixture.pipeline.stop()
                    listOf(suffix, fresh).forEach(::assertStartupEventReturned)
                } else {
                    assertTrue(ReflectionHelpers.getField<Any?>(decoder, "codec") is MediaCodec)
                    assertEquals(44_100, ReflectionHelpers.getField<Int>(decoder, "outputSampleRate"))
                    assertEquals(2, ReflectionHelpers.getField<Int>(decoder, "outputChannels"))
                    fixture.pipeline.stop()
                    listOf(prefix, suffix).forEach(::assertStartupEventReturned)
                }
            }
        }
    }

    @Test
    @Config(shadows = [AvailableDecoder::class])
    fun mpeg2ByteOverflowPreservesASplitHeaderWhollyInsideTheNewWindow() {
        val kind = PlaybackPipeline.VideoCodecKind.MPEG2
        registerTestDecoder(kind.mime, false, kind)
        Fixture().use { fixture ->
            fixture.decoder(videoKind = kind)
            val filter = fixture.avFilter(false, videoKind = kind)
            val old = List(4) { mappedMediaEvent(ByteArray(6 * 1024 * 1024) { 0x55 }) }
            old.forEach {
                deliver(filter, it)
                fixture.drain()
            }
            assertEquals(old, fixture.pendingEvents(false))
            val prefix = mappedMediaEvent(byteArrayOf(0, 0, 1, 0xb3.toByte()))
            val suffix = mappedMediaEvent(byteArrayOf(0x5a, 4, 0x38, 0x30, 0, 0, 1, 0, 0, 0x0f))
            deliver(filter, prefix)
            fixture.drain()
            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "videoDecoder")
            assertEquals(null, ReflectionHelpers.getField<Any?>(decoder, "codec"))
            assertEquals(listOf(prefix), fixture.pendingEvents(false))
            deliver(filter, suffix)
            fixture.drain()
            assertEquals(listOf(prefix, suffix), fixture.pendingEvents(false))
            assertTrue(ReflectionHelpers.getField<Any?>(decoder, "codec") is MediaCodec)
            assertEquals(4L, fixture.progress().count(PlaybackDataPathProgress.Stage.INPUT_REJECTED, false))
            old.forEach(::assertStartupEventReturned)
            fixture.pipeline.stop()
            listOf(prefix, suffix).forEach(::assertStartupEventReturned)
        }
    }

    private fun assertStartupEventReturned(event: MediaEvent) {
        val native = Shadow.extract<NativeMediaEvent>(event)
        assertEquals(1, native.releases)
        assertEquals(1, Shadow.extract<NativeLinearBlock>(requireNotNull(native.block)).recycles)
    }

    @Test
    fun decoderStartupRetainsAcceptedEventsWithinItsBudgetUntilTheFiniteDeadline() {
        Fixture().use { fixture ->
            fixture.decoder()
            val video = fixture.avFilter(false)
            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "videoDecoder")
            // startupの24件・24MiB予算内なら、廃止済みHAL 8枠由来の3件閾値で入力を破棄しない。
            val samples = List(12) { mappedMediaEvent() }
            samples.forEach { deliver(video, it) }
            fixture.drain()
            assertEquals(12, fixture.pendingEvents(false).size)
            samples.forEach {
                assertEquals(0, Shadow.extract<NativeMediaEvent>(it).releases)
            }
            assertEquals(0L, fixture.progress().count(PlaybackDataPathProgress.Stage.INPUT_REJECTED, false))
            assertTrue(fixture.failures.isEmpty())
            val arm =
                decoder.javaClass.superclass
                    .getDeclaredMethod("armStartupDeadline")
                    .apply { isAccessible = true }
            fixture.executor.callControl(5_000L) { arm.invoke(decoder) }
            Shadows.shadowOf(Looper.getMainLooper()).idleFor(6, TimeUnit.SECONDS)
            fixture.drain()
            assertTrue(fixture.unavailable.any { it.reason == PlaybackPipeline.PlaybackUnavailableReason.CODEC_CONFIG_TIMEOUT })
            fixture.assertStoppedVideo(decoder, video, samples)
            samples.forEach {
                val native = Shadow.extract<NativeMediaEvent>(it)
                assertEquals(1, native.releases)
                assertEquals(1, Shadow.extract<NativeLinearBlock>(requireNotNull(native.block)).recycles)
            }
        }
    }

    private fun Fixture.assertStoppedVideo(
        decoder: Any,
        filter: Filter,
        events: List<MediaEvent>,
    ) {
        assertTrue(pipeline.currentPlaybackGenerationForTest() != 7L)
        assertEquals(null, ReflectionHelpers.getField<Any?>(pipeline, "videoFilter"))
        assertEquals(null, ReflectionHelpers.getField<Any?>(pipeline, "videoDecoder"))
        val pending = ReflectionHelpers.getField<java.util.ArrayDeque<*>>(decoder, "pendingSamples")
        assertTrue(pending.isEmpty())
        assertEquals(null, ReflectionHelpers.getField<Any?>(decoder, "codec"))
        assertEquals(1, Shadow.extract<NativeFilter>(filter).closes)
        val late = mappedMediaEvent()
        deliver(filter, late)
        drain()
        assertTrue(pending.isEmpty())
        assertEquals(null, ReflectionHelpers.getField<Any?>(decoder, "codec"))
        assertEquals(0, Shadow.extract<NativeMediaEvent>(late).blockReads)
        for (event in events + late) assertEquals(1, Shadow.extract<NativeMediaEvent>(event).releases)
    }

    @Test
    fun captionCapacityLossAndStaleFilterDoNotTerminateCurrentVideo() {
        Fixture().use { fixture ->
            val video = fixture.avFilter(false)
            val caption = fixture.captionFilter()
            // fixture作成時間と実SDK callbackの非待機境界を混同しない。
            val burst = Array(16 * 1024) { restartEvent() }
            fixture.whileOwnerBlocked { deliver(caption, burst) }
            fixture.drain()
            assertEquals(1, fixture.captionDiscontinuities)
            assertEquals(1, Shadow.extract<NativeFilter>(caption).closes)
            val replacement = fixture.avFilter(false)
            val stale = mediaEvent(1L)
            deliver(video, stale)
            fixture.drain()
            assertEquals(0, Shadow.extract<NativeMediaEvent>(stale).blockReads)
            assertEquals(1, Shadow.extract<NativeMediaEvent>(stale).releases)
            assertFalse(fixture.released())
            assertTrue(fixture.failures.isEmpty())
            assertEquals(0, Shadow.extract<NativeFilter>(replacement).closes)
        }
    }

    @Test
    fun captionCapacityRecoveryRetiresQueuedPesBeforeReadingNewInput() {
        Fixture().use { fixture ->
            val video = fixture.avFilter(false)
            val caption = fixture.captionFilter()
            val nativeCaption = Shadow.extract<NativeFilter>(caption)
            // 先に受理したPESは、旧Filter退役後に新しいFMQ入力を読んではならない。
            fixture.whileOwnerBlocked {
                nativeCaption.offer(ByteArray(12) { 0x55 })
                deliver(caption, pesEvent(12))
                deliver(caption, Array(16 * 1024) { restartEvent() })
            }
            fixture.drain()
            assertEquals(emptyList(), nativeCaption.readSizes)
            assertEquals(1, nativeCaption.closes)
            assertEquals(0, nativeCaption.flushes)
            val currentCaption = fixture.currentCaptionFilter()
            assertTrue(currentCaption !== caption)
            val nativeCurrent = Shadow.extract<NativeFilter>(currentCaption)
            val currentPes = captionPes()
            nativeCurrent.offer(currentPes)
            deliver(currentCaption, pesEvent(currentPes.size))
            fixture.drain()
            assertEquals(listOf(currentPes.size), nativeCurrent.readSizes)
            assertEquals(1, fixture.captionPayloads.size)
            assertContentEquals(currentPes.copyOfRange(9, currentPes.size), fixture.captionPayloads.single())
            val videoEvent = mediaEvent(1L)
            deliver(video, videoEvent)
            fixture.drain()
            assertEquals(1, Shadow.extract<NativeMediaEvent>(videoEvent).blockReads)
            assertFalse(fixture.released())
        }
    }

    @Test
    fun captionPesBeforeBufferClearDuringRecoveryCannotReachNewInput() = captionPesDuringRecovery(false)

    @Test
    fun captionPesAfterBufferClearBeforeRecoveryReturnsCannotReachNewInput() = captionPesDuringRecovery(true)

    private fun captionPesDuringRecovery(afterClear: Boolean) {
        Fixture().use { fixture ->
            val video = fixture.avFilter(false)
            val caption = fixture.captionFilter()
            val nativeCaption = Shadow.extract<NativeFilter>(caption)
            val (recoveryStarted, allowRecovery) = nativeCaption.blockNextReclamation(afterClear)
            fixture.whileOwnerBlocked {
                nativeCaption.offer(ByteArray(12) { 0x55 })
                deliver(caption, pesEvent(12))
                deliver(caption, Array(16 * 1024) { restartEvent() })
            }
            assertTrue(recoveryStarted.await(5, TimeUnit.SECONDS))
            // 消去前/消去後return前の旧FMQ入力Aを、復帰後の通知Bへ読み替えない。
            val arrivingPes = captionPes().also { it[11] = 0x22 }
            try {
                nativeCaption.offer(arrivingPes)
                deliver(caption, pesEvent(arrivingPes.size))
            } finally {
                allowRecovery.countDown()
            }
            fixture.drain()
            assertEquals(emptyList(), nativeCaption.readSizes)
            assertEquals(1, nativeCaption.closes)
            val currentCaption = fixture.currentCaptionFilter()
            assertTrue(currentCaption !== caption)
            val nativeCurrent = Shadow.extract<NativeFilter>(currentCaption)
            val currentPes = captionPes().also { it[11] = 0x33 }
            nativeCurrent.offer(currentPes)
            deliver(currentCaption, pesEvent(currentPes.size))
            fixture.drain()
            assertEquals(listOf(currentPes.size), nativeCurrent.readSizes)
            assertEquals(0, nativeCurrent.unreadBytes)
            assertEquals(emptyList(), nativeCaption.readSizes)
            assertContentEquals(currentPes.copyOfRange(9, currentPes.size), fixture.captionPayloads.single())
            val videoEvent = mediaEvent(1L)
            deliver(video, videoEvent)
            fixture.drain()
            val nativeVideo = Shadow.extract<NativeMediaEvent>(videoEvent)
            assertEquals(1, nativeVideo.blockReads)
            assertEquals(1, nativeVideo.releases)
            assertFalse(fixture.released())
        }
    }

    @Test
    fun captionRecoveryCloseFailureKeepsOwnershipAndDoesNotOpenReplacement() {
        Fixture().use { fixture ->
            val video = fixture.avFilter(false)
            val caption = fixture.captionFilter()
            val nativeCaption = Shadow.extract<NativeFilter>(caption)
            nativeCaption.closeResult = Tuner.RESULT_UNKNOWN_ERROR
            try {
                fixture.whileOwnerBlocked { deliver(caption, Array(16 * 1024) { restartEvent() }) }
                fixture.drain()
                assertEquals(null, captionFilterOf(fixture.pipeline))
                assertEquals(1, nativeCaption.closes)
                assertTrue(ReflectionHelpers.getField<ResourceCleanup>(fixture.pipeline, "resourceCleanup").hasPending)
                val videoEvent = mediaEvent(1L)
                deliver(video, videoEvent)
                fixture.drain()
                assertEquals(1, Shadow.extract<NativeMediaEvent>(videoEvent).blockReads)
                assertFalse(fixture.released())
            } finally {
                nativeCaption.closeResult = Tuner.RESULT_SUCCESS
            }
        }
    }

    @Test
    fun actualOwnerExecutionFailureNotifiesOnceAndCleansOnSameOwner() {
        Fixture().use { fixture ->
            val video = fixture.avFilter(false)
            fixture.invoke("enqueuePlaybackAction", { error("コールバック実行時の失敗") })
            assertTrue(fixture.executor.awaitTermination(5, TimeUnit.SECONDS))
            assertTrue(fixture.released())
            assertEquals(1, fixture.unavailable.size)
            assertEquals(
                PlaybackPipeline.PlaybackUnavailableReason.PLAYBACK_RECOVERY_FAILED,
                fixture.unavailable.single().reason,
            )
            val native = Shadow.extract<NativeFilter>(video)
            assertEquals(1, native.closes)
            assertTrue(native.closeThread.orEmpty().startsWith("maleicacid-playback-"))
        }
    }

    // MediaCodecのJava callback配送を使用し、ネイティブqueueだけをhost shadowへ置き換える。
    @Test
    fun videoOutputStallAfterFirstFrameIsNotTreatedAsContinuousPlayback() {
        Fixture().use { fixture ->
            ReflectionHelpers.setField(fixture.pipeline, "videoPathExpected", true)
            fixture.selectExactMode()
            ReflectionHelpers.getField<AtomicBoolean>(fixture.pipeline, "videoAvailableNotified").set(true)
            fixture.invoke("armVideoOutputStallWatchdog", 7L)
            Shadows.shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(6_001L))
            fixture.drain()
            assertTrue(
                fixture.unavailable.any {
                    it.reason == PlaybackPipeline.PlaybackUnavailableReason.VIDEO_OUTPUT_RENDER_FAILED
                },
            )
            assertTrue(fixture.unavailable.any { it.detail.contains("映像描画callback") })
        }
    }

    @Test
    fun staleRenderWatchdogCannotFailAnUpdatedFrameDeadline() {
        Fixture().use { fixture ->
            ReflectionHelpers.setField(fixture.pipeline, "videoPathExpected", true)
            fixture.selectExactMode()
            ReflectionHelpers.getField<AtomicBoolean>(fixture.pipeline, "videoAvailableNotified").set(true)
            fixture.invoke("armVideoOutputStallWatchdog", 7L)
            val stale = ReflectionHelpers.getField<Runnable>(fixture.pipeline, "videoOutputStallTask")
            fixture.invoke("armVideoOutputStallWatchdog", 7L)
            val current = ReflectionHelpers.getField<Runnable>(fixture.pipeline, "videoOutputStallTask")
            assertFalse(stale === current)
            // 旧Runnableは既にmainで実行を開始していた可能性がある。
            stale.run()
            fixture.drain()
            assertTrue(fixture.unavailable.isEmpty())
            assertEquals(current, ReflectionHelpers.getField<Runnable>(fixture.pipeline, "videoOutputStallTask"))
        }
    }

    @Test
    fun exactOutputFollowedByCompatibilityDowngradeCancelsFinalOutputDeadline() {
        Fixture().use { fixture ->
            fixture.decoder()
            val codec = fixture.attachCodec()
            fixture.armCompatibilityAvailability(7L, exact = true)
            val arm = ReflectionHelpers.getField<Any>(fixture.pipeline, "waitingAvailabilityArm")
            val sequence = ReflectionHelpers.getField<Long>(arm, "armSequence")
            // 初回Exact成功を本番入口へ配送し、stock SDKで次のprivate armが成立しない経路を通す。
            fixture.invoke("commitVideoAvailability", requireNotNull(fixture.availabilitySync), 7L, sequence)
            fixture.drain()
            assertEquals(listOf(7L), fixture.available)
            assertEquals(
                "MEDIA_CODEC_TO_MEDIASYNC_INPUT_COMPAT",
                ReflectionHelpers.getField<Any>(fixture.pipeline, "videoAvailabilityMode").toString(),
            )
            assertEquals(null, ReflectionHelpers.getField<Runnable?>(fixture.pipeline, "videoOutputStallTask"))
            val listener = ReflectionHelpers.getField<MediaCodec.OnFrameRenderedListener>(codec, "mOnFrameRenderedListener")
            repeat(7) {
                listener.onFrameRendered(codec, 90_000L + it, System.nanoTime())
                fixture.drain()
                Shadows.shadowOf(Looper.getMainLooper()).idleFor(Duration.ofSeconds(1))
                fixture.drain()
            }
            assertTrue(fixture.unavailable.isEmpty())
            assertEquals(7L, ReflectionHelpers.getField<Long>(fixture.pipeline, "playbackGeneration"))
            assertEquals(listOf(7L), fixture.available)
        }
    }

    @Test
    fun stockAndroid15WithoutPlatformPatchSelectsCodecCallbackFallback() {
        // Robolectric Android 15はMediaSyncの任意private拡張を持たない。
        // 実装はこのAPIを必須にせず公開MediaCodec callbackを使用する。
        assertFalse(MediaSyncFirstOutputBridge.isAvailable())
    }

    @Test
    fun codecReleaseReturnsInputWhoseIndexWasNotReturned() {
        Fixture().use { fixture ->
            fixture.decoder()
            val codec = fixture.attachCodec()
            val filter = fixture.avFilter(false)
            val packet = mappedMediaEvent()
            deliver(filter, packet)
            fixture.drain()
            postCodecCallback(codec, 1, 0, null)
            assertTrue(Shadow.extract<NativeCodec>(codec).inputQueued.await(5, TimeUnit.SECONDS))
            fixture.drain()
            val event = Shadow.extract<NativeMediaEvent>(packet)
            val block = Shadow.extract<NativeLinearBlock>(requireNotNull(event.block))
            assertEquals(0, event.releases)
            assertEquals(0, block.recycles)
            fixture.pipeline.stop()
            assertEquals(1, event.releases)
            assertEquals(1, block.recycles)
            fixture.pipeline.stop()
            assertEquals(1, event.releases)
            assertEquals(1, block.recycles)
        }
    }

    private fun assertVideoInputTiming() {
        val logs = ShadowLog.getLogsForTag(LogTags.TIS)

        fun fields(event: String): Map<String, String> =
            logs
                .single { it.msg.startsWith("$event ") }
                .msg
                .split(' ')
                .drop(1)
                .associate { it.substringBefore('=') to it.substringAfter('=') }
        val queued = fields("PLAYBACK_CODEC_INPUT_QUEUE")
        val returned = fields("PLAYBACK_CODEC_INPUT_RETURN")
        for (key in listOf("sessionId", "generation", "index", "queueStartedNs", "queueUs")) {
            assertEquals(queued.getValue(key), returned.getValue(key), key)
        }
        for (key in listOf("queueUs", "pendingNs", "workerWaitNs", "ownerAfterQueueNs")) {
            assertTrue(queued.getValue(key).toLong() >= 0L, key)
        }
        for (key in listOf("returnNs", "ownerWaitNs")) {
            assertTrue(returned.getValue(key).toLong() >= 0L, key)
        }
    }

    @Test
    fun renderSummaryKeepsTheFirstObservedWorkerState() {
        Fixture().use { fixture ->
            fixture.decoder()
            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "videoDecoder")
            val queue = ReflectionHelpers.getField<MutableList<Any>>(decoder, "renderSubmissions")
            val ctor =
                Class
                    .forName("com.maleicacid.tvinput.tis.PlaybackPipeline\$RenderSubmission")
                    .declaredConstructors
                    .single { it.parameterCount == 5 }
                    .apply { isAccessible = true }
            try {
                val codec = fixture.attachCodec()
                val later = CompletableFuture<RuntimeException?>()
                val first =
                    object : CompletableFuture<RuntimeException?>() {
                        override fun isDone(): Boolean {
                            val done = super.isDone()
                            if (!done) {
                                complete(null)
                                later.complete(null)
                            }
                            return done
                        }
                    }
                val firstSubmission = ctor.newInstance(codec, 1, 1L, first, null)
                ReflectionHelpers.setField(firstSubmission, "startedNs", 1L)
                queue += firstSubmission
                queue += ctor.newInstance(codec, 2, 2L, later, null)
                assertRenderSummary(decoder, 2, "WORKER_RUNNING")
                assertRenderSummary(decoder, 0, "OWNER_PENDING")
                queue[1] = ctor.newInstance(codec, 3, 3L, CompletableFuture<RuntimeException?>(), null)
                assertRenderSummary(decoder, 1, "OWNER_PENDING")
                queue.clear()
                assertRenderSummary(decoder, 0, "NONE")
            } finally {
                queue.clear()
            }
        }
    }

    private fun assertRenderSummary(
        decoder: Any,
        pending: Int,
        stage: String,
    ) {
        val summary = ReflectionHelpers.callInstanceMethod<String>(decoder, "flowSummary")
        assertTrue(summary.endsWith("nativeRenderPending=$pending firstRenderStage=$stage"), summary)
    }

    @Test
    fun codecBlockModelCallbackReportsVideoInputOutputAndRenderedFrameSeparately() {
        ShadowLog.setLoggable(LogTags.TIS, android.util.Log.DEBUG)
        Fixture().use { fixture ->
            fixture.decoder()
            val codec = fixture.attachCodec()
            val nativeCodec = Shadow.extract<NativeCodec>(codec)
            val video = fixture.avFilter(false)
            val packet = mappedMediaEvent()
            deliver(video, packet)
            fixture.drain()
            assertEquals(1L, fixture.progress().count(PlaybackDataPathProgress.Stage.MEDIA_EVENT, false))
            assertEquals(0L, fixture.progress().count(PlaybackDataPathProgress.Stage.CODEC_INPUT, false))
            postCodecCallback(codec, 1, 0, null)
            assertTrue(nativeCodec.inputQueued.await(5, TimeUnit.SECONDS))
            fixture.drain()
            assertEquals(1L, fixture.progress().count(PlaybackDataPathProgress.Stage.CODEC_INPUT, false))
            assertEquals(0, Shadow.extract<NativeMediaEvent>(packet).releases)
            val block = requireNotNull(Shadow.extract<NativeMediaEvent>(packet).block)
            assertEquals(0, Shadow.extract<NativeLinearBlock>(block).recycles)
            // Codecが同じ入力indexを返すまではHALの共有slotを再利用させない。
            returnCodecInputAndAwaitEventRelease(codec, packet)
            fixture.drain()
            assertVideoInputTiming()
            assertEquals(1, Shadow.extract<NativeMediaEvent>(packet).releases)
            assertEquals(
                1,
                Shadow.extract<NativeLinearBlock>(requireNotNull(Shadow.extract<NativeMediaEvent>(packet).block)).recycles,
            )
            assertEquals(0L, fixture.progress().count(PlaybackDataPathProgress.Stage.CODEC_OUTPUT, false))
            val output = MediaCodec.BufferInfo().apply { set(0, 1, 90_000L, 0) }
            postCodecCallback(codec, 2, 0, output)
            assertTrue(nativeCodec.outputReleased.await(5, TimeUnit.SECONDS))
            fixture.drain()
            assertEquals(1L, fixture.progress().count(PlaybackDataPathProgress.Stage.CODEC_OUTPUT, false))
            assertEquals(0L, fixture.progress().count(PlaybackDataPathProgress.Stage.FRAME_RENDERED, false))
            assertEquals(0L, fixture.progress().count(PlaybackDataPathProgress.Stage.CODEC_OUTPUT, true))
            val listener =
                ReflectionHelpers.getField<MediaCodec.OnFrameRenderedListener>(
                    codec,
                    "mOnFrameRenderedListener",
                )
            val logCountBefore = availabilityLogMessages().size
            fixture.armCompatibilityAvailability(7L)
            // 中間SurfaceのCCodec通知はrelease時のPTS(ns)を返す。monotonic時刻ではない。
            listener.onFrameRendered(codec, 90_000L, 90_000_000L)
            fixture.drain()
            assertEquals(listOf(7L), fixture.available)
            assertEquals(logCountBefore + 1, availabilityLogMessages().size)
            assertTrue(availabilityLogMessages().last().contains("COMPAT"))
            assertEquals(null, ReflectionHelpers.getField<Runnable?>(fixture.pipeline, "videoOutputStallTask"))
            listener.onFrameRendered(codec, 90_000L, Long.MAX_VALUE)
            fixture.drain()
            assertEquals(listOf(7L), fixture.available)
            fixture.armCompatibilityAvailability(8L)
            listener.onFrameRendered(codec, 90_000L, System.nanoTime())
            fixture.drain()
            assertEquals(listOf(7L), fixture.available)
            assertEquals(2L, fixture.progress().count(PlaybackDataPathProgress.Stage.FRAME_RENDERED, false))
        }
    }

    @Test
    fun compatibilityRejectsCallbackReceivedBeforeRearm() {
        Fixture().use { fixture ->
            fixture.decoder()
            val codec = fixture.attachCodec()
            fixture.armCompatibilityAvailability(7L)
            val listener = ReflectionHelpers.getField<MediaCodec.OnFrameRenderedListener>(codec, "mOnFrameRenderedListener")
            val entered = CountDownLatch(1)
            val resume = CountDownLatch(1)
            fixture.executor.executeControl {
                entered.countDown()
                check(resume.await(5, TimeUnit.SECONDS))
                fixture.armCompatibilityAvailability(7L)
            }
            try {
                assertTrue(entered.await(5, TimeUnit.SECONDS))
                // PTSが大きくても、re-armより前に受け取った通知を後から採用しない。
                listener.onFrameRendered(codec, 90_000L, Long.MAX_VALUE)
            } finally {
                resume.countDown()
            }
            fixture.drain()
            assertTrue(fixture.available.isEmpty())
            listener.onFrameRendered(codec, 90_000L, 90_000_000L)
            fixture.drain()
            assertEquals(listOf(7L), fixture.available)
        }
    }

    @Test
    @Config(shadows = [PlaybackMediaSyncReleaseTest.NativeMediaSync::class])
    fun compatibilityRejectsKnownSurfaceFailureAndExactModeRejectsCodecOnlyEvidence() {
        for (mode in listOf("surface-failed", "surface-invalid", "exact")) {
            Fixture().use { fixture ->
                fixture.decoder()
                val codec = fixture.attachCodec()
                // Surface障害で本番の停止まで進むため、解放可能なMediaSync shadowを使う。
                fixture.availabilitySync = MediaSync()
                val armedAt = fixture.armCompatibilityAvailability(7L, exact = mode == "exact")
                if (mode == "surface-failed") {
                    fixture.invoke(
                        "handleMediaSyncError",
                        requireNotNull(fixture.availabilitySync),
                        7L,
                        MediaSync.MEDIASYNC_ERROR_SURFACE_FAIL,
                        0,
                    )
                } else if (mode == "surface-invalid") {
                    requireNotNull(fixture.codecSurface).release()
                }
                val listener = ReflectionHelpers.getField<MediaCodec.OnFrameRenderedListener>(codec, "mOnFrameRenderedListener")
                listener.onFrameRendered(codec, 90_000L, armedAt + 1L)
                fixture.drain()
                assertTrue(fixture.available.isEmpty(), mode)
                assertEquals(null, ReflectionHelpers.getField<Runnable?>(fixture.pipeline, "videoOutputStallTask"), mode)
            }
        }
    }

    @Test
    fun audioCodecCallbackDoesNotMasqueradeAsVideoOutputOrCountStaleOutput() {
        Fixture().use { fixture ->
            fixture.decoder(audio = true)
            val codec = fixture.attachCodec(audio = true)
            val nativeCodec = Shadow.extract<NativeCodec>(codec)
            val audio = fixture.avFilter(true)
            deliver(audio, mappedMediaEvent())
            fixture.drain()
            postCodecCallback(codec, 1, 0, null)
            assertTrue(nativeCodec.inputQueued.await(5, TimeUnit.SECONDS))
            fixture.drain()
            assertEquals(1L, fixture.progress().count(PlaybackDataPathProgress.Stage.CODEC_INPUT, true))
            postCodecCallback(codec, 2, 0, MediaCodec.BufferInfo().apply { set(0, 1, 90_000L, 0) })
            assertTrue(nativeCodec.outputReleased.await(5, TimeUnit.SECONDS))
            fixture.drain()
            assertEquals(1L, fixture.progress().count(PlaybackDataPathProgress.Stage.CODEC_OUTPUT, true))
            assertEquals(0L, fixture.progress().count(PlaybackDataPathProgress.Stage.CODEC_OUTPUT, false))
            // 終了済み世代のCodec callbackは、現世代の映像・音声進捗へ算入しない。
            fixture.executor.callControl(5_000L) {
                ReflectionHelpers.setField(fixture.pipeline, "playbackGeneration", 8L)
            }
            postCodecCallback(codec, 2, 0, MediaCodec.BufferInfo().apply { set(0, 1, 90_001L, 0) })
            fixture.drain()
            assertEquals(1L, fixture.progress().count(PlaybackDataPathProgress.Stage.CODEC_OUTPUT, true))
            assertEquals(0L, fixture.progress().count(PlaybackDataPathProgress.Stage.CODEC_OUTPUT, false))
        }
    }

    @Test
    fun codecInputWithoutOutputIsReportedAtRealFirstFrameDeadline() {
        Fixture().use { fixture ->
            fixture.decoder()
            val codec = fixture.attachCodec()
            val nativeCodec = Shadow.extract<NativeCodec>(codec)
            val video = fixture.avFilter(false)
            deliver(video, mappedMediaEvent())
            fixture.drain()
            postCodecCallback(codec, 1, 0, null)
            assertTrue(nativeCodec.inputQueued.await(5, TimeUnit.SECONDS))
            fixture.drain()
            fixture.invoke("scheduleFirstFrameTimeout", 7L)
            Shadows.shadowOf(Looper.getMainLooper()).idleFor(10, TimeUnit.SECONDS)
            fixture.drain()
            val failure = fixture.unavailable.single()
            assertEquals(PlaybackPipeline.PlaybackUnavailableReason.FIRST_FRAME_TIMEOUT, failure.reason)
            assertTrue(failure.detail.contains("VIDEO.MEDIA_EVENT=1"))
            assertTrue(failure.detail.contains("VIDEO.CODEC_INPUT=1"))
            assertTrue(failure.detail.contains("VIDEO.CODEC_OUTPUT=0"))
            assertTrue(failure.detail.contains("AUDIO.CODEC_OUTPUT=0"))
            assertTrue(failure.detail.contains("VIDEO.FRAME_RENDERED=0"))
        }
    }

    @Test
    fun decoderStartupDeadlineRecordsCodecInputAndRestartResetsDiagnosticGeneration() {
        Fixture().use { fixture ->
            fixture.decoder()
            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "videoDecoder")
            val arm =
                decoder.javaClass.superclass
                    .getDeclaredMethod("armStartupDeadline")
                    .apply { isAccessible = true }
            fixture.executor.callControl(5_000L) { arm.invoke(decoder) }
            val codec = fixture.attachCodec()
            val nativeCodec = Shadow.extract<NativeCodec>(codec)
            val video = fixture.avFilter(false)
            deliver(video, mappedMediaEvent())
            fixture.drain()
            postCodecCallback(codec, 1, 0, null)
            assertTrue(nativeCodec.inputQueued.await(5, TimeUnit.SECONDS))
            fixture.drain()
            Shadows.shadowOf(Looper.getMainLooper()).idleFor(5, TimeUnit.SECONDS)
            fixture.drain()
            val failure = fixture.unavailable.single()
            assertEquals(PlaybackPipeline.PlaybackUnavailableReason.FIRST_FRAME_TIMEOUT, failure.reason)
            assertTrue(failure.detail.contains("DECODER_STARTUP_TIMEOUT stage=FIRST_OUTPUT"))
            assertTrue(failure.detail.contains("VIDEO.CODEC_INPUT=1"))
            assertTrue(failure.detail.contains("VIDEO.CODEC_OUTPUT=0"))
            val beforeRestart = fixture.pipeline.currentPlaybackGenerationForTest()
            val service = ServiceKey(4, 0x4010, 101)
            val channel =
                TunerController.ResolvedChannel(
                    null,
                    "admission-test",
                    service,
                    1,
                    "test",
                    "1",
                    "ISDB_T",
                    FrequencyHz(473_000_000L),
                    StreamSelector.NONE,
                    null,
                    null,
                )
            val selection =
                TunerController.AvStreamSelection(
                    service,
                    TsPid(0x100),
                    AribElementaryStream(TsPid(0x101), 0x1b, null, null, null),
                    null,
                )
            val result = fixture.pipeline.start(fixture.tuner, channel, selection)
            assertTrue(result.generation > beforeRestart)
            assertEquals(0L, fixture.progress().count(PlaybackDataPathProgress.Stage.CODEC_INPUT, false))
            assertEquals(0L, fixture.progress().count(PlaybackDataPathProgress.Stage.CODEC_OUTPUT, false))
            assertEquals(0L, fixture.progress().count(PlaybackDataPathProgress.Stage.CODEC_INPUT, true))
        }
    }

    @Test
    fun sameAudioSelectionAndPidOnlySwitchKeepVideoAndMediaSync() {
        Fixture().use { fixture ->
            fixture.decoder(false)
            fixture.decoder(true)
            val video = fixture.avFilter(false)
            val oldAudio = fixture.avFilter(true)
            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "videoDecoder")
            val audioDecoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
            val selection = fixture.audioSelection()
            assertTrue(fixture.pipeline.switchAudio(fixture.tuner, selection).switchedAudio)
            val refined = selection.copy(audioChannelConfiguration = "2/0", audioDualMono = false)
            for (samePid in listOf(refined, selection)) {
                assertTrue(fixture.pipeline.switchAudio(fixture.tuner, samePid).switchedAudio)
                assertEquals(samePid, ReflectionHelpers.getField<TunerController.AvStreamSelection>(fixture.pipeline, "activeSelection"))
                assertEquals(samePid.audioChannelConfiguration, ReflectionHelpers.getField<String?>(audioDecoder, "channelConfiguration"))
                assertEquals(7L, fixture.pipeline.currentPlaybackGenerationForTest())
            }
            assertEquals(0, Shadow.extract<NativeFilter>(oldAudio).closes)
            val next = selection.copy(audio = selection.audio!!.copy(elementaryPid = TsPid(0x111)))
            assertTrue(fixture.pipeline.switchAudio(fixture.tuner, next).switchedAudio)
            assertEquals(1, Shadow.extract<NativeFilter>(oldAudio).closes)
            assertEquals(0, Shadow.extract<NativeFilter>(video).closes)
            assertTrue(decoder === ReflectionHelpers.getField<Any>(fixture.pipeline, "videoDecoder"))
            assertTrue(audioDecoder === ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder"))
            assertEquals(7L, fixture.pipeline.currentPlaybackGenerationForTest())
            val stale = mappedMediaEvent()
            deliver(oldAudio, stale)
            fixture.drain()
            assertEquals(0, Shadow.extract<NativeMediaEvent>(stale).blockReads)
            assertEquals(1, Shadow.extract<NativeMediaEvent>(stale).releases)
        }
    }

    // 同一SessionでEITの音声事実を変更し、通常の開始判断から現行Filter/Decoder/MediaSyncまで検査する。
    @Suppress("LongMethod")
    @Test
    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    fun lateStereoComponentPreservesFirstOutputAndActualConfigurationChangesRestart() {
        RetryFixture(context = parentalControlsContext { false }).use { fixture ->
            val session = fixture.session
            val controller = ReflectionHelpers.getField<TunerController>(session, "tunerController")
            val pipeline = ReflectionHelpers.getField<PlaybackPipeline>(controller, "playbackPipeline")
            val key = fixture.signature.serviceKey
            val snapshot = liveRatingTestSnapshot(key)
            val audio =
                AribElementaryStream(
                    TsPid(0x102),
                    0x0f,
                    0x10,
                    null,
                    null,
                    codec = "AAC",
                    codecFacts = AribCodecFacts(profileLevel = "0x50", rawDescriptorsHex = "1c0150"),
                )
            val service =
                snapshot.services.single().let { current ->
                    val video =
                        current.streams.single().copy(
                            codecFacts = AribCodecFacts(avc = AribAvcSignaling(0x64, 0, 0x28), rawDescriptorsHex = "28046400281f"),
                        )
                    current.copy(streams = listOf(video, audio))
                }
            val facts = mapOf(key to snapshot.semanticFactsByServiceKey.getValue(key).copy(elementaryStreams = service.streams))
            val base =
                snapshot.copy(
                    services = listOf(service),
                    semanticFactsByServiceKey = facts,
                    programs = snapshot.programs.copy(semanticFactsByServiceKey = facts),
                )
            val channel =
                TunerController.ResolvedChannel(
                    null,
                    "audio-component-test",
                    key,
                    1,
                    "test",
                    "1",
                    "ISDB_T",
                    FrequencyHz(473_000_000L),
                    StreamSelector.NONE,
                    null,
                    null,
                )
            fixture.executor.callControl(5_000L) {
                ReflectionHelpers.setField(session, "currentService", key)
                ReflectionHelpers.setField(controller, "currentTune", channel)
                ReflectionHelpers.setField(controller, "tuneAccepted", true)
                ReflectionHelpers.setField(controller, "tuneGeneration", 1L)
                controller.setSurface(ReflectionHelpers.getField<Surface>(session, "surface"))

                fun evaluate(input: LivePlaybackSnapshot) {
                    ReflectionHelpers.setField(session, "latestLiveSnapshot", input)
                    ReflectionHelpers.callInstanceMethod<Boolean>(
                        session,
                        "maybeStartPlayback",
                        ReflectionHelpers.ClassParameter.from(AribService::class.java, service),
                    )
                }
                assertTrue(
                    ReflectionHelpers.getField<Tuner?>(controller, "tuner") != null,
                    "試験用Tunerの資源喪失リスナ登録が完了していません",
                )
                evaluate(base)
                val initial = fixture.state()
                assertTrue(
                    initial is PlaybackStartState.WaitingFirstOutput,
                    "初回開始結果=$initial ${ShadowLog.getLogsForTag(LogTags.TIS).map { it.msg }}",
                )
                val generation = initial.pipelineGeneration
                val video = ReflectionHelpers.getField<Filter>(pipeline, "videoFilter")
                val filter = ReflectionHelpers.getField<Filter>(pipeline, "audioFilter")
                val decoder = ReflectionHelpers.getField<Any>(pipeline, "audioDecoder")
                val sync = ReflectionHelpers.getField<MediaSync>(pipeline, "mediaSync")
                val selection = ReflectionHelpers.getField<TunerController.AvStreamSelection>(pipeline, "activeSelection")
                val refined = audioComponentSnapshot(base, audio, "2/0", false)
                val stereoSelection = selection.copy(audioChannelConfiguration = "2/0", audioDualMono = false)
                assertFalse(pipeline.refreshEquivalentAudioComponent(stereoSelection, generation - 1L))
                for (different in listOf(
                    stereoSelection.copy(pcrPid = TsPid(0x104)),
                    stereoSelection.copy(video = stereoSelection.video!!.copy(elementaryPid = TsPid(0x105))),
                    stereoSelection.copy(
                        audio = audio.copy(codecFacts = audio.codecFacts.copy(audioConfigHex = "1210")),
                    ),
                )) {
                    assertFalse(pipeline.refreshEquivalentAudioComponent(different, generation))
                }
                assertEquals(selection, ReflectionHelpers.getField<TunerController.AvStreamSelection>(pipeline, "activeSelection"))
                assertNull(ReflectionHelpers.getField<String?>(decoder, "channelConfiguration"))
                evaluate(refined)
                val waiting = ReflectionHelpers.getField<PlaybackStartState.WaitingFirstOutput>(session, "playbackState")
                assertEquals(generation, waiting.pipelineGeneration)
                assertEquals("2/0", waiting.signature.audioConfiguration?.audioChannelConfiguration)
                assertEquals(false, waiting.signature.audioConfiguration?.audioDualMono)
                assertEquals("2/0", ReflectionHelpers.getField<String>(decoder, "channelConfiguration"))
                assertEquals(
                    selection.copy(audioChannelConfiguration = "2/0", audioDualMono = false),
                    ReflectionHelpers.getField<TunerController.AvStreamSelection>(pipeline, "activeSelection"),
                )
                // 既存のAudioTrackを模擬native先として置き、Codec通知による実PCM構成の判断も本番処理を通す。
                val playbackOwner = ReflectionHelpers.getField<LifecycleSerialExecutor>(pipeline, "executor")
                val track =
                    playbackOwner.callControl(5_000L) {
                        val output =
                            AudioTrack
                                .Builder()
                                .setAudioFormat(
                                    AudioFormat
                                        .Builder()
                                        .setSampleRate(48_000)
                                        .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                                        .setChannelMask(AudioFormat.CHANNEL_OUT_STEREO)
                                        .build(),
                                ).setBufferSizeInBytes(4_096)
                                .build()
                        ReflectionHelpers.setField(pipeline, "audioTrack", output)
                        val format =
                            MediaFormat.createAudioFormat(MediaFormat.MIMETYPE_AUDIO_RAW, 48_000, 2).apply {
                                setInteger(MediaFormat.KEY_CHANNEL_MASK, AudioFormat.CHANNEL_OUT_STEREO)
                            }
                        ReflectionHelpers.callInstanceMethod<Unit>(
                            decoder,
                            "onOutputFormatChanged",
                            ReflectionHelpers.ClassParameter.from(MediaFormat::class.java, format),
                        )
                        output
                    }
                ReflectionHelpers.callInstanceMethod<Unit>(
                    session,
                    "handleFirstFrameAvailable",
                    ReflectionHelpers.ClassParameter.from(Long::class.javaPrimitiveType, generation),
                )
                assertEquals(PlaybackStartState.Started(waiting.signature, generation), fixture.state())
                evaluate(base)
                assertEquals(PlaybackStartState.Started(initial.signature, generation), fixture.state())
                assertTrue(video === ReflectionHelpers.getField<Filter>(pipeline, "videoFilter"))
                assertTrue(filter === ReflectionHelpers.getField<Filter>(pipeline, "audioFilter"))
                assertTrue(decoder === ReflectionHelpers.getField<Any>(pipeline, "audioDecoder"))
                assertTrue(sync === ReflectionHelpers.getField<MediaSync>(pipeline, "mediaSync"))
                assertNull(ReflectionHelpers.getField<String?>(decoder, "channelConfiguration"))
                assertEquals(selection, ReflectionHelpers.getField<TunerController.AvStreamSelection>(pipeline, "activeSelection"))
                evaluate(refined)
                assertEquals(PlaybackStartState.Started(waiting.signature, generation), fixture.state())
                assertEquals("2/0", ReflectionHelpers.getField<String>(decoder, "channelConfiguration"))
                assertTrue(track === ReflectionHelpers.getField<AudioTrack>(pipeline, "audioTrack"))
                assertTrue(sync === ReflectionHelpers.getField<MediaSync>(pipeline, "mediaSync"))
                // 再選択は通常のSession入口から行い、PMTの表示用情報だけが変更された場合も資源を維持する。
                val oldVideo = service.streams.first()
                val changedAudio = audio.copy(codecFacts = audio.codecFacts.copy(profileLevel = "0x51", rawDescriptorsHex = "1c0151"))
                val changedVideo = oldVideo.copy(codecFacts = oldVideo.codecFacts.copy(rawDescriptorsHex = "28046400289f"))
                val metadataVariants =
                    listOf(
                        service.copy(streams = listOf(oldVideo, changedAudio)),
                        service.copy(streams = listOf(changedVideo, audio)),
                    )
                for (updated in metadataVariants) {
                    val changed = refined.copy(services = listOf(updated))
                    ReflectionHelpers.setField(session, "latestLiveSnapshot", changed)
                    assertTrue(
                        ReflectionHelpers.callInstanceMethod<Boolean>(
                            session,
                            "onSelectTrackOnSessionExecutor",
                            ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, TvTrackInfo.TYPE_AUDIO),
                            ReflectionHelpers.ClassParameter.from(String::class.java, TunerSelectionPolicy.trackIdForAudio(audio)),
                        ),
                    )
                    assertEquals(PlaybackStartState.Started(waiting.signature, generation), fixture.state())
                    assertTrue(video === ReflectionHelpers.getField<Filter>(pipeline, "videoFilter"))
                    assertTrue(filter === ReflectionHelpers.getField<Filter>(pipeline, "audioFilter"))
                    assertTrue(sync === ReflectionHelpers.getField<MediaSync>(pipeline, "mediaSync"))
                }
                evaluate(audioComponentSnapshot(base, audio, "3/1", false))
                val layoutChanged = ReflectionHelpers.getField<PlaybackStartState.WaitingFirstOutput>(session, "playbackState")
                assertTrue(layoutChanged.pipelineGeneration > generation)
                assertEquals("3/1", layoutChanged.signature.audioConfiguration?.audioChannelConfiguration)
                assertEquals(1, Shadow.extract<NativeFilter>(video).closes)
                assertEquals(1, Shadow.extract<NativeFilter>(filter).closes)
                evaluate(refined)
                val stereoAgain = ReflectionHelpers.getField<PlaybackStartState.WaitingFirstOutput>(session, "playbackState")
                assertTrue(stereoAgain.pipelineGeneration > layoutChanged.pipelineGeneration)
                val newFilter = ReflectionHelpers.getField<Filter>(pipeline, "audioFilter")
                evaluate(audioComponentSnapshot(base, audio, "1/0+1/0", true))
                val dualMonoChanged = ReflectionHelpers.getField<PlaybackStartState.WaitingFirstOutput>(session, "playbackState")
                assertTrue(dualMonoChanged.pipelineGeneration > stereoAgain.pipelineGeneration)
                assertEquals(true, dualMonoChanged.signature.audioConfiguration?.audioDualMono)
                assertEquals(
                    true,
                    ReflectionHelpers.getField<Boolean>(ReflectionHelpers.getField<Any>(pipeline, "audioDecoder"), "isDualMonoStream"),
                )
                assertEquals(1, Shadow.extract<NativeFilter>(newFilter).closes)
            }
        }
    }

    private fun audioComponentSnapshot(
        base: LivePlaybackSnapshot,
        audio: AribElementaryStream,
        configuration: String,
        dualMono: Boolean,
    ): LivePlaybackSnapshot {
        val event =
            AribEvent(
                base.services.single().serviceKey,
                null,
                1,
                startTimeMillis = System.currentTimeMillis() - 1_000L,
                durationMillis = 60_000L,
                title = "音声構成",
                description = "",
                descriptors =
                    AribEventDescriptors(
                        components =
                            AribComponents(
                                audio =
                                    listOf(
                                        AribComponentEntry(
                                            audio.elementaryPid,
                                            componentTag = audio.componentTag,
                                            channelConfiguration = configuration,
                                            dualMono = dualMono,
                                        ),
                                    ),
                            ),
                    ),
            )
        return base.copy(programs = base.programs.copy(events = listOf(event)))
    }

    @Test
    fun detachingVideoSurfaceStopsWithoutUnavailableNotification() {
        Fixture().use { fixture ->
            fixture.decoder()
            val selection = fixture.audioSelection()
            val session = fixture.audioSession(selection, selection)
            assertTrue(
                ReflectionHelpers.callInstanceMethod<Boolean>(
                    session,
                    "onSetSurfaceOnSessionExecutor",
                    ReflectionHelpers.ClassParameter.from(Surface::class.java, null),
                ),
            )
            assertEquals(PlaybackStartState.Stopped, ReflectionHelpers.getField<PlaybackStartState>(session, "playbackState"))
            val notifications = ReflectionHelpers.getField<List<Runnable>>(session, "mPendingActions")
            assertTrue(notifications.isEmpty())
            assertEquals(null, ReflectionHelpers.getField<Any?>(fixture.pipeline, "videoDecoder"))
        }
    }

    // 同じSessionの公開・選択・失敗時保持を順に検査し、通知履歴を別fixtureへ分断しない。
    @Suppress("LongMethod")
    @Test
    fun advertisedDualMonoSelectionCommitsOnlyAfterAudioTrackAccepts() {
        Fixture().use { fixture ->
            fixture.decoder(audio = true)
            val selection =
                fixture.audioSelection().let { original ->
                    original.copy(audio = original.audio!!.copy(componentTag = 0x10))
                }
            val session = fixture.audioSession(selection, selection)
            val snapshot = ReflectionHelpers.getField<com.maleicacid.tvinput.aribsi.LivePlaybackSnapshot>(session, "latestLiveSnapshot")
            val service = snapshot.services.single().copy(streams = listOfNotNull(selection.video, selection.audio))
            val event =
                com.maleicacid.tvinput.aribsi.AribEvent(
                    selection.serviceKey,
                    null,
                    1,
                    startTimeMillis = System.currentTimeMillis() - 1_000L,
                    durationMillis = 60_000L,
                    title = "dual mono",
                    description = "",
                    descriptors =
                        com.maleicacid.tvinput.aribsi.AribEventDescriptors(
                            components =
                                com.maleicacid.tvinput.aribsi.AribComponents(
                                    audio =
                                        listOf(
                                            com.maleicacid.tvinput.aribsi.AribComponentEntry(
                                                esPid = selection.audio!!.elementaryPid,
                                                componentTag = 0x10,
                                                language = "jpn",
                                                secondLanguage = "eng",
                                                dualMono = true,
                                            ),
                                        ),
                                ),
                        ),
                )
            ReflectionHelpers.setField(
                session,
                "latestLiveSnapshot",
                snapshot.copy(services = listOf(service), programs = snapshot.programs.copy(events = listOf(event))),
            )
            val published = mutableListOf<List<TvTrackInfo>>()
            val selected = mutableListOf<String?>()
            val callbackType = Class.forName("android.media.tv.ITvInputSessionCallback")
            val callback =
                java.lang.reflect.Proxy.newProxyInstance(callbackType.classLoader, arrayOf(callbackType)) { _, method, args ->
                    when (method.name) {
                        "onTracksChanged" -> {
                            val tracks = args!![0] as List<*>
                            published += tracks.filterIsInstance<TvTrackInfo>()
                        }

                        "onTrackSelected" -> {
                            if (args!![0] == TvTrackInfo.TYPE_AUDIO) selected += args[1] as String?
                        }
                    }
                    null
                }
            ReflectionHelpers.setField(session, "mSessionCallback", callback)
            ReflectionHelpers.setField(session, "mHandler", Handler(Looper.getMainLooper()))
            val started = ReflectionHelpers.getField<PlaybackStartState.Started>(session, "playbackState")
            val physical = TunerSelectionPolicy.trackIdForAudio(selection.audio!!)
            for (state in listOf(PlaybackStartState.Idle, PlaybackStartState.Stopped, PlaybackStartState.Failed(started.signature, 7L))) {
                ReflectionHelpers.setField(session, "playbackState", state)
                ReflectionHelpers.callInstanceMethod<Unit>(
                    session,
                    "updateTracks",
                    ReflectionHelpers.ClassParameter.from(com.maleicacid.tvinput.aribsi.AribService::class.java, service),
                )
                Shadows.shadowOf(Looper.getMainLooper()).idle()
                assertEquals(
                    listOf("$physical:main", "$physical:sub", "$physical:main_sub"),
                    published
                        .last()
                        .filter {
                            it.type ==
                                TvTrackInfo.TYPE_AUDIO
                        }.map { it.id },
                )
                assertFalse(fixture.selectAudio(session, "audio:999:16:sub"))
                assertTrue(fixture.selectAudio(session, "$physical:sub"))
                Shadows.shadowOf(Looper.getMainLooper()).idle()
                assertEquals("$physical:sub", selected.last())
                assertEquals(physical, ReflectionHelpers.getField<String>(session, "preferredAudioTrackId"))
                assertEquals(PlaybackPipeline.DualMonoPresentation.SUB, ReflectionHelpers.getField<Any>(session, "dualMonoPresentation"))
            }
            val beforeStart = selected.size
            for (state in listOf(
                PlaybackStartState.Starting(started.signature),
                PlaybackStartState.WaitingFirstOutput(started.signature, 7L),
            )) {
                ReflectionHelpers.setField(session, "playbackState", state)
                assertFalse(fixture.selectAudio(session, "$physical:main"))
                Shadows.shadowOf(Looper.getMainLooper()).idle()
                assertEquals(beforeStart, selected.size)
                assertEquals(PlaybackPipeline.DualMonoPresentation.SUB, ReflectionHelpers.getField<Any>(session, "dualMonoPresentation"))
            }
            ReflectionHelpers.setField(session, "playbackState", started)
            ReflectionHelpers.setField(fixture.pipeline, "activeSelection", selection)
            fixture.avFilter(true)
            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
            ReflectionHelpers.setField(decoder, "isDualMonoStream", true)
            val track =
                AudioTrack
                    .Builder()
                    .setAudioFormat(
                        AudioFormat
                            .Builder()
                            .setSampleRate(
                                48_000,
                            ).setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                            .setChannelMask(AudioFormat.CHANNEL_OUT_STEREO)
                            .build(),
                    ).setBufferSizeInBytes(4_096)
                    .build()
            ReflectionHelpers.setField(fixture.pipeline, "audioTrack", track)
            val nativeTrack = Shadow.extract<DualMonoAudioTrack>(track)
            for ((suffix, mode) in listOf(
                "sub" to AudioTrack.DUAL_MONO_MODE_RR,
                "main_sub" to AudioTrack.DUAL_MONO_MODE_LR,
                "main" to AudioTrack.DUAL_MONO_MODE_LL,
            )) {
                assertTrue(fixture.selectAudio(session, "$physical:$suffix"))
                Shadows.shadowOf(Looper.getMainLooper()).idle()
                assertEquals(mode, nativeTrack.modes.last())
                assertEquals("$physical:$suffix", selected.last())
            }
            assertTrue(fixture.selectAudio(session, "$physical:sub"))
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            assertEquals(
                PlaybackPipeline.DualMonoPresentation.SUB,
                ReflectionHelpers.getField<TunerController.AvStreamSelection>(fixture.pipeline, "activeSelection").dualMonoPresentation,
            )
            val otherAudio = selection.audio!!.copy(elementaryPid = TsPid(0x111), componentTag = 0x11)
            val otherService = service.copy(streams = service.streams + otherAudio)
            val otherEvent =
                event.copy(
                    descriptors =
                        event.descriptors.copy(
                            components =
                                event.descriptors.components.copy(
                                    audio =
                                        event.descriptors.components.audio +
                                            event.descriptors.components.audio
                                                .single()
                                                .copy(esPid = otherAudio.elementaryPid, componentTag = 0x11),
                                ),
                        ),
                )
            ReflectionHelpers.setField(
                session,
                "latestLiveSnapshot",
                snapshot.copy(services = listOf(otherService), programs = snapshot.programs.copy(events = listOf(otherEvent))),
            )
            val active = ReflectionHelpers.getField<TunerController.AvStreamSelection>(fixture.pipeline, "activeSelection")
            ReflectionHelpers.setField(fixture.pipeline, "activeSelection", active.copy(audioDualMono = true))
            val beforePidSwitch = selected.size
            // 異なるmodeの別PIDは再構成が必要。Surface不在時に旧MAINを根拠として成功させない。
            assertFalse(fixture.selectAudio(session, "${TunerSelectionPolicy.trackIdForAudio(otherAudio)}:main"))
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            assertEquals(beforePidSwitch, selected.size)
            assertEquals(AudioTrack.DUAL_MONO_MODE_RR, nativeTrack.modes.last())
            // EIT消失時は物理trackだけを通知し、実modeと既存の選択意図を維持する。
            ReflectionHelpers.setField(session, "latestLiveSnapshot", snapshot.copy(services = listOf(service)))
            ReflectionHelpers.callInstanceMethod<Unit>(
                session,
                "updateTracks",
                ReflectionHelpers.ClassParameter.from(com.maleicacid.tvinput.aribsi.AribService::class.java, service),
            )
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            assertEquals(physical, selected.last())
            assertEquals(PlaybackPipeline.DualMonoPresentation.SUB, ReflectionHelpers.getField<Any>(session, "dualMonoPresentation"))
            assertEquals(AudioTrack.DUAL_MONO_MODE_RR, nativeTrack.modes.last())
            ReflectionHelpers.setField(
                session,
                "latestLiveSnapshot",
                snapshot.copy(services = listOf(service), programs = snapshot.programs.copy(events = listOf(event))),
            )
            ReflectionHelpers.callInstanceMethod<Unit>(
                session,
                "updateTracks",
                ReflectionHelpers.ClassParameter.from(com.maleicacid.tvinput.aribsi.AribService::class.java, service),
            )
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            assertEquals("$physical:sub", selected.last())
            assertTrue(fixture.selectAudio(session, "$physical:main"))
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            val notifications = selected.size
            nativeTrack.accept = false
            assertFalse(fixture.selectAudio(session, "$physical:sub"))
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            assertEquals(notifications, selected.size)
            assertEquals(PlaybackPipeline.DualMonoPresentation.MAIN, ReflectionHelpers.getField<Any>(session, "dualMonoPresentation"))
            assertEquals(PlaybackPipeline.DualMonoPresentation.MAIN, ReflectionHelpers.getField<Any>(decoder, "dualMonoPresentation"))
            // 同じ選択意図が残っていても、実Filterを失った場合は通常のPID再取得を行う。
            nativeTrack.accept = true
            val lostFilter = ReflectionHelpers.getField<Filter>(fixture.pipeline, "audioFilter")
            lostFilter.close()
            ReflectionHelpers.setField(fixture.pipeline, "audioFilter", null)
            val modeCalls = nativeTrack.modes.size
            assertNull(fixture.pipeline.setDualMonoPresentation(PlaybackPipeline.DualMonoPresentation.SUB, physical))
            assertTrue(fixture.selectAudio(session, "$physical:main"))
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            assertEquals("$physical:main", selected.last())
            assertTrue(ReflectionHelpers.getField<Filter>(fixture.pipeline, "audioFilter") !== lostFilter)
            assertEquals(modeCalls, nativeTrack.modes.size)
            assertEquals(7L, fixture.pipeline.currentPlaybackGenerationForTest())
        }
    }

    @Implements(AudioTrack::class)
    class DualMonoAudioTrack : org.robolectric.shadows.ShadowAudioTrack() {
        val modes = mutableListOf<Int>()
        var accept = true

        @Implementation
        fun setDualMonoMode(mode: Int): Boolean {
            modes += mode
            return accept
        }
    }

    @Test
    fun failedAudioPidSwitchCanRecoverSameSelectionWithoutReplacingVideo() {
        for (stage in listOf("close", "open", "configure", "start")) {
            Fixture().use { fixture ->
                fixture.decoder(false)
                fixture.decoder(true)
                val video = fixture.avFilter(false)
                val oldAudio = fixture.avFilter(true)
                val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
                val selection = fixture.audioSelection()
                val next = selection.copy(audio = selection.audio!!.copy(elementaryPid = TsPid(0x111)))
                val nativeTuner = Shadow.extract<NativeTuner>(fixture.tuner)
                val nativeOld = Shadow.extract<NativeFilter>(oldAudio)
                if (stage == "close") {
                    nativeOld.closeResult = Tuner.RESULT_UNKNOWN_ERROR
                } else {
                    nativeTuner.failNextOpenAt = stage
                }
                val session = fixture.audioSession(selection, next)
                val oldTrack = TunerSelectionPolicy.trackIdForAudio(selection.audio!!)
                val newTrack = TunerSelectionPolicy.trackIdForAudio(next.audio!!)
                assertFalse(fixture.selectAudio(session, newTrack), stage)
                assertEquals(oldTrack, ReflectionHelpers.getField<String>(session, "preferredAudioTrackId"), stage)
                assertTrue(ReflectionHelpers.getField<PlaybackStartState>(session, "playbackState") is PlaybackStartState.Started, stage)
                assertEquals(null, ReflectionHelpers.getField<Filter?>(fixture.pipeline, "audioFilter"), stage)
                assertEquals(selection, ReflectionHelpers.getField<Any>(fixture.pipeline, "activeSelection"), stage)
                val cleanup = ReflectionHelpers.getField<ResourceCleanup>(fixture.pipeline, "resourceCleanup")
                assertEquals(stage == "close", cleanup.hasPending, stage)
                val stale = mappedMediaEvent()
                deliver(oldAudio, stale)
                fixture.drain()
                assertEquals(0, Shadow.extract<NativeMediaEvent>(stale).blockReads, stage)
                assertEquals(1, Shadow.extract<NativeMediaEvent>(stale).releases, stage)
                nativeOld.closeResult = Tuner.RESULT_SUCCESS
                // Sessionが復元した旧選択も実Filter不在ならnoopにせず再取得する。
                assertTrue(fixture.selectAudio(session, oldTrack), stage)
                assertTrue(ReflectionHelpers.getField<PlaybackStartState>(session, "playbackState") is PlaybackStartState.Started, stage)
                assertFalse(cleanup.hasPending, stage)
                val recovered = ReflectionHelpers.getField<Filter>(fixture.pipeline, "audioFilter")
                assertTrue(recovered !== oldAudio, stage)
                val sample = mappedMediaEvent()
                deliver(recovered, sample)
                fixture.drain()
                assertEquals(1, Shadow.extract<NativeMediaEvent>(sample).blockReads, stage)
                assertEquals(0, Shadow.extract<NativeFilter>(video).closes, stage)
                assertTrue(decoder === ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder"), stage)
                assertEquals(7L, fixture.pipeline.currentPlaybackGenerationForTest(), stage)
                assertTrue(fixture.selectAudio(session, newTrack), stage)
                assertEquals(next, ReflectionHelpers.getField<Any>(fixture.pipeline, "activeSelection"), stage)
            }
        }
    }

    @Suppress("LongMethod")
    @Test
    fun recoveredAudioPidJoinsCurrentVideoEpochAfterLongInputGap() {
        Fixture().use { fixture ->
            fixture.decoder(false)
            fixture.decoder(true)
            val video = fixture.avFilter(false)
            val oldAudio = fixture.avFilter(true)
            ShadowMediaCodecList.reset()
            val videoCodec = fixture.attachCodec()
            ShadowMediaCodecList.reset()
            val audioCodec = fixture.attachCodec(audio = true)
            val selection = fixture.audioSelection()
            val next = selection.copy(audio = selection.audio!!.copy(elementaryPid = TsPid(0x111)))
            val session = fixture.audioSession(selection, next)
            val newTrack = TunerSelectionPolicy.trackIdForAudio(next.audio!!)

            fun queue(
                filter: Filter,
                codec: MediaCodec,
                rawPts: Long,
            ): Long {
                val sample = mappedMediaEvent(pts90k = rawPts)
                deliver(filter, sample)
                fixture.drain()
                val native = Shadow.extract<NativeCodec>(codec)
                // 最初のindexは通知し、以降は返却済みの同じindexへ投入する。
                if (native.inputQueued.count != 0L) postCodecCallback(codec, 1, 0, null)
                assertTrue(native.inputQueued.await(5, TimeUnit.SECONDS))
                fixture.drain()
                val pts = native.lastInputPtsUs
                assertTrue(native.lastInputBlock === Shadow.extract<NativeMediaEvent>(sample).block)
                returnCodecInputAndAwaitEventRelease(codec, sample)
                fixture.drain()
                return pts
            }
            val seed = queue(video, videoCodec, 0L)
            assertEquals(seed, queue(oldAudio, audioCodec, 0L))
            Shadow.extract<NativeTuner>(fixture.tuner).failNextOpenAt = "open"
            assertFalse(fixture.selectAudio(session, newTrack))
            // 映像は半周期未満の差で進め、半周期以上に到達してから音声を再取得する。
            queue(video, videoCodec, 1L shl 31)
            val now = (1L shl 32) + 90_000L
            val videoPts = queue(video, videoCodec, now)
            assertEquals(((1L shl 32) + now) * 1_000_000L / 90_000L, videoPts)
            assertTrue(fixture.selectAudio(session, newTrack))
            val recovered = ReflectionHelpers.getField<Filter>(fixture.pipeline, "audioFilter")
            assertEquals(videoPts, queue(recovered, audioCodec, now))
            assertEquals(0, Shadow.extract<NativeFilter>(video).closes)
            assertEquals(7L, fixture.pipeline.currentPlaybackGenerationForTest())
            assertEquals(videoPts + 1_000_000L, queue(video, videoCodec, now + 90_000L))
            assertEquals(videoPts + 1_000_000L, queue(recovered, audioCodec, now + 90_000L))
        }
    }

    @Test
    fun audioRestartWithMissingSurfacePreservesVideoAndPlaybackGeneration() {
        Fixture().use { fixture ->
            fixture.decoder(false)
            fixture.decoder(true)
            val video = fixture.avFilter(false)
            val audio = fixture.avFilter(true)
            val selection = fixture.audioSelection()
            // PID-onlyではなく、音声形式変更による全再生世代の再生成を検査する。
            val nextAudio =
                requireNotNull(selection.audio).copy(
                    elementaryPid = TsPid(0x111),
                    streamType = 0x03,
                )
            val next = selection.copy(audio = nextAudio)
            val result = fixture.pipeline.switchAudio(fixture.tuner, next)
            assertFalse(result.switchedAudio)
            assertEquals(-1L, result.generation)
            assertEquals(7L, fixture.pipeline.currentPlaybackGenerationForTest())
            assertEquals(selection, ReflectionHelpers.getField<Any>(fixture.pipeline, "activeSelection"))
            assertEquals(0, Shadow.extract<NativeFilter>(video).closes)
            assertEquals(0, Shadow.extract<NativeFilter>(audio).closes)
            assertTrue(fixture.unavailable.isEmpty())
        }
    }

    @Test
    fun videoNativeInputWaitDoesNotBlockPlaybackControl() {
        Fixture().use { fixture ->
            fixture.decoder()
            val codec = fixture.attachCodec()
            fixture.withVideoInputWaiting(codec) { resume ->
                val completed = CountDownLatch(1)
                fixture.executor.executeControl { completed.countDown() }
                assertTrue(completed.await(2, TimeUnit.SECONDS), "映像native入力の待機中も制御処理が進むこと")
                val detail = fixture.executor.callControl(5_000L) { pendingInputDiagnostic(fixture) }
                assertTrue(detail.contains("submittingSamples=1"))
                assertInputSubmissionDiagnostic(detail, false, "CODEC_CALL", hasCallAge = true)
                assertTrue(detail.substringAfter("submissionAgeNs=").substringBefore(' ').toLong() >= 0L)
                assertTrue(detail.contains("sampleLimitExceeded=true"))
                assertTrue(detail.contains("byteLimitExceeded=false"))
                assertTrue(detail.contains("generation=7"))
                assertTrue(detail.contains("inboundInputCallbacks=0 "))
                assertTrue(detail.contains("callbackAgeNs=null"))
                fixture.executor.callControl(5_000L) {
                    val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "videoDecoder")
                    val submission = ReflectionHelpers.getField<java.util.ArrayDeque<Any>>(decoder, "inputSubmissions").first
                    val future = ReflectionHelpers.getField<java.util.concurrent.CompletableFuture<*>>(submission, "completed")
                    resume.countDown()
                    future.get(2, TimeUnit.SECONDS)
                    assertInputSubmissionDiagnostic(pendingInputDiagnostic(fixture), true, "OWNER_PENDING", hasCallAge = true)
                }
            }
        }
    }

    @Test
    fun videoInputLossReportsTheStageBeforeReleasingTheRejectedEvent() {
        Fixture().use { fixture ->
            fixture.decoder()
            val codec = fixture.attachCodec()
            fixture.withVideoInputWaiting(codec) { resume ->
                val rejected = mappedMediaEvent()
                val event = Shadow.extract<NativeMediaEvent>(rejected)
                val future =
                    fixture.executor.callControl(5_000L) {
                        val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "videoDecoder")
                        val budget = ReflectionHelpers.getField<Any>(decoder, "budget")
                        val pending = ReflectionHelpers.getField<Any>(budget, "pending")
                        ReflectionHelpers.setField(pending, "maxSamples", 1)
                        val submission = ReflectionHelpers.getField<java.util.ArrayDeque<Any>>(decoder, "inputSubmissions").first
                        ReflectionHelpers.getField<java.util.concurrent.CompletableFuture<*>>(submission, "completed")
                    }
                val released = CountDownLatch(1)
                event.onRelease = {
                    resume.countDown()
                    future.get(5, TimeUnit.SECONDS)
                    released.countDown()
                }
                val filter = ReflectionHelpers.getField<Filter>(fixture.pipeline, "videoFilter")
                deliver(filter, rejected)
                assertTrue(released.await(5, TimeUnit.SECONDS))
                fixture.drain()
                val log = ShadowLog.getLogsForTag(LogTags.TIS).single { it.msg.startsWith("PLAYBACK_INPUT_LOSS ") }
                assertInputSubmissionDiagnostic(log.msg.substringAfter("detail="), false, "CODEC_CALL", hasCallAge = true)
                assertEquals(1, event.releases)
            }
        }
    }

    @Test
    fun videoNativeInputWaitDoesNotDelayConsumedAudioOutput() {
        Fixture().use { fixture ->
            fixture.decoder()
            val videoCodec = fixture.attachCodec()
            val audioCodec = fixture.prepareConsumedAudioOutput()
            fixture.withVideoInputWaiting(videoCodec) {
                fixture.postAudioConsumed()
                assertTrue(
                    Shadow.extract<NativeCodec>(audioCodec).outputReleased.await(2, TimeUnit.SECONDS),
                    "映像native入力の待機中も消費済み音声出力をCodecへ返すこと",
                )
            }
        }
    }

    @Test
    @Config(shadows = [PlaybackMediaSyncReleaseTest.NativeMediaSync::class])
    fun reclaimedOutputReleaseOnlyNotifiesTheCurrentGeneration() {
        checkReclaimedOutputRelease(consumedAudio = true, stale = false)
        checkReclaimedOutputRelease(consumedAudio = false, stale = false)
        checkReclaimedOutputRelease(consumedAudio = false, stale = true)
        checkRejectedAudioRetainsOutputUntilCodecReleaseSucceeds(codecException(MediaCodec.CodecException.ERROR_RECLAIMED, 0))
        checkRejectedAudioRetainsOutputUntilCodecReleaseSucceeds(codecException(-13, 0))
        val invalidOutputState = IllegalStateException("Codecが実行状態にありません")
        checkRejectedAudioRetainsOutputUntilCodecReleaseSucceeds(invalidOutputState)
        for (audio in listOf(false, true)) {
            // Android 15の同期出力返却はEACCESに既定の終端区分を使う。
            checkRejectedDirectOutputRelease(audio, codecException(-13, 0), reclaim = false)
            checkRejectedDirectOutputRelease(audio, codecException(-13, 0), reclaim = true)
            checkRejectedDirectOutputRelease(audio, invalidOutputState, reclaim = false)
            checkRejectedDirectOutputRelease(audio, invalidOutputState, reclaim = false, flags = MediaCodec.BUFFER_FLAG_CODEC_CONFIG)
            checkRejectedDirectOutputRelease(audio, codecException(Int.MIN_VALUE, 0), reclaim = false)
        }
    }

    private fun checkRejectedDirectOutputRelease(
        audio: Boolean,
        failure: IllegalStateException,
        reclaim: Boolean,
        flags: Int = 0,
    ) {
        Fixture().use { fixture ->
            ShadowMediaCodecList.reset()
            fixture.audioSelection()
            fixture.decoder(audio = audio, stopOnFailure = true)
            val codec = fixture.attachCodec(audio = audio)
            val native = Shadow.extract<NativeCodec>(codec)
            val cleanup = ReflectionHelpers.getField<ResourceCleanup>(fixture.pipeline, "resourceCleanup")
            var cleanupAttempts = 0
            var outputAttempts = 0
            fixture.executor.callControl(5_000L) {
                check(
                    !cleanup.release("字幕Filter") {
                        if (++cleanupAttempts == 1) error("字幕Filter本体の初回解放に失敗")
                        if (reclaim) deliverRenderErrorCallback(fixture, codec, MediaCodec.CodecException.ERROR_RECLAIMED)
                    },
                )
            }
            native.onDiscard = { outputAttempts++ }
            native.nextDiscardFailure = failure
            postCodecCallback(codec, 2, 13, MediaCodec.BufferInfo().apply { set(0, 0, 0L, flags) })
            assertTrue(native.outputReleased.await(5, TimeUnit.SECONDS))
            fixture.drain()
            assertEquals(2, cleanupAttempts)
            assertEquals(1, outputAttempts)
            assertTrue(native.releasedIndexes.isEmpty())
            assertEquals(1, native.decoderReleases)
            val expected =
                when {
                    reclaim -> PlaybackPipeline.PlaybackUnavailableReason.CODEC_RESOURCES_RECLAIMED
                    audio && failure !is MediaCodec.CodecException -> PlaybackPipeline.PlaybackUnavailableReason.AUDIO_UNAVAILABLE
                    audio -> PlaybackPipeline.PlaybackUnavailableReason.AUDIO_FALLBACK_REQUIRED
                    else -> PlaybackPipeline.PlaybackUnavailableReason.VIDEO_CODEC_ERROR
                }
            assertEquals(expected, fixture.unavailable.single().reason)
        }
    }

    private fun checkReclaimedOutputRelease(
        consumedAudio: Boolean,
        stale: Boolean,
    ) {
        Fixture().use { fixture ->
            ShadowMediaCodecList.reset()
            fixture.decoder()
            val videoCodec = fixture.attachCodec()
            val codec = if (consumedAudio) fixture.prepareConsumedAudioOutput() else videoCodec
            val native = Shadow.extract<NativeCodec>(codec)
            native.nextDiscardFailure = codecException(MediaCodec.CodecException.ERROR_RECLAIMED, 0)
            if (stale) {
                fixture.executor.callControl(5_000L) { ReflectionHelpers.setField(fixture.pipeline, "playbackGeneration", 8L) }
            }
            if (consumedAudio) {
                fixture.postAudioConsumed()
            } else {
                postCodecCallback(codec, 2, 0, MediaCodec.BufferInfo().apply { set(0, 0, 0L, 0) })
            }
            assertTrue(native.outputReleased.await(5, TimeUnit.SECONDS))
            fixture.drain()
            val cleanup = ReflectionHelpers.getField<ResourceCleanup>(fixture.pipeline, "resourceCleanup")
            if (stale) {
                assertTrue(fixture.unavailable.isEmpty())
                assertFalse(cleanup.hasPending)
                fixture.pipeline.stop()
            } else {
                val failure = fixture.unavailable.single()
                assertEquals(PlaybackPipeline.PlaybackUnavailableReason.CODEC_RESOURCES_RECLAIMED, failure.reason)
                assertEquals(7L, failure.generation)
            }
            assertFalse(cleanup.hasPending)
            assertEquals(1, native.decoderReleases)
            assertTrue(native.releasedIndexes.isEmpty())
        }
    }

    private fun checkRejectedAudioRetainsOutputUntilCodecReleaseSucceeds(outputFailure: IllegalStateException) {
        Fixture().use { fixture ->
            ShadowMediaCodecList.reset()
            fixture.decoder()
            fixture.attachCodec()
            // EACCESが失効させるのは該当indexだけ。Codec回収では別のindexも退役する。
            val errorCode = (outputFailure as? MediaCodec.CodecException)?.errorCode
            val outputCount = if (errorCode == MediaCodec.CodecException.ERROR_RECLAIMED) 2 else 1
            val codec = fixture.prepareConsumedAudioOutput(outputCount)
            val native = Shadow.extract<NativeCodec>(codec)
            var outputAttempts = 0
            native.onDiscard = { outputAttempts++ }
            native.nextDiscardFailure = outputFailure
            native.onDecoderRelease = { if (native.decoderReleases <= 2) error("Codec本体解放に失敗") }
            fixture.postAudioConsumed()
            assertTrue(native.outputReleased.await(5, TimeUnit.SECONDS))
            fixture.drain()
            if (errorCode == null) {
                deliverRenderErrorCallback(fixture, codec, Int.MIN_VALUE)
                fixture.drain()
            }

            val retained = ReflectionHelpers.getField<Map<Int, *>>(fixture.pipeline, "outstandingAudioOutputs")
            assertEquals(outputCount, retained.size)
            assertEquals(1, native.decoderReleases)
            assertTrue(native.releasedIndexes.isEmpty())
            assertEquals(
                PlaybackPipeline.PlaybackUnavailableReason.PLAYBACK_RECOVERY_FAILED,
                fixture.unavailable.single().reason,
            )
            kotlin.test.assertFailsWith<IllegalStateException> { fixture.pipeline.stop() }
            assertEquals(outputCount, retained.size)
            assertEquals(2, native.decoderReleases)
            fixture.pipeline.stop()
            assertTrue(retained.isEmpty())
            assertEquals(3, native.decoderReleases)
            assertEquals(1, outputAttempts)
            assertTrue(native.releasedIndexes.isEmpty())
        }
    }

    @Test
    @Config(shadows = [PlaybackMediaSyncReleaseTest.NativeMediaSync::class])
    fun stoppingVideoLogsOutputReleaseFailureWithoutNotifyingSession() {
        Fixture().use { fixture ->
            fixture.decoder()
            val codec = fixture.attachCodec()
            val native = Shadow.extract<NativeCodec>(codec)
            val sync = MediaSync()
            val nativeSync = Shadow.extract<PlaybackMediaSyncReleaseTest.NativeMediaSync>(sync)
            ReflectionHelpers.setField(fixture.pipeline, "mediaSync", sync)
            nativeSync.playing = true
            val workerEntered = CountDownLatch(1)
            val outputSubmitted = CountDownLatch(1)
            val worker = ReflectionHelpers.getField<Handler>(fixture.pipeline, "videoRenderHandler")
            val failure = IllegalStateException("停止中の映像出力を返却できません")
            var discardAttempts = 0
            native.nextDiscardFailure = failure
            native.onDiscard = { discardAttempts++ }
            try {
                worker.post {
                    workerEntered.countDown()
                    check(nativeSync.workerGate.await(15, TimeUnit.SECONDS))
                }
                assertTrue(workerEntered.await(5, TimeUnit.SECONDS))
                postCodecCallback(codec, 2, 13, MediaCodec.BufferInfo().apply { set(0, 1, 0L, 0) })
                awaitHandler(ReflectionHelpers.getField(fixture.pipeline, "codecCallbackHandler"))
                fixture.executor.executeData { outputSubmitted.countDown() }
                assertTrue(outputSubmitted.await(5, TimeUnit.SECONDS))
                fixture.pipeline.stop()
                awaitHandler(worker)
                fixture.drain()
                val logs = ShadowLog.getLogsForTag(LogTags.TIS).filter { it.throwable === failure }
                assertEquals("native映像bufferの返却に失敗しました index=13", logs.single().msg)
                assertEquals(1, discardAttempts)
                assertEquals(1, native.decoderReleases)
                assertTrue(fixture.unavailable.isEmpty())
            } finally {
                nativeSync.workerGate.countDown()
            }
        }
    }

    @Test
    @Config(shadows = [PlaybackMediaSyncReleaseTest.NativeMediaSync::class])
    fun obsoleteRenderSurfaceHandlesBothCallbackOrdersAndReclaim() {
        val unknown = Int.MIN_VALUE
        val reclaimed = MediaCodec.CodecException.ERROR_RECLAIMED
        val renderFailed = PlaybackPipeline.PlaybackUnavailableReason.VIDEO_OUTPUT_RENDER_FAILED
        val resourcesReclaimed = PlaybackPipeline.PlaybackUnavailableReason.CODEC_RESOURCES_RECLAIMED
        val fatal = PlaybackPipeline.PlaybackUnavailableReason.VIDEO_CODEC_ERROR
        verifyRenderCallback(codecException(-19, 0), unknown, callbackFirst = true, expected = renderFailed)
        verifyRenderCallback(codecException(-19, 0), unknown, callbackFirst = false, expected = renderFailed)
        verifyRenderCallback(codecException(-19, 0), reclaimed, callbackFirst = true, expected = resourcesReclaimed)
        verifyRenderCallback(codecException(reclaimed, 0), reclaimed, callbackFirst = false, expected = resourcesReclaimed)
        verifyRenderCallback(codecException(-13, 0), unknown, callbackFirst = true, expected = fatal)
        verifyRenderCallback(codecException(unknown, 0), unknown, callbackFirst = false, expected = fatal)
        val invalidState = IllegalStateException("Codecが実行状態にありません")
        val recoverable = PlaybackPipeline.PlaybackUnavailableReason.RECOVERABLE_CODEC_ERROR
        verifyRenderCallback(invalidState, -110, callbackFirst = true, expected = recoverable, callbackAction = 2)
        verifyRenderCallback(invalidState, -110, callbackFirst = false, expected = fatal, callbackAction = 2)
        verifyRenderCallback(invalidState, unknown, callbackFirst = false, expected = fatal)
        verifyRenderCallback(null, unknown, callbackFirst = true, expected = fatal)
        verifyRenderWithQueuedInput(reclaimSecond = false)
        verifyRenderWithQueuedInput(reclaimSecond = true)
        verifyRenderWithQueuedInput(reclaimSecond = false, callbackReclaim = true)
        verifyRenderAfterInputStateFailure(codecException(-19, 0), callbackFirst = true, expected = renderFailed)
        verifyRenderAfterInputStateFailure(codecException(-19, 0), callbackFirst = false, expected = renderFailed)
        verifyRenderAfterInputStateFailure(null, callbackFirst = true, expected = fatal)
        verifyRenderAfterInputStateFailure(null, callbackFirst = false, expected = fatal)
        verifyRenderAfterInputStateFailure(codecException(-13, 0), callbackFirst = false, expected = fatal)
        verifyRenderAfterInputStateFailure(codecException(reclaimed, 0), callbackFirst = true, expected = resourcesReclaimed)
        verifyRenderAfterInputStateFailure(codecException(reclaimed, 0), callbackFirst = false, expected = resourcesReclaimed)
        verifyUnstartedRenderAfterInputStateFailure()
        verifyAsyncReclaimBeforeOwner(reclaimAudio = false)
        verifyAsyncReclaimBeforeOwner(reclaimAudio = true)
        verifyAudioReclaimDuringFailure()
        verifyStopReclaimDuringFailure()
    }

    @Suppress("LongMethod")
    private fun verifyRenderWithQueuedInput(
        reclaimSecond: Boolean,
        callbackReclaim: Boolean = false,
    ) {
        Fixture().use { fixture ->
            fixture.decoder()
            val codec = fixture.attachCodec()
            val native = Shadow.extract<NativeCodec>(codec)
            val resumeWorker = CountDownLatch(1)
            val ownerWaiting = CountDownLatch(1)
            val resumeOwner = CountDownLatch(1)
            val sample = mappedMediaEvent()
            val info = MediaCodec.BufferInfo().apply { set(0, 1, 0L, 0) }
            val expectReclaim = reclaimSecond || callbackReclaim
            val callbackHandler = ReflectionHelpers.getField<Handler>(fixture.pipeline, "codecCallbackHandler")
            var rendered = 0
            native.onOutputRelease = {
                check(resumeWorker.await(15, TimeUnit.SECONDS))
                rendered++
                if (rendered == 1) throw codecException(-19, 0)
                if (reclaimSecond) throw codecException(MediaCodec.CodecException.ERROR_RECLAIMED, 0)
            }
            try {
                postCodecCallback(codec, 2, 0, info)
                assertTrue(native.outputReleased.await(5, TimeUnit.SECONDS))
                postCodecCallback(codec, 2, 1, info)
                awaitHandler(callbackHandler)
                val renderSubmitted = CountDownLatch(1)
                fixture.executor.executeData { renderSubmitted.countDown() }
                assertTrue(renderSubmitted.await(5, TimeUnit.SECONDS))
                // 回収通知が先行する条件だけ入力を保留し、通知後の未実行入力が抑止されることも検査する。
                if (expectReclaim) {
                    val input = ReflectionHelpers.getField<Handler>(fixture.pipeline, "videoInputHandler")
                    assertTrue(input.post { check(resumeOwner.await(15, TimeUnit.SECONDS)) })
                }
                deliver(fixture.avFilter(false), sample)
                postCodecCallback(codec, 1, 0, null)
                awaitHandler(callbackHandler)
                val inputSubmitted = CountDownLatch(1)
                fixture.executor.executeData { inputSubmitted.countDown() }
                assertTrue(inputSubmitted.await(5, TimeUnit.SECONDS))
                if (!expectReclaim) {
                    // shadowで出力を保留して、TISが同じCodecの入力呼出しへ配送できること。
                    assertTrue(native.inputQueued.await(5, TimeUnit.SECONDS))
                    assertEquals(0, Shadow.extract<NativeMediaEvent>(sample).releases)
                }
                fixture.executor.executeControl {
                    ownerWaiting.countDown()
                    check(resumeOwner.await(5, TimeUnit.SECONDS))
                }
                assertTrue(ownerWaiting.await(5, TimeUnit.SECONDS))
                if (callbackReclaim) deliverRenderErrorCallback(fixture, codec, MediaCodec.CodecException.ERROR_RECLAIMED)
                resumeWorker.countDown()
                awaitHandler(ReflectionHelpers.getField(fixture.pipeline, "videoRenderHandler"))
                assertEquals(if (callbackReclaim) 1 else 2, rendered)
            } finally {
                resumeWorker.countDown()
                resumeOwner.countDown()
            }
            fixture.drain()
            assertEquals(if (expectReclaim) 1L else 0L, native.inputQueued.count)
            val failure = fixture.unavailable.single()
            val expected =
                if (expectReclaim) {
                    PlaybackPipeline.PlaybackUnavailableReason.CODEC_RESOURCES_RECLAIMED
                } else {
                    PlaybackPipeline.PlaybackUnavailableReason.VIDEO_OUTPUT_RENDER_FAILED
                }
            assertEquals(expected, failure.reason)
            assertEquals(7L, failure.generation)
            assertEquals(1, Shadow.extract<NativeMediaEvent>(sample).releases)
            assertEquals(1, native.decoderReleases)
        }
    }

    private fun verifyRenderAfterInputStateFailure(
        renderFailure: RuntimeException?,
        callbackFirst: Boolean,
        expected: PlaybackPipeline.PlaybackUnavailableReason,
    ) {
        Fixture().use { fixture ->
            fixture.decoder()
            val codec = fixture.attachCodec()
            val native = Shadow.extract<NativeCodec>(codec)
            val renderResume = CountDownLatch(1)
            val sample = mappedMediaEvent()
            val sampleShadow = Shadow.extract<NativeMediaEvent>(sample)
            sampleShadow.onRelease = { renderResume.countDown() }
            native.onInputQueue = { throw IllegalStateException("Codecが実行状態にありません") }
            native.onOutputRelease = {
                check(renderResume.await(15, TimeUnit.SECONDS))
                renderFailure?.let { throw it }
            }
            try {
                postCodecCallback(codec, 2, 0, MediaCodec.BufferInfo().apply { set(0, 1, 0L, 0) })
                assertTrue(native.outputReleased.await(5, TimeUnit.SECONDS))
                if (callbackFirst) {
                    deliverRenderErrorCallback(fixture, codec, Int.MIN_VALUE)
                    fixture.drain()
                    assertTrue(fixture.unavailable.isEmpty())
                }
                // 入力失敗をownerが消費してsampleを返却した後でだけ、描画結果を返す。
                deliver(fixture.avFilter(false), sample)
                postCodecCallback(codec, 1, 0, null)
                awaitHandler(ReflectionHelpers.getField(fixture.pipeline, "codecCallbackHandler"))
                assertTrue(native.inputQueued.await(5, TimeUnit.SECONDS))
                fixture.drain()
                val failure = fixture.unavailable.single()
                assertEquals(expected, failure.reason)
                assertEquals(7L, failure.generation)
                assertEquals(1, sampleShadow.releases)
                assertEquals(1, native.decoderReleases)
                if (!callbackFirst) {
                    // 描画回収・停止通知の後に、旧Codecから遅着したUNKNOWN_ERRORも実際に届ける。
                    deliverRenderErrorCallback(fixture, codec, Int.MIN_VALUE)
                    fixture.drain()
                    assertEquals(failure, fixture.unavailable.single())
                }
            } finally {
                renderResume.countDown()
            }
        }
    }

    private fun verifyUnstartedRenderAfterInputStateFailure() {
        Fixture().use { fixture ->
            fixture.decoder()
            val codec = fixture.attachCodec()
            val native = Shadow.extract<NativeCodec>(codec)
            val sync = MediaSync()
            val nativeSync = Shadow.extract<PlaybackMediaSyncReleaseTest.NativeMediaSync>(sync)
            ReflectionHelpers.setField(fixture.pipeline, "mediaSync", sync)
            val renderHandler = ReflectionHelpers.getField<Handler>(fixture.pipeline, "videoRenderHandler")
            assertTrue(renderHandler.post { check(nativeSync.workerGate.await(15, TimeUnit.SECONDS)) })
            val sample = mappedMediaEvent()
            native.onInputQueue = { throw IllegalStateException("Codecが実行状態にありません") }
            var discarded = 0
            native.onDiscard = {
                discarded++
                throw codecException(-19, 0)
            }
            try {
                postCodecCallback(codec, 2, 0, MediaCodec.BufferInfo().apply { set(0, 1, 0L, 0) })
                awaitHandler(ReflectionHelpers.getField(fixture.pipeline, "codecCallbackHandler"))
                fixture.drain()
                deliver(fixture.avFilter(false), sample)
                postCodecCallback(codec, 1, 0, null)
                assertTrue(native.inputQueued.await(5, TimeUnit.SECONDS))
                fixture.drain()
                // 未開始の描画は停止時flushでworkerへ進み、非描画返却だけを実行する。
                assertEquals(1, discarded)
                assertEquals(1L, native.outputReleased.count)
                assertEquals(PlaybackPipeline.PlaybackUnavailableReason.VIDEO_CODEC_ERROR, fixture.unavailable.single().reason)
                assertEquals(1, Shadow.extract<NativeMediaEvent>(sample).releases)
                assertEquals(1, native.decoderReleases)
            } finally {
                nativeSync.workerGate.countDown()
            }
        }
    }

    private fun verifyAsyncReclaimBeforeOwner(reclaimAudio: Boolean) {
        Fixture().use { fixture ->
            ShadowMediaCodecList.reset()
            fixture.decoder()
            val video = fixture.attachCodec()
            val audio = fixture.prepareConsumedAudioOutput()
            fixture.audioSelection()
            val ownerWaiting = CountDownLatch(1)
            val resumeOwner = CountDownLatch(1)
            fixture.executor.executeControl {
                ownerWaiting.countDown()
                check(resumeOwner.await(5, TimeUnit.SECONDS))
            }
            try {
                assertTrue(ownerWaiting.await(5, TimeUnit.SECONDS))
                val first = if (reclaimAudio) video else audio
                val reclaimed = if (reclaimAudio) audio else video
                val actionCode = if (reclaimAudio) 2 else 0
                postCodecCallback(first, 3, 0, codecException(-13, actionCode))
                postCodecCallback(reclaimed, 3, 0, codecException(MediaCodec.CodecException.ERROR_RECLAIMED, 0))
                awaitHandler(ReflectionHelpers.getField(fixture.pipeline, "codecCallbackHandler"))
                assertEquals(7L, ReflectionHelpers.getField<Long>(fixture.pipeline, "playbackGeneration"))
            } finally {
                resumeOwner.countDown()
            }
            fixture.drain()
            val failure = fixture.unavailable.single()
            assertEquals(7L, failure.generation)
            assertEquals(PlaybackPipeline.PlaybackUnavailableReason.CODEC_RESOURCES_RECLAIMED, failure.reason)
        }
    }

    private fun verifyAudioReclaimDuringFailure() {
        Fixture().use { fixture ->
            ShadowMediaCodecList.reset()
            fixture.decoder()
            val video = fixture.attachCodec()
            val audio = fixture.prepareConsumedAudioOutput()
            fixture.audioSelection()
            val native = Shadow.extract<NativeCodec>(audio)
            var attempts = 0
            native.onDiscard = {
                attempts++
                throw codecException(MediaCodec.CodecException.ERROR_RECLAIMED, 0)
            }
            Shadow.extract<NativeCodec>(video).onOutputRelease = { throw codecException(-19, 0) }
            postCodecCallback(video, 2, 0, MediaCodec.BufferInfo().apply { set(0, 1, 0L, 0) })
            assertTrue(Shadow.extract<NativeCodec>(video).outputReleased.await(5, TimeUnit.SECONDS))
            awaitHandler(ReflectionHelpers.getField(fixture.pipeline, "videoRenderHandler"))
            fixture.drain()
            val failure = fixture.unavailable.single()
            assertEquals(PlaybackPipeline.PlaybackUnavailableReason.CODEC_RESOURCES_RECLAIMED, failure.reason)
            assertEquals(7L, failure.generation)
            assertEquals(1, attempts)
            assertEquals(1, native.decoderReleases)
            assertFalse(ReflectionHelpers.getField<ResourceCleanup>(fixture.pipeline, "resourceCleanup").hasPending)
        }
    }

    private fun verifyStopReclaimDuringFailure() {
        Fixture().use { fixture ->
            ShadowMediaCodecList.reset()
            fixture.decoder()
            val codec = fixture.attachCodec()
            val native = Shadow.extract<NativeCodec>(codec)
            val reclaimed = codecException(MediaCodec.CodecException.ERROR_RECLAIMED, 0)
            var stops = 0
            native.onDecoderStop = {
                stops++
                throw reclaimed
            }
            // 回収callbackを送らず、停止の同期例外でのみ回収を知らせる。
            postCodecCallback(codec, 3, 0, codecException(Int.MIN_VALUE, 2))
            awaitHandler(ReflectionHelpers.getField(fixture.pipeline, "codecCallbackHandler"))
            fixture.drain()
            val failure = fixture.unavailable.single()
            assertEquals(PlaybackPipeline.PlaybackUnavailableReason.CODEC_RESOURCES_RECLAIMED, failure.reason)
            assertEquals(reclaimed.diagnosticInfo, failure.detail)
            assertEquals(7L, failure.generation)
            assertEquals(1, stops)
            assertEquals(1, native.decoderReleases)
        }
    }

    @Suppress("LongMethod")
    private fun verifyRenderCallback(
        renderFailure: RuntimeException?,
        callbackCode: Int,
        callbackFirst: Boolean,
        expected: PlaybackPipeline.PlaybackUnavailableReason,
        callbackAction: Int = 0,
    ) {
        Fixture().use { fixture ->
            ShadowMediaCodecList.reset()
            fixture.decoder()
            val codec = fixture.attachCodec()
            val native = Shadow.extract<NativeCodec>(codec)
            val renderResume = CountDownLatch(1)
            native.onOutputRelease = {
                check(renderResume.await(5, TimeUnit.SECONDS))
                renderFailure?.let { throw it }
            }
            // 返却済みindexへ誤って触れた場合は試験で検知する。
            native.nextDiscardFailure = codecException(-13, 0)
            postCodecCallback(codec, 2, 0, MediaCodec.BufferInfo().apply { set(0, 1, 0L, 0) })
            try {
                assertTrue(native.outputReleased.await(5, TimeUnit.SECONDS))
                if (callbackFirst) deliverRenderErrorCallback(fixture, codec, callbackCode, callbackAction)
                if (callbackFirst && callbackCode == Int.MIN_VALUE) fixture.drain()
            } finally {
                renderResume.countDown()
            }
            awaitHandler(ReflectionHelpers.getField(fixture.pipeline, "videoRenderHandler"))
            fixture.drain()
            if (!callbackFirst) {
                deliverRenderErrorCallback(fixture, codec, callbackCode, callbackAction)
                fixture.drain()
            }
            val failure = fixture.unavailable.single()
            assertEquals(expected, failure.reason)
            assertEquals(7L, failure.generation)
            assertEquals(1, native.decoderReleases)
            assertTrue(native.releasedIndexes.isEmpty())
            assertEquals(-13, (native.nextDiscardFailure as? MediaCodec.CodecException)?.errorCode)
        }
    }

    private fun deliverRenderErrorCallback(
        fixture: Fixture,
        codec: MediaCodec,
        code: Int,
        action: Int = 0,
    ) {
        postCodecCallback(codec, 3, 0, codecException(code, action))
        awaitHandler(ReflectionHelpers.getField(fixture.pipeline, "codecCallbackHandler"))
    }

    private fun awaitHandler(handler: Handler) {
        val completed = CountDownLatch(1)
        check(handler.post { completed.countDown() })
        assertTrue(completed.await(5, TimeUnit.SECONDS))
    }

    @Test
    fun consumedAudioOutputReturnsWithoutVideoNativeInputWait() {
        Fixture().use { fixture ->
            fixture.decoder()
            val videoCodec = fixture.attachCodec()
            val audioCodec = fixture.prepareConsumedAudioOutput()
            deliver(fixture.avFilter(false), mappedMediaEvent())
            postCodecCallback(videoCodec, 1, 0, null)
            assertTrue(Shadow.extract<NativeCodec>(videoCodec).inputQueued.await(5, TimeUnit.SECONDS))
            fixture.postAudioConsumed()
            assertTrue(Shadow.extract<NativeCodec>(audioCodec).outputReleased.await(2, TimeUnit.SECONDS))
            fixture.drain()
            assertTrue(ReflectionHelpers.getField<Map<Int, Any>>(fixture.pipeline, "outstandingAudioOutputs").isEmpty())
        }
    }

    @Suppress("LongMethod")
    @Config(shadows = [PcmMediaSync::class])
    @Test
    fun audioOutputLimitsReturnRejectedConsumedAndStoppedIndexesOnce() {
        for ((size, accepted) in listOf(4096 to 192, 128 * 1024 to 96)) {
            Fixture().use { fixture ->
                fixture.decoder(audio = true)
                val codec = fixture.attachCodec(audio = true)
                val native = Shadow.extract<NativeCodec>(codec)
                val sync = MediaSync()
                val pcm = Shadow.extract<PcmMediaSync>(sync)
                ReflectionHelpers.setField(fixture.pipeline, "mediaSync", sync)
                val block = ReflectionHelpers.callConstructor(MediaCodec.LinearBlock::class.java)
                Shadow.extract<NativeLinearBlock>(block).data = ByteArray(size)
                native.outputBlock = block
                val callbackHandler = ReflectionHelpers.getField<Handler>(fixture.pipeline, "codecCallbackHandler")

                var ptsUs = 0L

                fun produce(index: Int) {
                    val info = MediaCodec.BufferInfo().apply { set(0, size, ptsUs, 0) }
                    ptsUs += 20_000L
                    postCodecCallback(codec, 2, index, info)
                }

                fun drainCallbacks() {
                    val delivered = CountDownLatch(1)
                    callbackHandler.post { delivered.countDown() }
                    assertTrue(delivered.await(5, TimeUnit.SECONDS))
                    fixture.drain()
                }

                ShadowLog.clear()
                // MediaSyncの消費を3回のバーストの各終端まで遅らせる。
                repeat(3) { burst ->
                    repeat(8) { produce(accepted + 2 + burst * 8 + it) }
                    drainCallbacks()
                    val ids = pcm.queued.toList()
                    assertEquals(8, ids.size)
                    fixture.executor.callControl(5_000L) {
                        ids.forEach { fixture.invoke("onAudioBufferConsumedOnPlaybackExecutor", sync, 7L, it) }
                    }
                    assertEquals(8, native.releasedIndexes.size)
                    native.releasedIndexes.clear()
                    pcm.queued.clear()
                }

                repeat(accepted + 1, ::produce)
                drainCallbacks()
                assertEquals(accepted, pcm.queued.size)
                assertEquals(listOf(accepted), native.releasedIndexes)
                val rejection =
                    ShadowLog.getLogsForTag(LogTags.TIS).single { it.msg.startsWith("PLAYBACK_PCM_OUTPUT_BUDGET_REJECT ") }.msg
                assertTrue("generation=7 " in rejection && "ptsUs=${ptsUs - 20_000L} " in rejection)
                assertTrue("outstandingCount=$accepted outstandingBytes=${accepted.toLong() * size} " in rejection)
                assertTrue("deadlineReached=false" in rejection)

                val firstId = pcm.queued.first()
                fixture.executor.callControl(5_000L) {
                    repeat(2) {
                        fixture.invoke("onAudioBufferConsumedOnPlaybackExecutor", sync, 7L, firstId)
                    }
                }
                assertEquals(listOf(accepted, 0), native.releasedIndexes)
                produce(accepted + 1)
                drainCallbacks()
                assertEquals(accepted + 1, pcm.queued.size)
                assertEquals(listOf(accepted, 0), native.releasedIndexes)
                fixture.pipeline.stop()
                assertEquals((0..accepted + 1).toList(), native.releasedIndexes.sorted())
            }
        }
    }

    @Suppress("UNUSED_PARAMETER")
    @Implements(MediaSync::class)
    class PcmMediaSync {
        val queued = mutableListOf<Int>()

        @Implementation(methodName = "__constructor__")
        private fun construct() = Unit

        @Implementation
        fun queueAudio(
            buffer: ByteBuffer,
            bufferId: Int,
            presentationTimeUs: Long,
        ) {
            assertTrue(buffer.hasRemaining())
            queued += bufferId
        }

        @Implementation
        fun flush() = Unit

        @Implementation
        fun setSurface(surface: Surface?) = Unit

        @Implementation
        fun release() = Unit
    }

    @Test
    fun earlyInputIndexReturnDoesNotReleaseSampleInsideNativeQueue() {
        Fixture().use { fixture ->
            fixture.decoder()
            val codec = fixture.attachCodec()
            val sample = mappedMediaEvent()
            val native = Shadow.extract<NativeMediaEvent>(sample)
            val entered = CountDownLatch(1)
            val resume = CountDownLatch(1)
            val released = CountDownLatch(1)
            native.onRelease = { released.countDown() }
            Shadow.extract<NativeCodec>(codec).onInputQueue = {
                postCodecCallback(codec, 1, 0, null)
                entered.countDown()
                check(resume.await(15, TimeUnit.SECONDS))
            }
            try {
                deliver(fixture.avFilter(false), sample)
                postCodecCallback(codec, 1, 0, null)
                assertTrue(entered.await(5, TimeUnit.SECONDS))
                val callbackDelivered = CountDownLatch(1)
                ReflectionHelpers
                    .getField<android.os.Handler>(fixture.pipeline, "codecCallbackHandler")
                    .post { callbackDelivered.countDown() }
                assertTrue(callbackDelivered.await(5, TimeUnit.SECONDS))
                fixture.executor.callControl(5_000L) { assertEquals(0, native.releases) }
                resume.countDown()
                assertTrue(released.await(5, TimeUnit.SECONDS))
                fixture.drain()
                assertEquals(1, native.releases)
            } finally {
                resume.countDown()
            }
        }
    }

    // デコーダ選択を成功させ、MediaCodec生成が同期例外を返すAndroid境界だけを制御する。
    @Implements(MediaCodecList::class)
    class AvailableDecoder : ShadowMediaCodecList() {
        @Implementation
        fun findDecoderForFormat(format: MediaFormat): String = requireNotNull(format.getString(MediaFormat.KEY_MIME))
    }

    @Implements(MediaCodec::class)
    class FailingDecoder private constructor() {
        companion object {
            lateinit var failure: MediaCodec.CodecException

            @JvmStatic
            @Implementation
            @Suppress("UNUSED_PARAMETER")
            fun createByCodecName(name: String): MediaCodec = throw failure
        }
    }

    private fun codecException(
        errorCode: Int,
        actionCode: Int,
    ): MediaCodec.CodecException =
        ReflectionHelpers.callConstructor(
            MediaCodec.CodecException::class.java,
            ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, errorCode),
            ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, actionCode),
            ReflectionHelpers.ClassParameter.from(String::class.java, "デコーダ障害の注入"),
        )

    @Test
    @Config(shadows = [AvailableDecoder::class, FailingDecoder::class, PlaybackStartupCleanupTest.NativeMediaSync::class])
    fun synchronousCodecCreationFailurePreservesRecoveryPolicy() {
        // Android 15のnative_setupはNO_MEMORYをACTION_CODE_TRANSIENTで通知する。
        FailingDecoder.failure = codecException(MediaCodec.CodecException.ERROR_INSUFFICIENT_RESOURCE, 1)
        for (audio in listOf(false, true)) {
            checkCodecStartupFailure(audio, PlaybackPipeline.PlaybackUnavailableReason.RECOVERABLE_CODEC_ERROR)
        }
    }

    @Test
    @Config(shadows = [AvailableDecoder::class, PlaybackStartupCleanupTest.NativeMediaSync::class])
    fun synchronousCodecStartFailureReleasesDecoderAndReportsTerminalPolicy() {
        for (audio in listOf(false, true)) {
            val mime = if (audio) MediaFormat.MIMETYPE_AUDIO_MPEG else MediaFormat.MIMETYPE_VIDEO_MPEG2
            registerTestDecoder(mime, audio, PlaybackPipeline.VideoCodecKind.MPEG2)
            // Android 15のnative_startはNO_MEMORYを既定の終端エラーとして通知する。
            NativeCodec.startFailure = codecException(MediaCodec.CodecException.ERROR_INSUFFICIENT_RESOURCE, 0)
            try {
                val expected =
                    if (audio) {
                        PlaybackPipeline.PlaybackUnavailableReason.AUDIO_FALLBACK_REQUIRED
                    } else {
                        PlaybackPipeline.PlaybackUnavailableReason.VIDEO_CODEC_ERROR
                    }
                checkCodecStartupFailure(audio, expected)
                assertEquals(1, requireNotNull(NativeCodec.failedStart).decoderReleases)
            } finally {
                NativeCodec.startFailure = null
                NativeCodec.failedStart = null
            }
        }
    }

    @Test
    fun asynchronousRecoverableCodecErrorUsesRecoveryPolicy() {
        for (audio in listOf(false, true)) {
            Fixture().use { fixture ->
                ShadowMediaCodecList.reset()
                fixture.decoder(audio = audio)
                val codec = fixture.attachCodec(audio = audio)
                // Android 15のCB_ERRORはnativeのactionCodeをCallback.onErrorに渡す。
                postCodecCallback(codec, 3, 0, codecException(-1, 2))
                val delivered = CountDownLatch(1)
                ReflectionHelpers
                    .getField<Handler>(fixture.pipeline, "codecCallbackHandler")
                    .post { delivered.countDown() }
                assertTrue(delivered.await(5, TimeUnit.SECONDS))
                fixture.drain()
                assertEquals(
                    listOf(PlaybackPipeline.PlaybackUnavailableReason.RECOVERABLE_CODEC_ERROR),
                    fixture.unavailable.map { it.reason },
                )
                assertEquals(1, Shadow.extract<NativeCodec>(codec).decoderReleases)
            }
        }
    }

    private fun checkCodecStartupFailure(
        audio: Boolean,
        expected: PlaybackPipeline.PlaybackUnavailableReason,
    ) {
        Fixture().use { fixture ->
            val original = fixture.audioSelection()
            val selection = original.copy(video = original.video!!.copy(streamType = 2), audio = original.audio!!.copy(streamType = 3))
            val channel = ReflectionHelpers.getField<TunerController.ResolvedChannel>(fixture.pipeline, "activeChannel")
            fixture.codecTexture = SurfaceTexture(0)
            fixture.codecSurface = Surface(fixture.codecTexture)
            fixture.pipeline.setSurface(fixture.codecSurface)
            val start = fixture.pipeline.start(fixture.tuner, channel, selection)
            assertTrue(start.firstFramePending && start.startedAudio, start.toString())
            val filter = ReflectionHelpers.getField<Filter>(fixture.pipeline, if (audio) "audioFilter" else "videoFilter")
            val header =
                if (audio) {
                    byteArrayOf(0xff.toByte(), 0xfb.toByte(), 0x90.toByte(), 0x64)
                } else {
                    byteArrayOf(0, 0, 1, 0xb3.toByte(), 0x78, 0x04, 0x38, 0x34)
                }
            val sample = mediaEvent(header.size.toLong())
            val block = ReflectionHelpers.callConstructor(MediaCodec.LinearBlock::class.java)
            Shadow.extract<NativeLinearBlock>(block).data = header
            Shadow.extract<NativeMediaEvent>(sample).block = block
            deliver(filter, sample)
            fixture.drain()
            val unavailable = fixture.unavailable.single()
            assertEquals(expected, unavailable.reason)
            assertEquals(start.generation, unavailable.generation)
        }
    }

    @Test
    fun failedNativeVideoInputReleasesSampleAndReportsDecoderFailure() {
        checkFailedVideoInput(IllegalStateException("模擬native入力失敗"), PlaybackPipeline.PlaybackUnavailableReason.VIDEO_CODEC_ERROR)
        checkFailedVideoInput(
            codecException(MediaCodec.CodecException.ERROR_RECLAIMED, 0),
            PlaybackPipeline.PlaybackUnavailableReason.CODEC_RESOURCES_RECLAIMED,
        )
    }

    private fun checkFailedVideoInput(
        failure: RuntimeException,
        expected: PlaybackPipeline.PlaybackUnavailableReason,
    ) {
        Fixture().use { fixture ->
            fixture.decoder()
            val codec = fixture.attachCodec()
            val sample = mappedMediaEvent()
            val released = CountDownLatch(1)
            Shadow.extract<NativeMediaEvent>(sample).onRelease = { released.countDown() }
            Shadow.extract<NativeCodec>(codec).onInputQueue = {
                postCodecCallback(codec, 1, 0, null)
                throw failure
            }
            deliver(fixture.avFilter(false), sample)
            postCodecCallback(codec, 1, 0, null)
            assertTrue(released.await(5, TimeUnit.SECONDS))
            fixture.drain()
            assertEquals(1, Shadow.extract<NativeMediaEvent>(sample).releases)
            assertEquals(listOf(expected), fixture.unavailable.map { it.reason })
        }
    }

    @Test
    @Config(shadows = [PlaybackMediaSyncReleaseTest.NativeMediaSync::class])
    fun videoInputFailureRetainsCodecAndQueuedSampleUntilSyncReleaseRetry() = checkInputFailureWithPendingSyncRelease(false)

    @Test
    @Config(shadows = [PlaybackMediaSyncReleaseTest.NativeMediaSync::class])
    fun audioInputFailureRetainsCodecAndQueuedSampleUntilSyncReleaseRetry() = checkInputFailureWithPendingSyncRelease(true)

    private fun checkInputFailureWithPendingSyncRelease(audio: Boolean) {
        Fixture().use { fixture ->
            fixture.decoder(audio = audio, stopOnFailure = true)
            val codec = fixture.attachCodec(audio = audio)
            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, if (audio) "audioDecoder" else "videoDecoder")
            val sync = MediaSync()
            val nativeSync = Shadow.extract<PlaybackMediaSyncReleaseTest.NativeMediaSync>(sync)
            ReflectionHelpers.setField(fixture.pipeline, "mediaSync", sync)
            val filter = fixture.avFilter(audio)
            val retained = mappedMediaEvent()
            deliver(filter, retained)
            postCodecCallback(codec, 1, 0, null)
            assertTrue(Shadow.extract<NativeCodec>(codec).inputQueued.await(5, TimeUnit.SECONDS))
            fixture.drain()
            assertEquals(0, Shadow.extract<NativeMediaEvent>(retained).releases)
            nativeSync.failNextFlush = true
            nativeSync.failNextRelease = true
            Shadow.extract<NativeCodec>(codec).onInputQueue = { error("模擬入力失敗") }
            postCodecCallback(codec, 1, 1, null)
            val callbackDelivered = CountDownLatch(1)
            ReflectionHelpers.getField<Handler>(fixture.pipeline, "codecCallbackHandler").post { callbackDelivered.countDown() }
            assertTrue(callbackDelivered.await(5, TimeUnit.SECONDS))
            fixture.drain()
            deliver(filter, mappedMediaEvent())
            fixture.drain()
            assertTrue(ReflectionHelpers.getField<MediaCodec?>(decoder, "codec") === codec)
            assertEquals(0, Shadow.extract<NativeMediaEvent>(retained).releases)
            assertTrue(ReflectionHelpers.getField<ResourceCleanup>(fixture.pipeline, "resourceCleanup").hasPending)
            assertTrue(fixture.unavailable.any { it.reason == PlaybackPipeline.PlaybackUnavailableReason.PLAYBACK_RECOVERY_FAILED })
            fixture.pipeline.stop()
            assertEquals(1, Shadow.extract<NativeMediaEvent>(retained).releases)
            assertFalse(ReflectionHelpers.getField<ResourceCleanup>(fixture.pipeline, "resourceCleanup").hasPending)
        }
    }

    @Test
    @Config(shadows = [PlaybackMediaSyncReleaseTest.NativeMediaSync::class])
    fun stopFlushesSyncAndWaitsForNativeInputBeforeReleasingSample() {
        checkVideoInputStop(nativeStarted = true)
    }

    @Test
    @Config(shadows = [PlaybackMediaSyncReleaseTest.NativeMediaSync::class])
    fun stopCancelsVideoInputStillWaitingForWorker() {
        checkVideoInputStop(nativeStarted = false)
    }

    private fun checkVideoInputStop(nativeStarted: Boolean) {
        Fixture().use { fixture ->
            fixture.decoder()
            val codec = fixture.attachCodec()
            val sync = MediaSync()
            val nativeSync = Shadow.extract<PlaybackMediaSyncReleaseTest.NativeMediaSync>(sync)
            ReflectionHelpers.setField(fixture.pipeline, "mediaSync", sync)
            nativeSync.playing = true
            val samples = List(3) { mappedMediaEvent() }
            val nativeEvent = Shadow.extract<NativeMediaEvent>(samples.first())
            var calls = 0
            val entered = CountDownLatch(1)
            val resume = nativeSync.workerGate
            Shadow.extract<NativeCodec>(codec).onInputQueue = {
                calls++
                entered.countDown()
                check(resume.await(15, TimeUnit.SECONDS))
                assertEquals(0, nativeEvent.releases)
                assertFalse("release" in nativeSync.events)
                assertTrue(nativeSync.playing)
            }
            try {
                if (!nativeStarted) {
                    ReflectionHelpers.getField<android.os.Handler>(fixture.pipeline, "videoInputHandler").post {
                        entered.countDown()
                        check(resume.await(15, TimeUnit.SECONDS))
                    }
                    assertTrue(entered.await(5, TimeUnit.SECONDS))
                }
                val filter = fixture.avFilter(false)
                deliver(filter, samples.toTypedArray())
                postCodecCallback(codec, 1, 0, null)
                reserveOtherVideoIndexes(fixture, codec)
                fixture.executor.callControl(5_000L) {
                    val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "videoDecoder")
                    assertEquals(3, ReflectionHelpers.getField<java.util.ArrayDeque<Any>>(decoder, "inputSubmissions").size)
                    if (!nativeStarted) {
                        assertInputSubmissionDiagnostic(pendingInputDiagnostic(fixture), false, "WORKER_PENDING", hasCallAge = false)
                    }
                }
                if (nativeStarted) {
                    assertTrue(entered.await(5, TimeUnit.SECONDS))
                    fixture.executor.callControl(10_000L) { fixture.pipeline.stop() }
                } else {
                    stopWhileFilterClosing(fixture, filter, resume)
                }
                samples.forEach { assertEquals(1, Shadow.extract<NativeMediaEvent>(it).releases) }
                assertEquals(if (nativeStarted) 1 else 0, calls)
                assertTrue("release" in nativeSync.events)
                assertEquals(if (nativeStarted) 0L else 1L, Shadow.extract<NativeCodec>(codec).inputQueued.count)
            } finally {
                resume.countDown()
            }
        }
    }

    private fun stopWhileFilterClosing(
        fixture: Fixture,
        filter: Filter,
        resume: CountDownLatch,
    ) {
        val (closing, allowClose) = Shadow.extract<NativeFilter>(filter).blockNextReclamation(afterClear = false)
        val stopped = java.util.concurrent.CompletableFuture<Unit>()
        fixture.executor.executeControl {
            runCatching { fixture.pipeline.stop() }
                .onSuccess { stopped.complete(Unit) }
                .onFailure { stopped.completeExceptionally(it) }
        }
        try {
            assertTrue(closing.await(5, TimeUnit.SECONDS))
            // MediaSync flushより前に、未実行の全予約をworkerへ通す。
            resume.countDown()
            awaitHandler(ReflectionHelpers.getField(fixture.pipeline, "videoInputHandler"))
        } finally {
            allowClose.countDown()
        }
        stopped.get(10, TimeUnit.SECONDS)
    }

    @Test
    @Config(shadows = [PlaybackMediaSyncReleaseTest.NativeMediaSync::class])
    fun lateInputCallbackAfterStopTimeoutKeepsSampleUntilStopRetry() {
        Fixture().use { fixture ->
            fixture.decoder()
            val codec = fixture.attachCodec()
            val sync = MediaSync()
            val nativeSync = Shadow.extract<PlaybackMediaSyncReleaseTest.NativeMediaSync>(sync)
            ReflectionHelpers.setField(fixture.pipeline, "mediaSync", sync)
            val sample = mappedMediaEvent()
            val nativeEvent = Shadow.extract<NativeMediaEvent>(sample)
            val entered = CountDownLatch(1)
            val resume = CountDownLatch(1)
            Shadow.extract<NativeCodec>(codec).onInputQueue = {
                entered.countDown()
                check(resume.await(15, TimeUnit.SECONDS))
                postCodecCallback(codec, 1, 0, null)
            }
            try {
                deliver(fixture.avFilter(false), sample)
                postCodecCallback(codec, 1, 0, null)
                assertTrue(entered.await(5, TimeUnit.SECONDS))
                fixture.executor.callControl(10_000L) {
                    kotlin.test.assertFailsWith<IllegalStateException> { fixture.pipeline.stop() }
                }
                assertEquals(0, nativeEvent.releases)
                assertFalse("release" in nativeSync.events)
                resume.countDown()
                for (handler in listOf("videoInputHandler", "codecCallbackHandler")) {
                    val completed = CountDownLatch(1)
                    ReflectionHelpers
                        .getField<android.os.Handler>(fixture.pipeline, handler)
                        .post { completed.countDown() }
                    assertTrue(completed.await(5, TimeUnit.SECONDS))
                }
                fixture.executor.callControl(5_000L) {
                    assertFalse(ReflectionHelpers.getField<Boolean>(fixture.pipeline, "videoInputQueued"))
                    assertEquals(0, nativeEvent.releases)
                    fixture.pipeline.stop()
                }
                assertEquals(1, nativeEvent.releases)
                assertTrue("release" in nativeSync.events)
            } finally {
                resume.countDown()
            }
        }
    }

    private fun pendingInputDiagnostic(fixture: Fixture): String {
        val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "videoDecoder")
        val submission = ReflectionHelpers.getField<java.util.ArrayDeque<Any>>(decoder, "inputSubmissions").first
        val sample = ReflectionHelpers.getField<Any>(submission, "sample")
        val budgetType = PlaybackPipeline::class.java.declaredClasses.single { it.simpleName == "QueueBudget" }
        val budget =
            budgetType.declaredConstructors
                .single()
                .apply { isAccessible = true }
                .newInstance(Long.MAX_VALUE, 1)
        return decoder.javaClass.superclass
            .getDeclaredMethod("pendingInputDiagnostic", sample.javaClass, budgetType)
            .apply { isAccessible = true }
            .invoke(decoder, sample, budget) as String
    }

    private fun assertInputSubmissionDiagnostic(
        detail: String,
        done: Boolean,
        stage: String,
        hasCallAge: Boolean,
    ) {
        val fields = detail.split(' ').drop(1).associate { it.substringBefore('=') to it.substringAfter('=') }
        assertEquals(done.toString(), fields["submissionDone"])
        assertEquals(stage, fields["submissionStage"])
        if (hasCallAge) {
            assertTrue((fields["codecCallAgeNs"]?.toLongOrNull() ?: -1L) >= 0L)
        } else {
            assertEquals("null", fields["codecCallAgeNs"])
        }
    }

    private fun Fixture.withVideoInputWaiting(
        codec: MediaCodec,
        action: (CountDownLatch) -> Unit,
    ) {
        val entered = CountDownLatch(1)
        val resume = CountDownLatch(1)
        Shadow.extract<NativeCodec>(codec).onInputQueue = {
            entered.countDown()
            // 製品の期限ではなく、異常時にも模擬nativeを終了させるfixtureの上限。
            check(resume.await(15, TimeUnit.SECONDS)) { "模擬native入力の解除が行われなかった" }
        }
        try {
            deliver(avFilter(false), mappedMediaEvent())
            postCodecCallback(codec, 1, 0, null)
            assertTrue(entered.await(5, TimeUnit.SECONDS), "本番の入力経路がnative境界へ到達すること")
            action(resume)
        } finally {
            resume.countDown()
            drain()
        }
    }

    private fun Fixture.prepareConsumedAudioOutput(outputCount: Int = 1): MediaCodec {
        decoder(audio = true)
        // 映像Codec作成時の一覧キャッシュを破棄してから音声Codecを登録する。
        ShadowMediaCodecList.reset()
        val codec = attachCodec(audio = true)
        armCompatibilityAvailability(7L)
        // MediaSyncが保持しているPCMの所有だけを準備し、返却処理は本番経路を通す。
        val owner = ReflectionHelpers.getField<Any>(pipeline, "audioDecoder")
        val reclaimed = ReflectionHelpers.getField<Any>(owner, "codecReclaimed")
        val constructor =
            PlaybackPipeline::class.java.declaredClasses
                .single { it.simpleName == "AudioOutput" }
                .declaredConstructors
                .single()
                .apply { isAccessible = true }
        executor.callControl(5_000L) {
            val outputs = ReflectionHelpers.getField<MutableMap<Int, Any>>(pipeline, "outstandingAudioOutputs")
            repeat(outputCount) { index ->
                outputs[32 + index] =
                    constructor.newInstance(
                        codec,
                        reclaimed,
                        index * 8,
                        ReflectionHelpers.callConstructor(MediaCodec.OutputFrame::class.java),
                        ReflectionHelpers.callConstructor(MediaCodec.LinearBlock::class.java),
                        ByteBuffer.allocate(4),
                        4,
                        0L,
                    )
            }
        }
        return codec
    }

    private fun Fixture.postAudioConsumed() {
        // MediaSync callbackのowner引渡し境界から検査する。native callback発火自体は模擬しない。
        invoke("enqueuePlaybackAction", {
            invoke("onAudioBufferConsumedOnPlaybackExecutor", requireNotNull(availabilitySync), 7L, 32)
            Unit
        })
    }

    private fun availabilityLogMessages(): List<String> =
        ShadowLog
            .getLogsForTag(LogTags.TIS)
            .map { it.msg }
            .filter { it.startsWith("VIDEO_AVAILABILITY_COMMITTED inputId=admission-test ") }

    private fun Fixture.attachCodec(
        audio: Boolean = false,
        videoKind: PlaybackPipeline.VideoCodecKind = PlaybackPipeline.VideoCodecKind.AVC,
    ): MediaCodec {
        val codecName = if (audio) "maleicacid.test.mpeg.decoder" else "maleicacid.test.${videoKind.name.lowercase()}.decoder"
        registerTestDecoder(codecName, audio, videoKind)
        val decoder = ReflectionHelpers.getField<Any>(pipeline, if (audio) "audioDecoder" else "videoDecoder")
        if (!audio) {
            val texture = SurfaceTexture(0)
            val surface = Surface(texture)
            ReflectionHelpers.setField(decoder, "outputSurface", surface)
            codecSurface = surface
            codecTexture = texture
            // このfixtureの出力callback試験は起動済み再生を扱う。pause中の試験は別fixtureで行う。
            ReflectionHelpers.setField(pipeline, "mediaSyncStarted", true)
        }
        val method =
            decoder.javaClass.superclass
                .getDeclaredMethod("createBlockModelDecoder", MediaFormat::class.java)
                .apply { isAccessible = true }
        val format =
            if (audio) {
                MediaFormat.createAudioFormat(MediaFormat.MIMETYPE_AUDIO_MPEG, 44_100, 2)
            } else {
                MediaFormat.createVideoFormat(videoKind.mime, 32, 32)
            }
        val codec = method.invoke(decoder, format) as MediaCodec
        ReflectionHelpers.setField(decoder, "codec", codec)
        return codec
    }

    private fun registerTestDecoder(
        codecName: String,
        audio: Boolean,
        videoKind: PlaybackPipeline.VideoCodecKind,
        hevcProfile: Int = MediaCodecInfo.CodecProfileLevel.HEVCProfileMain,
    ) {
        val caps =
            if (audio) {
                MediaFormat.createAudioFormat(MediaFormat.MIMETYPE_AUDIO_MPEG, 44_100, 2)
            } else {
                MediaFormat.createVideoFormat(videoKind.mime, 4096, 4096)
            }
        val capabilityBuilder =
            MediaCodecInfoBuilder.CodecCapabilitiesBuilder
                .newBuilder()
                .setMediaFormat(caps)
        if (!audio) {
            capabilityBuilder.setColorFormats(
                intArrayOf(MediaCodecInfo.CodecCapabilities.COLOR_FormatYUV420Flexible),
            )
        }
        if (videoKind == PlaybackPipeline.VideoCodecKind.HEVC && !audio) {
            capabilityBuilder.setProfileLevels(
                arrayOf(
                    MediaCodecInfo.CodecProfileLevel().apply {
                        profile = hevcProfile
                        level = MediaCodecInfo.CodecProfileLevel.HEVCMainTierLevel41
                    },
                ),
            )
        }
        val codecInfo =
            MediaCodecInfoBuilder
                .newBuilder()
                .setName(codecName)
                .setCapabilities(capabilityBuilder.build())
                .build()
        ShadowMediaCodecList.addCodec(codecInfo)
    }

    private fun returnCodecInputAndAwaitEventRelease(
        codec: MediaCodec,
        event: MediaEvent,
    ) {
        val released = CountDownLatch(1)
        Shadow.extract<NativeMediaEvent>(event).onRelease = { released.countDown() }
        postCodecCallback(codec, 1, 0, null)
        // CodecのHandlerからownerへ届く前に、ownerだけのdrainが完了し得る。
        assertTrue(released.await(5, TimeUnit.SECONDS), "返却されたコーデック入力はMediaEventを解放する必要があります")
    }

    private fun postCodecCallback(
        codec: MediaCodec,
        kind: Int,
        index: Int,
        info: Any?,
    ) {
        ReflectionHelpers.callInstanceMethod<Unit>(
            codec,
            "postEventFromNative",
            ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, 1),
            ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, kind),
            ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, index),
            ReflectionHelpers.ClassParameter.from(Any::class.java, info),
        )
    }

    private inner class Fixture : AutoCloseable {
        val pipeline = PlaybackPipeline("admission-test", null)
        val executor = ReflectionHelpers.getField<LifecycleSerialExecutor>(pipeline, "executor")
        val tuner = Tuner(RuntimeEnvironment.getApplication(), null, 0)
        val failures = mutableListOf<Pair<PlaybackPipeline.PlaybackUnavailableReason, String>>()
        val unavailable = mutableListOf<PlaybackPipeline.PlaybackUnavailable>()
        val captionPayloads = mutableListOf<ByteArray>()
        val available = mutableListOf<Long>()
        var codecSurface: Surface? = null
        var codecTexture: SurfaceTexture? = null
        var captionDiscontinuities = 0

        init {
            ReflectionHelpers.setField(pipeline, "playbackGeneration", 7L)
            ReflectionHelpers.setField(pipeline, "onVideoAvailable", { generation: Long ->
                available += generation
            })
            ReflectionHelpers.setField(
                pipeline,
                "onVideoUnavailable",
                { failure: PlaybackPipeline.PlaybackUnavailable -> unavailable += failure },
            )
            ReflectionHelpers.setField(pipeline, "onSubtitleContinuityLost", { _: Long, _: String, _: PlaybackPipeline.CaptionInput ->
                captionDiscontinuities++
            })
            ReflectionHelpers.setField(
                pipeline,
                "onSubtitlePes",
                { _: Long, _: String, _: PlaybackPipeline.CaptionInput, payload: ByteArray, _: Any -> captionPayloads += payload },
            )
        }

        private val audioSessions = mutableListOf<MaleicacidLiveSession>()

        // 正規生成したSessionとControllerへ、試験中のPipelineを接続する。
        // 同じSessionの選択・通知・字幕寿命を一つのfixtureとして初期化する。
        @Suppress("LongMethod")
        fun audioSession(
            selection: TunerController.AvStreamSelection,
            next: TunerController.AvStreamSelection,
        ): MaleicacidLiveSession {
            val context = RuntimeEnvironment.getApplication()
            val session = MaleicacidLiveSession(context, context, "admission-test", "audio-switch-fixture")
            audioSessions += session
            val controller = ReflectionHelpers.getField<TunerController>(session, "tunerController")
            ReflectionHelpers.getField<PlaybackPipeline>(controller, "playbackPipeline").close()
            ReflectionHelpers.setField(controller, "currentTune", ReflectionHelpers.getField<Any>(pipeline, "activeChannel"))
            ReflectionHelpers.setField(controller, "tuner", tuner)
            ReflectionHelpers.setField(controller, "playbackPipeline", pipeline)
            ReflectionHelpers.setField(session, "tunerController", controller)
            ReflectionHelpers.setField(session, "currentService", selection.serviceKey)
            ReflectionHelpers.setField(session, "publishedTracks", emptySet<TvTrackInfo>())
            ReflectionHelpers.setField(session, "latestVideoMetadataByProgramKey", linkedMapOf<String, PlaybackPipeline.VideoFormatInfo>())
            ReflectionHelpers.setField(session, "dualMonoPresentation", PlaybackPipeline.DualMonoPresentation.MAIN)
            ReflectionHelpers.setField(session, "preferredAudioTrackId", TunerSelectionPolicy.trackIdForAudio(selection.audio!!))
            val programs =
                com.maleicacid.tvinput.aribsi.ProgramPublishSnapshot(
                    discoveryProfile = 0,
                    ingestSequence = 0L,
                    events = emptyList(),
                    updateWindows = emptyList(),
                    semanticFactsByServiceKey = emptyMap(),
                    descriptorDiagnostics = emptyList(),
                    parserDiagnostics = emptyList(),
                )
            val service =
                com.maleicacid.tvinput.aribsi.AribService(
                    selection.serviceKey,
                    "test",
                    serviceType = 1,
                    pcrPid = selection.pcrPid,
                    streams = listOfNotNull(selection.video, selection.audio, next.audio),
                )
            ReflectionHelpers.setField(
                session,
                "latestLiveSnapshot",
                com.maleicacid.tvinput.aribsi.LivePlaybackSnapshot(
                    programs,
                    0L,
                    listOf(service),
                    emptyList(),
                    emptyMap(),
                    emptyList(),
                    emptyMap(),
                    emptyList(),
                    emptyList(),
                ),
            )
            val signature =
                AvPlaybackSignature(
                    selection.serviceKey,
                    selection.pcrPid,
                    selection.video?.elementaryPid,
                    selection.video?.streamType,
                    selection.audio?.elementaryPid,
                    selection.audio?.streamType,
                    true,
                    false,
                )
            ReflectionHelpers.setField(session, "playbackState", PlaybackStartState.Started(signature, 7L))
            for (name in listOf("captionController", "superimposeController")) {
                ReflectionHelpers.getField<AribCaptionController>(session, name).close()
            }
            return session
        }

        fun selectAudio(
            session: MaleicacidLiveSession,
            id: String,
        ): Boolean =
            MaleicacidLiveSession::class.java
                .getDeclaredMethod(
                    "onSelectTrackOnSessionExecutor",
                    Int::class.javaPrimitiveType,
                    String::class.java,
                ).apply { isAccessible = true }
                .invoke(session, TvTrackInfo.TYPE_AUDIO, id) as Boolean

        fun audioSelection(): TunerController.AvStreamSelection {
            val key = ServiceKey(4, 0x4010, 101)
            val channel =
                TunerController.ResolvedChannel(
                    null,
                    "admission-test",
                    key,
                    1,
                    "test",
                    "1",
                    "ISDB_T",
                    FrequencyHz(473_000_000L),
                    StreamSelector.NONE,
                    null,
                    null,
                )
            val selection =
                TunerController.AvStreamSelection(
                    key,
                    TsPid(0x100),
                    AribElementaryStream(TsPid(0x101), 0x1b, null, null, null),
                    AribElementaryStream(TsPid(0x110), 0x0f, null, null, null),
                )
            executor.callControl(5_000L) {
                ReflectionHelpers.setField(pipeline, "activeChannel", channel)
                ReflectionHelpers.setField(pipeline, "activeSelection", selection)
            }
            return selection
        }

        fun released(): Boolean = ReflectionHelpers.getField<AtomicBoolean>(pipeline, "released").get()

        fun progress(): PlaybackDataPathProgress = ReflectionHelpers.getField(pipeline, "dataPathProgress")

        var availabilitySync: MediaSync? = null

        // stockでのmode選択とarmは本番処理を通す。
        fun armCompatibilityAvailability(
            generation: Long,
            exact: Boolean = false,
        ): Long {
            val sync =
                availabilitySync ?: MediaSync().also { availabilitySync = it }
            return executor.callControl(5_000L) {
                ReflectionHelpers.setField(pipeline, "surface", requireNotNull(codecSurface))
                ReflectionHelpers.setField(pipeline, "videoPathExpected", true)
                ReflectionHelpers.setField(pipeline, "mediaSync", sync)
                ReflectionHelpers.setField(pipeline, "playbackGeneration", generation)
                invoke("armVideoAvailability", sync, generation, true)
                val selected = ReflectionHelpers.getField<Any>(pipeline, "videoAvailabilityMode")
                assertEquals("MEDIA_CODEC_TO_MEDIASYNC_INPUT_COMPAT", selected.toString())
                if (exact) {
                    selectExactMode()
                }
                val arm = ReflectionHelpers.getField<Any>(pipeline, "waitingAvailabilityArm")
                ReflectionHelpers.getField<Long>(arm, "armedAtNanoTime")
            }
        }

        fun selectExactMode() {
            val type = PlaybackPipeline::class.java.getDeclaredField("videoAvailabilityMode").type
            val mode = requireNotNull(type.enumConstants).single { it.toString() == "MEDIA_SYNC_FINAL_OUTPUT_EXACT" }
            ReflectionHelpers.setField(pipeline, "videoAvailabilityMode", mode)
        }

        fun currentCaptionFilter(): Filter = checkNotNull(captionFilterOf(pipeline))

        fun avFilter(
            audio: Boolean,
            videoKind: PlaybackPipeline.VideoCodecKind = PlaybackPipeline.VideoCodecKind.AVC,
            pid: TsPid = TsPid(if (audio) 0x102 else 0x101),
        ): Filter {
            val stream =
                AribElementaryStream(
                    pid,
                    if (audio) 0x03 else videoKind.streamType,
                    null,
                    null,
                    null,
                )
            val filter = invoke("createAndStartAvFilter", tuner, stream, audio) as Filter
            ReflectionHelpers.setField(pipeline, if (audio) "audioFilter" else "videoFilter", filter)
            return filter
        }

        fun captionFilter(): Filter {
            val stream = AribElementaryStream(TsPid(0x103), 0x06, null, null, null, isCaption = true)
            val filter = invoke("createAndStartCaptionPesFilter", tuner, stream, false) as Filter
            return filter
        }

        fun decoder(
            audio: Boolean = false,
            videoKind: PlaybackPipeline.VideoCodecKind = PlaybackPipeline.VideoCodecKind.AVC,
            stopOnFailure: Boolean = !audio,
        ) {
            val name = if (audio) "AudioDecoderPipeline" else "VideoDecoderPipeline"
            val type = Class.forName("com.maleicacid.tvinput.tis.PlaybackPipeline\$$name")
            val constructor = type.declaredConstructors.single().apply { isAccessible = true }
            val sink: (PlaybackPipeline.PlaybackUnavailableReason, String) -> Unit = { reason, detail ->
                failures += reason to detail
                // 本番video error sinkと同じ停止・通知境界へ接続する。
                if (stopOnFailure) {
                    if (audio) {
                        invoke("handleAudioFailure", reason, detail, true)
                    } else {
                        invoke("failPlayback", 7L, reason, detail, emptyList<Any>())
                    }
                }
            }
            val decoder =
                if (audio) {
                    val kind =
                        Class
                            .forName("com.maleicacid.tvinput.tis.PlaybackPipeline\$AudioCodecKind")
                            .enumConstants
                            .single { it.toString() == "MPEG1" }
                    constructor.newInstance(
                        pipeline,
                        kind,
                        AribElementaryStream(TsPid(0x102), 0x03, null, null, null),
                        null,
                        false,
                        PlaybackPipeline.DualMonoPresentation.MAIN,
                        1.0f,
                        7L,
                        sink,
                    )
                } else {
                    constructor.newInstance(
                        pipeline,
                        videoKind,
                        AribCodecFacts(),
                        Surface(),
                        7L,
                        sink,
                    )
                }
            ReflectionHelpers.setField(pipeline, if (audio) "audioDecoder" else "videoDecoder", decoder)
        }

        fun pendingEvents(audio: Boolean): List<MediaEvent> {
            val decoder = ReflectionHelpers.getField<Any>(pipeline, if (audio) "audioDecoder" else "videoDecoder")
            val pending = ReflectionHelpers.getField<java.util.ArrayDeque<*>>(decoder, "pendingSamples")
            return pending.map { ReflectionHelpers.getField(it, "event") }
        }

        fun capacityLoss(filter: Filter): MediaEvent {
            // 各4MiB入力はAVCの単一sample予算内。owner停止中の累積だけで拒否する。
            val samples = List(4) { mediaEvent(4L * 1024 * 1024) }
            whileOwnerBlocked { samples.forEach { deliver(filter, it) } }
            drain()
            samples.take(3).forEach { assertEquals(1, Shadow.extract<NativeMediaEvent>(it).blockReads) }
            samples.forEach { assertEquals(1, Shadow.extract<NativeMediaEvent>(it).releases) }
            assertEquals(0, Shadow.extract<NativeMediaEvent>(samples.last()).blockReads)
            return samples.last()
        }

        fun whileOwnerBlocked(callback: () -> Unit) {
            val entered = CountDownLatch(1)
            val resume = CountDownLatch(1)
            executor.executeControl {
                entered.countDown()
                resume.await()
            }
            try {
                assertTrue(entered.await(5, TimeUnit.SECONDS))
                val started = System.nanoTime()
                callback()
                assertTrue(System.nanoTime() - started < TimeUnit.SECONDS.toNanos(1))
            } finally {
                resume.countDown()
            }
        }

        fun drain() {
            val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(5)
            do {
                val done = CountDownLatch(1)
                executor.executeData { done.countDown() }
                assertTrue(done.await(5, TimeUnit.SECONDS))
                // ownerだけでなく、既に配送したnative入力とその完了処理まで進める。
                val inputPending =
                    executor.callControl(5_000L) {
                        val decoder = ReflectionHelpers.getField<Any?>(pipeline, "videoDecoder")
                        decoder != null && ReflectionHelpers.getField<java.util.ArrayDeque<Any>>(decoder, "inputSubmissions").isNotEmpty()
                    }
                if (!inputPending) return
                val nativeDone = CountDownLatch(1)
                ReflectionHelpers
                    .getField<android.os.Handler>(pipeline, "videoInputHandler")
                    .post { nativeDone.countDown() }
                assertTrue(nativeDone.await(5, TimeUnit.SECONDS))
                assertTrue(System.nanoTime() < deadline, "配送済みnative入力の完了処理が進むこと")
            } while (true)
        }

        // 本番にtest入口を追加せず、同じfixtureから既存private操作を呼び出す。
        @Suppress("SpreadOperator")
        fun invoke(
            name: String,
            vararg arguments: Any,
        ): Any? =
            PlaybackPipeline::class.java.declaredMethods
                .single { it.name == name || it.name.startsWith("$name-") }
                .apply { isAccessible = true }
                .invoke(pipeline, *arguments)

        override fun close() {
            audioSessions.forEach { it.onRelease() }
            // pipelineから切り離したMediaSyncはfixtureが解放する。
            if (availabilitySync != null) ReflectionHelpers.setField(pipeline, "mediaSync", null)
            try {
                pipeline.close()
            } finally {
                availabilitySync?.release()
                codecSurface?.release()
                codecTexture?.release()
            }
        }
    }

    private fun mappedMediaEvent(
        bytes: ByteArray = byteArrayOf(0),
        pts90k: Long = 0L,
        offset: Int = 0,
    ): MediaEvent =
        mediaEvent(bytes.size.toLong(), pts90k, offset.toLong()).also {
            Shadow.extract<NativeMediaEvent>(it).block =
                ReflectionHelpers.callConstructor(MediaCodec.LinearBlock::class.java).also { block ->
                    Shadow.extract<NativeLinearBlock>(block).data =
                        if (offset == 0) bytes else ByteArray(offset) { 0x55 } + bytes + byteArrayOf(0x55)
                }
        }

    private fun mediaEvent(
        length: Long,
        pts90k: Long = 0L,
        offset: Long = 0L,
        secure: Boolean = false,
    ): MediaEvent =
        MediaEvent::class.java.declaredConstructors
            .single { it.parameterCount == 15 }
            .apply { isAccessible = true }
            .newInstance(
                0,
                pts90k != 0L,
                pts90k,
                false,
                0L, // DTS
                length,
                offset,
                null,
                secure,
                0L,
                0,
                false,
                0,
                null,
                emptyList<Any>(),
            ) as MediaEvent

    private fun restartEvent(): RestartEvent =
        RestartEvent::class.java.declaredConstructors
            .single { it.parameterCount == 1 }
            .apply { isAccessible = true }
            .newInstance(
                0,
            ) as RestartEvent

    private fun pesEvent(length: Int): PesEvent =
        PesEvent::class.java.declaredConstructors
            .single { it.parameterCount == 3 }
            .apply { isAccessible = true }
            .newInstance(0, length, 0) as PesEvent

    private fun captionPes(): ByteArray =
        ByteArray(20).also { pes ->
            pes[2] = 1
            pes[3] = 0xbd.toByte()
            pes[5] = 14
            pes[6] = 0x80.toByte()
            pes[9] = 0x80.toByte()
            pes[10] = 0xff.toByte()
            for (index in 11 until pes.size) pes[index] = index.toByte()
        }

    private fun deliver(
        filter: Filter,
        event: FilterEvent,
    ) = deliver(filter, arrayOf(event))

    private fun deliver(
        filter: Filter,
        events: Array<out FilterEvent>,
    ) {
        ReflectionHelpers.callInstanceMethod<Unit>(
            filter,
            "onFilterEvent",
            ReflectionHelpers.ClassParameter.from(Array<FilterEvent>::class.java, events),
        )
    }

    private fun status(
        filter: Filter,
        value: Int,
    ) {
        ReflectionHelpers.callInstanceMethod<Unit>(
            filter,
            "onFilterStatus",
            ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, value),
        )
    }

    @Implements(Tuner::class)
    class NativeTuner {
        @RealObject private lateinit var actual: Tuner

        var failNextOpenAt: String? = null
        var duringPesOpen: ((Filter) -> Unit)? = null

        @Implementation(methodName = "__constructor__")
        @Suppress("UNUSED_PARAMETER")
        private fun construct(
            context: Context,
            sessionId: String?,
            useCase: Int,
        ) {
            // Framework側のJava callback lockはShadow constructorで初期化されない。
            ReflectionHelpers.setField(actual, "mOnTuneEventLock", Any())
            ReflectionHelpers.setField(actual, "mOnResourceLostListenerLock", Any())
        }

        // この試験はFilter callbackとSession retryが対象。実SDK close失敗は別試験で注入する。
        @Implementation
        fun closeFrontend() = Unit

        @Implementation
        fun close() = Unit

        @Implementation
        fun openFilter(
            type: Int,
            subtype: Int,
            bufferSize: Long,
            executor: Executor,
            callback: FilterCallback,
        ): Filter? {
            val failure = failNextOpenAt
            failNextOpenAt = null
            if (failure == "open") return null
            assertTrue(bufferSize > 0L)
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
            val native = Shadow.extract<NativeFilter>(filter)
            if (failure == "configure") native.configureResult = Tuner.RESULT_UNKNOWN_ERROR
            if (failure == "start") native.startResult = Tuner.RESULT_UNKNOWN_ERROR
            if (subtype == Filter.SUBTYPE_PES) duringPesOpen?.invoke(filter)
            return filter
        }
    }

    @Implements(Filter::class)
    class NativeFilter {
        var configureResult = Tuner.RESULT_SUCCESS
        var startResult = Tuner.RESULT_SUCCESS
        var onStart: () -> Unit = {}
        var closes = 0
        var flushes = 0
        var closeThread: String? = null
        var closeResult: Int = Tuner.RESULT_SUCCESS
        var flushResult: Int = Tuner.RESULT_SUCCESS
        val readSizes = mutableListOf<Int>()
        private val pendingBytes = ArrayDeque<Byte>()
        val unreadBytes: Int get() = pendingBytes.size
        private var reclamationBlock: Pair<CountDownLatch, CountDownLatch>? = null
        private var blockAfterClear = false

        fun offer(bytes: ByteArray) {
            bytes.forEach(pendingBytes::addLast)
        }

        fun blockNextReclamation(afterClear: Boolean): Pair<CountDownLatch, CountDownLatch> {
            val block = Pair(CountDownLatch(1), CountDownLatch(1))
            reclamationBlock = block
            blockAfterClear = afterClear
            return block
        }

        private fun reclaimBytes() {
            if (blockAfterClear) pendingBytes.clear()
            reclamationBlock?.let { (started, allow) ->
                started.countDown()
                check(allow.await(5, TimeUnit.SECONDS)) { "試験用の回収待機が解除されていません" }
                reclamationBlock = null
            }
            if (!blockAfterClear) pendingBytes.clear()
        }

        @Implementation
        @Suppress("UNUSED_PARAMETER")
        fun nativeConfigureFilter(
            type: Int,
            subtype: Int,
            configuration: FilterConfiguration,
        ): Int = configureResult

        @Implementation
        fun nativeStartFilter(): Int {
            if (startResult == Tuner.RESULT_SUCCESS) onStart()
            return startResult
        }

        @Implementation
        fun nativeStopFilter(): Int = Tuner.RESULT_SUCCESS

        @Implementation
        fun nativeFlushFilter(): Int {
            flushes++
            reclaimBytes()
            return flushResult
        }

        @Implementation
        fun nativeRead(
            buffer: ByteArray,
            offset: Long,
            size: Long,
        ): Int {
            val count = minOf(size.toInt(), pendingBytes.size)
            repeat(count) { index -> buffer[offset.toInt() + index] = pendingBytes.removeFirst() }
            readSizes += count
            return count
        }

        @Implementation
        fun nativeClose(): Int {
            closes++
            closeThread = Thread.currentThread().name
            if (closeResult == Tuner.RESULT_SUCCESS) reclaimBytes()
            return closeResult
        }
    }

    @Implements(MediaEvent::class)
    class NativeMediaEvent {
        var block: MediaCodec.LinearBlock? = null
        var releases = 0
        var blockReads = 0
        var releaseThread: String? = null
        var onRelease: () -> Unit = {}
        var onBlockRead: () -> Unit = {}

        @Implementation
        fun nativeGetLinearBlock(): MediaCodec.LinearBlock? {
            blockReads++
            onBlockRead()
            return block
        }

        @Implementation
        fun nativeFinalize() {
            releases++
            releaseThread = Thread.currentThread().name
            onRelease()
        }
    }

    // JNI互換のnative引数数とRobolectric既存override可視性は変更できない。
    @Suppress("LongParameterList", "ProtectedMemberInFinalClass")
    @Implements(MediaCodec::class)
    class NativeCodec : ShadowMediaCodec() {
        val inputQueued = CountDownLatch(1)
        var lastInputSize = 0
        var lastInputOffset = -1
        var lastInputPtsUs = 0L
        var lastInputBlock: MediaCodec.LinearBlock? = null
        val outputReleased = CountDownLatch(1)
        var outputBlock: MediaCodec.LinearBlock? = null
        val releasedIndexes = mutableListOf<Int>()
        var decoderReleases = 0
        var onDecoderStop: () -> Unit = {}
        var onDecoderRelease: () -> Unit = {}

        @Implementation(methodName = "native_stop")
        fun stopDecoder() {
            onDecoderStop()
        }

        @Implementation(methodName = "release")
        fun releaseDecoder() {
            decoderReleases++
            onDecoderRelease()
        }

        @Implementation
        fun getOutputFrame(index: Int): MediaCodec.OutputFrame =
            ReflectionHelpers
                .callConstructor(
                    MediaCodec.OutputFrame::class.java,
                    ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, index),
                ).also {
                    ReflectionHelpers.setField(it, "mAccessible", true)
                    ReflectionHelpers.setField(it, "mLinearBlock", outputBlock)
                }

        var onInputQueue: () -> Unit = {}
        var onOutputRelease: () -> Unit = {}
        var nextDiscardFailure: IllegalStateException? = null
        var onDiscard: () -> Unit = {}

        companion object {
            var startFailure: MediaCodec.CodecException? = null
            var failedStart: NativeCodec? = null
        }

        @Implementation
        protected override fun native_start() {
            startFailure?.let {
                failedStart = this
                throw it
            }
        }

        @Implementation
        @Suppress("UNUSED_PARAMETER")
        protected fun native_queueLinearBlock(
            index: Int,
            block: MediaCodec.LinearBlock,
            cryptoInfos: Array<Any>?,
            bufferInfos: Array<Any>,
            keys: ArrayList<String>,
            values: ArrayList<Any>,
        ) {
            assertEquals(1, bufferInfos.size)
            val info = bufferInfos.single() as MediaCodec.BufferInfo
            lastInputSize = info.size
            lastInputOffset = info.offset
            lastInputPtsUs = info.presentationTimeUs
            lastInputBlock = block
            inputQueued.countDown()
            onInputQueue()
        }

        @Implementation
        @Suppress("UNUSED_PARAMETER")
        protected override fun releaseOutputBuffer(
            index: Int,
            renderTimestampNs: Long,
        ) {
            outputReleased.countDown()
            onOutputRelease()
        }

        @Implementation
        @Suppress("UNUSED_PARAMETER")
        protected override fun releaseOutputBuffer(
            index: Int,
            render: Boolean,
        ) {
            onDiscard()
            nextDiscardFailure?.let { failure ->
                nextDiscardFailure = null
                outputReleased.countDown()
                throw failure
            }
            releasedIndexes += index
            outputReleased.countDown()
        }
    }

    @Implements(MediaCodec.LinearBlock::class)
    class NativeLinearBlock {
        var recycles = 0
        var data: ByteArray = byteArrayOf(0)
        var mapFailure: RuntimeException? = null

        @Implementation
        fun map(): ByteBuffer {
            mapFailure?.let { throw it }
            return ByteBuffer.wrap(data)
        }

        @Implementation
        fun recycle() {
            recycles++
        }
    }
}
