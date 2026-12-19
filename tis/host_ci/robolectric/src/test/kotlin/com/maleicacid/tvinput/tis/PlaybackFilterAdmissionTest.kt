// 実SDK callback lock・時計・MediaEvent寿命を使い、HAL/native境界だけを置換する。
@file:Suppress("MagicNumber", "MaxLineLength")

package com.maleicacid.tvinput.tis

import android.content.Context
import android.content.ContextWrapper
import android.database.MatrixCursor
import android.graphics.SurfaceTexture
import android.media.AudioDeviceInfo
import android.media.AudioFormat
import android.media.AudioRouting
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
import com.maleicacid.tvinput.aribsi.AacConfigurationProbeException
import com.maleicacid.tvinput.aribsi.AribAacConfiguration
import com.maleicacid.tvinput.aribsi.AribAvcSignaling
import com.maleicacid.tvinput.aribsi.AribCodecFacts
import com.maleicacid.tvinput.aribsi.AribComponentEntry
import com.maleicacid.tvinput.aribsi.AribComponents
import com.maleicacid.tvinput.aribsi.AribElementaryStream
import com.maleicacid.tvinput.aribsi.AribEvent
import com.maleicacid.tvinput.aribsi.AribEventDescriptors
import com.maleicacid.tvinput.aribsi.AribService
import com.maleicacid.tvinput.aribsi.BroadcastSystem
import com.maleicacid.tvinput.aribsi.LivePlaybackSnapshot
import com.maleicacid.tvinput.aribsi.NativeAribSiParser
import com.maleicacid.tvinput.aribsi.NativeSiException
import com.maleicacid.tvinput.aribsi.NativeSiFailureReason
import com.maleicacid.tvinput.aribsi.ProviderDataBridge
import com.maleicacid.tvinput.aribsi.ServiceSemanticFacts
import com.maleicacid.tvinput.aribsi.SmdSemanticFacts
import com.maleicacid.tvinput.aribsi.SmdSemanticState
import com.maleicacid.tvinput.aribsi.generated.AacConfigurationMatchDto
import com.maleicacid.tvinput.aribsi.generated.AacConfigurationProbeDto
import com.maleicacid.tvinput.aribsi.generated.AacFramePresentationDto
import com.maleicacid.tvinput.aribsi.generated.AacFrontPairDto
import com.maleicacid.tvinput.aribsi.generated.AacProbeStatusDto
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
import java.lang.reflect.InvocationTargetException
import java.nio.ByteBuffer
import java.nio.file.Files
import java.time.Duration
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executor
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import kotlin.test.assertContentEquals
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertFalse
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertSame
import kotlin.test.assertTrue

@RunWith(RobolectricTestRunner::class)
@Config(
    sdk = [35],
    instrumentedPackages = ["com.maleicacid.tvinput.aribsi.NativeAribSiParser\$Companion"],
    shadows = [
        PlaybackFilterAdmissionTest.AacProbeBoundary::class,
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
                    PlaybackStartState.WaitingFirstOutput(fixture.request, 7L),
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
                ReflectionHelpers.setField(fixture.session, "currentService", fixture.request.selection.serviceKey)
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

    private fun parentalControlsContext(): Context {
        val service =
            object : ITvInputManager.Default() {
                override fun getTvInputList(userId: Int): List<TvInputInfo> = emptyList()

                override fun isParentalControlsEnabled(userId: Int): Boolean = userId == 0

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
                    ReflectionHelpers.setField(fixture.session, "playbackState", PlaybackStartState.Started(fixture.request, 7L))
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
                        val started = PlaybackStartState.Started(retry.request, generation)
                        ReflectionHelpers.setField(retry.session, "playbackState", started)
                    }
                    playback.executor.callControl(5_000L) {
                        playback.invoke(
                            "failPlayback",
                            generation,
                            PlaybackPipeline.PlaybackUnavailableReason.FIRST_FRAME_TIMEOUT,
                            "初回映像停止を注入",
                        )
                    }
                    retry.advanceClock(0L)
                    retry.advanceClock(299L)
                    assertEquals(PlaybackStartState.Failed(retry.request, generation), retry.state())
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
                    assertEquals(PlaybackStartState.Failed(fixture.request, generation), fixture.state())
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

    @Test
    fun videoRecoveryRequiresValidSurfaceBothWhenScheduledAndWhenRun() {
        RetryFixture(surfaceReady = false).use { fixture ->
            fixture.failAndSchedule(7L)
            assertFalse(fixture.hasReservation())
            assertEquals(PlaybackStartState.Failed(fixture.request, 7L), fixture.state())
        }
        RetryFixture().use { fixture ->
            fixture.failAndSchedule(7L)
            assertTrue(fixture.hasReservation())
            fixture.detachSurface()
            fixture.runReservation()
            assertEquals(PlaybackStartState.Failed(fixture.request, 7L), fixture.state())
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
                            PlaybackStartState.Failed(fixture.request, 9L),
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
        val request =
            PlaybackStartRequest(
                TunerController.AvStreamSelection(
                    ServiceKey(4, 0x4010, 101),
                    TsPid(0x100),
                    if (audioOnly) null else AribElementaryStream(TsPid(0x101), 0x1b, null, null, null),
                    if (audioOnly) AribElementaryStream(TsPid(0x102), 0x03, null, null, null) else null,
                ),
                requiresCas = false,
                casLinkageReady = false,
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
                ReflectionHelpers.setField(session, "playbackState", PlaybackStartState.Failed(request, generation))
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
                ReflectionHelpers.setField(session, "playbackState", PlaybackStartState.Started(request, generation))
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
                    .AribService(request.selection.serviceKey, "audio-only", serviceType = 2)
            executor.callControl(5_000L) {
                ReflectionHelpers.setField(session, "currentService", request.selection.serviceKey)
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

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    @Test
    fun audioOverflowAfterRejectedModeClearStopsPlaybackWithoutReleasingOwner() {
        registerAacDecoder()
        Fixture(RuntimeEnvironment.getApplication()).use { fixture ->
            val selection = fixture.audioSelection().copy(video = null)
            val channel = ReflectionHelpers.getField<TunerController.ResolvedChannel>(fixture.pipeline, "activeChannel")
            val start = fixture.pipeline.start(fixture.tuner, channel.copy(serviceType = 2), selection)
            assertTrue(start.startedAudio, start.diagnostics.toString())
            val sample = fixture.feedAac(aacBytes("fff84c000220045e5700c8000016400038"))
            fixture.applyAacPcmFormat(48_000)
            val track = Shadow.extract<DualMonoAudioTrack>(ReflectionHelpers.getField<AudioTrack>(fixture.pipeline, "audioTrack"))
            assertEquals(listOf(AudioTrack.DUAL_MONO_MODE_LL), track.modes)
            assertEquals(true, fixture.pipeline.setDualMonoPresentation(PlaybackPipeline.DualMonoPresentation.SUB))
            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
            val codec = Shadow.extract<NativeCodec>(ReflectionHelpers.getField<MediaCodec>(decoder, "codec"))
            val filter = ReflectionHelpers.getField<Filter>(fixture.pipeline, "audioFilter")
            val nativeFilter = Shadow.extract<NativeFilter>(filter)
            val sync =
                Shadow.extract<PlaybackStartupCleanupTest.NativeMediaSync>(
                    ReflectionHelpers.getField<MediaSync>(fixture.pipeline, "mediaSync"),
                )
            var codecStops = 0
            codec.onDecoderStop = { codecStops++ }
            track.rejectMode = AudioTrack.DUAL_MONO_MODE_OFF

            status(filter, Filter.STATUS_OVERFLOW)
            val completion = runCatching { fixture.drain() }
            assertFalse(fixture.released(), fixture.unavailable.toString())
            completion.getOrThrow()
            assertEquals(listOf(PlaybackPipeline.PlaybackUnavailableReason.AUDIO_UNAVAILABLE), fixture.unavailable.map { it.reason })
            assertEquals(start.generation, fixture.unavailable.single().generation)
            assertEquals(start.generation + 1, fixture.pipeline.currentPlaybackGenerationForTest())
            assertEquals(listOf(AudioTrack.DUAL_MONO_MODE_LL, AudioTrack.DUAL_MONO_MODE_RR, AudioTrack.DUAL_MONO_MODE_OFF), track.modes)
            assertEquals(0, nativeFilter.flushes)
            assertEquals(1, nativeFilter.closes)
            assertEquals(1, codecStops)
            assertEquals(1, codec.decoderReleases)
            assertEquals(listOf("release"), sync.events)
            assertEquals(1, sample.releases)
            assertEquals(1, Shadow.extract<NativeLinearBlock>(assertNotNull(sample.block)).recycles)
            assertNull(ReflectionHelpers.getField<Filter?>(fixture.pipeline, "audioFilter"))
            assertNull(ReflectionHelpers.getField<Any?>(fixture.pipeline, "audioDecoder"))
            assertNull(ReflectionHelpers.getField<AudioTrack?>(fixture.pipeline, "audioTrack"))
            assertFalse(ReflectionHelpers.getField<ResourceCleanup>(fixture.pipeline, "resourceCleanup").hasPending)
            assertTrue(fixture.failures.isEmpty())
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
    fun hevcNonEmptyMaterializationLossInvalidatesOldInputBeforeAndAfterConfiguration() {
        for (configured in listOf(false, true)) {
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
            for (rejected in listOf(missing, unmappable, outOfBounds)) {
                assertHevcMaterializationLossStops(configured, rejected)
            }
        }
    }

    private fun assertHevcMaterializationLossStops(
        configured: Boolean,
        rejected: MediaEvent,
    ) {
        Fixture().use { fixture ->
            val kind = PlaybackPipeline.VideoCodecKind.HEVC
            fixture.decoder(videoKind = kind)
            val filter = fixture.avFilter(false, kind)
            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "videoDecoder")
            val prefix = hevcHeaders().reduce(ByteArray::plus) + byteArrayOf(0, 0, 1, 0x46, 1, 0x10)
            val headers = if (configured) null else mappedMediaEvent(prefix)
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
            val failedBlock = Shadow.extract<NativeMediaEvent>(rejected).block
            if (failedBlock != null) assertEquals(1, Shadow.extract<NativeLinearBlock>(failedBlock).recycles)
            val delegate = ReflectionHelpers.getField<Lazy<CodecHeaderProbe>>(decoder, "configurationProbe\$delegate")
            assertNull(delegate.value.findHevc(ByteBuffer.wrap(byteArrayOf(0, 0, 1, 0x26, 1, 0xbf.toByte(), 0xff.toByte()))))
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
            registerTestDecoder(
                "maleicacid.test.hevc.incompatible",
                false,
                kind,
                hevcProfile = MediaCodecInfo.CodecProfileLevel.HEVCProfileMain10,
            )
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
                // 1-byte eventの3 slot以外を既存permitで予約し、本番callbackの拒否を起こす。
                fixture.executor.executeCallback(
                    isReleased = { false },
                    onFailure = { throw it },
                    dataSlots = 16 * 1024 - 3,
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
                        .getField<android.os.Handler>(fixture.pipeline, "videoRenderHandler")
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
                    .getDeclaredMethod("probeHeader", type, ByteArray::class.java)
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
                val format = probe.invoke(decoder, sample, null) as MediaFormat?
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

    @Test
    fun codecBlockModelCallbackReportsVideoInputOutputAndRenderedFrameSeparately() {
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

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class, RouteDevice::class])
    @Test
    fun pmtAacCommentDoesNotRestartPlaybackButLayoutChangesDo() {
        Fixture().use { fixture ->
            val selection = fixture.audioSelection()
            val stream = requireNotNull(selection.audio).copy(codec = "AAC-LC")

            fun input(
                asc: String,
                codec: String = "AAC-LC",
            ) = selection.copy(audio = stream.copy(codec = codec, codecFacts = AribCodecFacts(audioConfigHex = asc)))

            val started = input("118004c80000001000")
            val commented = input("118004c8000000100141")
            assertTrue(CodecFormatPolicy.sameAudioConfiguration(started, commented))
            assertFalse(CodecFormatPolicy.sameAudioConfiguration(started, input("118004c80000020000")))
            assertFalse(CodecFormatPolicy.sameAudioConfiguration(started, input("118004c80000001003ac40f4")))
            assertFalse(CodecFormatPolicy.sameAudioConfiguration(started, input("120005080000001000")))
            val explicitHe = input("2b018802c40000000800", "HE-AAC")
            assertTrue(CodecFormatPolicy.sameAudioConfiguration(explicitHe, input("2b018802c4000000080141", "HE-AAC")))
            assertFalse(CodecFormatPolicy.sameAudioConfiguration(explicitHe, input("2b020802c40000000800", "HE-AAC")))
            val implicitHe = input("13000588000000100056e598", "HE-AAC")
            assertTrue(CodecFormatPolicy.sameAudioConfiguration(implicitHe, input("1300058800000010014156e598", "HE-AAC")))
            assertFalse(CodecFormatPolicy.sameAudioConfiguration(implicitHe, input("1300058800000010014156e5a0", "HE-AAC")))
            val fixedAac = input("1190", "AAC")
            assertTrue(CodecFormatPolicy.sameAudioConfiguration(fixedAac, input("1190", "AAC-LC")))
            assertFalse(CodecFormatPolicy.sameAudioConfiguration(fixedAac, input("1190", "HE-AAC")))
        }
        verifyLatePmtAacConfiguration()
        verifyPmtPceWithEmptyGaExtensionStarts()
        verifyAacOutputRestartDuringWithdrawal()
        verifyWithdrawnAacCandidate(followupMatchesConfigured = true)
        verifyWithdrawnAacCandidate(followupMatchesConfigured = false)
        verifyCorruptAacHeaderRetiresOldGeneration()
        verifyUnsignaledAacChecksCompleteLayout()
        verifyWithdrawnPmtAacConfiguration(programDefined = false)
        verifyWithdrawnPmtAacConfiguration(programDefined = true)
        verifyWithdrawnPmtAacConfiguration(programDefined = true, failPresentationProbe = true)
        verifyAacProgramChangeDuringPmtWithdrawal(pceFirst = false)
        verifyAacProgramChangeDuringPmtWithdrawal(pceFirst = true)
        verifyAacProgramChangeDuringPmtWithdrawal(pceFirst = true, failChangedPce = true)
        verifyAacProgramChangeDuringPmtWithdrawal(pceFirst = true, conflictingPce = true)
        verifyAacProgramChangeDuringPmtWithdrawal(pceFirst = true, failChangedPce = true, conflictingPce = true)
        verifyUnsignaledAacProgramChangeRequiresMatchingElements()
        verifyAacStartupSkipsKnownPceMismatch()
        verifyAacChangeFromFixedHeader()
        verifyHeAacWithdrawalKeepsCoreProgramLayout()
    }

    private fun verifyLatePmtAacConfiguration() {
        registerAacDecoder()
        Fixture(RuntimeEnvironment.getApplication()).use { fixture ->
            val selection = fixture.audioSelection().copy(video = null, audioChannelConfiguration = "2/1")
            val audio = requireNotNull(selection.audio).copy(componentTag = 0x10)
            val initial = selection.copy(audio = audio)
            val channel = ReflectionHelpers.getField<TunerController.ResolvedChannel>(fixture.pipeline, "activeChannel")
            val started = fixture.pipeline.start(fixture.tuner, channel.copy(serviceType = 2), initial)
            assertTrue(started.startedAudio)
            val session = fixture.audioSession(initial, initial, serviceType = 2, generation = started.generation)
            val controller = ReflectionHelpers.getField<TunerController>(session, "tunerController")
            ReflectionHelpers.setField(controller, "tuneAccepted", true)
            val frame = aacBytes("fff84c000280043910206400019000000c800070")
            fixture.feedAac(frame)
            val asc = "118004c40400200000"
            assertContentEquals(aacBytes(asc), fixture.configuredAacAsc())
            fixture.applyAacPcmFormat(48_000, channels = 3, channelMask = 0x40c)
            val filter = ReflectionHelpers.getField<Filter>(fixture.pipeline, "audioFilter")
            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
            val codec = ReflectionHelpers.getField<MediaCodec>(decoder, "codec")
            val track = ReflectionHelpers.getField<AudioTrack>(fixture.pipeline, "audioTrack")
            val signaled = audio.copy(codecFacts = AribCodecFacts(audioConfigHex = asc))
            assertEquals(true, invokeMaybeStartPlayback(session, installAudioLayoutEvent(session, signaled)))
            assertEquals(started.generation, fixture.pipeline.currentPlaybackGenerationForTest())
            assertEquals(signaled, ReflectionHelpers.getField<TunerController.AvStreamSelection>(fixture.pipeline, "activeSelection").audio)
            assertTrue(filter === ReflectionHelpers.getField<Filter>(fixture.pipeline, "audioFilter"))
            assertTrue(
                codec === ReflectionHelpers.getField<MediaCodec>(ReflectionHelpers.getField(fixture.pipeline, "audioDecoder"), "codec"),
            )
            assertTrue(track === ReflectionHelpers.getField<AudioTrack>(fixture.pipeline, "audioTrack"))

            val pending = fixture.feedAac(frame)
            for (ascHex in listOf("17805dc00004c40400200000", "118104c4040020000000")) {
                val equivalent = audio.copy(codecFacts = AribCodecFacts(audioConfigHex = ascHex))
                assertEquals(true, invokeMaybeStartPlayback(session, installAudioLayoutEvent(session, equivalent)))
                assertTrue(fixture.pipeline.switchAudio(fixture.tuner, selection.copy(audio = signaled)).switchedAudio)
                assertEquals(started.generation, fixture.pipeline.currentPlaybackGenerationForTest())
                assertEquals(0, pending.releases)
            }

            val changedAsc = "118004c40400200003ac1043"
            val changed = audio.copy(codecFacts = AribCodecFacts(audioConfigHex = changedAsc))
            assertEquals(true, invokeMaybeStartPlayback(session, installAudioLayoutEvent(session, changed)))
            assertTrue(fixture.pipeline.currentPlaybackGenerationForTest() > started.generation)
            assertTrue(filter !== ReflectionHelpers.getField<Filter>(fixture.pipeline, "audioFilter"))
            fixture.feedAac(frame)
            assertContentEquals(aacBytes(changedAsc), fixture.configuredAacAsc())
            fixture.applyAacPcmFormat(48_000, channels = 3, channelMask = 0x4000c)
            assertEquals(0x4000c, ReflectionHelpers.getField<AudioTrack>(fixture.pipeline, "audioTrack").format.channelMask)
        }
    }

    private fun verifyPmtPceWithEmptyGaExtensionStarts() {
        val asc = "118104c8000000100000"
        withAacStartup(asc) { fixture, generation ->
            val input = fixture.feedAac(aacBytes("fff84c000220045e5700c8000016400038"))
            assertContentEquals(aacBytes(asc), fixture.configuredAacAsc())
            assertEquals(0, input.releases)
            assertEquals(generation, fixture.pipeline.currentPlaybackGenerationForTest())
            assertTrue(fixture.unavailable.isEmpty())
        }
    }

    private fun verifyAacOutputRestartDuringWithdrawal() {
        val pmt = "118004c4040020000158"
        val pce = aacBytes("fff84c00036004799fa0988080040000206400019000000c800070")
        val steady = aacBytes("fff84c000280043910206400019000000c800070")
        withAacStartup(pmt) { fixture, generation ->
            val selection = ReflectionHelpers.getField<TunerController.AvStreamSelection>(fixture.pipeline, "activeSelection")
            val audio = requireNotNull(selection.audio).copy(codecFacts = AribCodecFacts())
            fixture.feedAac(pce)
            assertContentEquals(aacBytes(pmt), fixture.configuredAacAsc())
            AacProbeBoundary.failMixdownComparisons.set(2)
            try {
                assertTrue(fixture.pipeline.refreshAudioConfig(selection.copy(audio = audio)))
                assertEquals(1, AacProbeBoundary.failMixdownComparisons.get())
                assertEquals(generation, fixture.pipeline.currentPlaybackGenerationForTest())
                fixture.applyAacPcmFormat(48_000, channels = 3, channelMask = 0x2c)
                fixture.applyAacPcmFormat(44_100, channels = 3, channelMask = 0x2c)
                assertTrue(fixture.pipeline.currentPlaybackGenerationForTest() > generation)
                assertEquals(0, AacProbeBoundary.failMixdownComparisons.get())
            } finally {
                AacProbeBoundary.failMixdownComparisons.set(0)
            }
            fixture.feedAac(steady)
            assertContentEquals(aacBytes("118004c40400200000"), fixture.configuredAacAsc())
        }
    }

    private fun verifyWithdrawnAacCandidate(followupMatchesConfigured: Boolean) {
        val asc = "118004c40400211000"
        val steady = aacBytes("fff84c0002e004fe7f20640001900002264000190000e0")
        val differentPce = aacBytes("fff84c0003c0044aa9a0988080040003ac1043206400019000000c800070")
        val supportsDifferentPce = aacBytes("fff84c000280043910206400019000000c800070")
        withAacStartup(asc) { fixture, generation ->
            val first = fixture.feedAac(steady)
            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
            val codec = ReflectionHelpers.getField<MediaCodec>(decoder, "codec")
            val native = Shadow.extract<NativeCodec>(codec)
            val queued = mutableListOf<MediaCodec.LinearBlock?>()
            native.onInputQueue = { queued.add(native.lastInputBlock) }
            postCodecCallback(codec, 1, 0, null)
            fixture.drainCodecCallbacks()
            assertEquals(listOf(first.block), queued)
            assertEquals(1, fixture.feedAac(differentPce).releases)

            val selection = ReflectionHelpers.getField<TunerController.AvStreamSelection>(fixture.pipeline, "activeSelection")
            val audio = requireNotNull(selection.audio).copy(codecFacts = AribCodecFacts())
            AacProbeBoundary.failMixdownComparisons.set(1)
            try {
                assertTrue(fixture.pipeline.refreshAudioConfig(selection.copy(audio = audio)))
                assertEquals(0, AacProbeBoundary.failMixdownComparisons.get())
                val undecided = fixture.feedAac(aacWithUnparsedCouplingElement(steady))
                assertEquals(0, undecided.releases)
                val next = fixture.feedAac(if (followupMatchesConfigured) steady else supportsDifferentPce)
                if (followupMatchesConfigured) {
                    postCodecCallback(codec, 1, 1, null)
                    postCodecCallback(codec, 1, 2, null)
                    fixture.drainCodecCallbacks()
                    assertEquals(generation, fixture.pipeline.currentPlaybackGenerationForTest())
                    assertContentEquals(aacBytes(asc), fixture.configuredAacAsc())
                    assertEquals(listOf(first.block, undecided.block, next.block), queued)
                } else {
                    if (fixture.pipeline.currentPlaybackGenerationForTest() == generation) {
                        postCodecCallback(codec, 1, 1, null)
                        fixture.drainCodecCallbacks()
                    }
                    assertTrue(fixture.pipeline.currentPlaybackGenerationForTest() > generation)
                    fixture.feedAac(supportsDifferentPce)
                    assertContentEquals(aacBytes("118004c40400200003ac1043"), fixture.configuredAacAsc())
                }
                fixture.pipeline.stop()
                assertEquals(1, undecided.releases)
                assertEquals(1, next.releases)
            } finally {
                AacProbeBoundary.failMixdownComparisons.set(0)
            }
        }
    }

    private fun verifyFixedAdtsDoesNotTreatHeaderContinuityAsBodyValidation() {
        val stereo = aacBytes("fff84c8002000433b42064000190000e")
        val surround = aacBytes("fff84d8003c0043d52000000010000000000001100000000000300000038")
        val cases =
            listOf(
                Triple(stereo, aacBytes("fff84c8002200400002064000190000e00"), "1190"),
                Triple(stereo, aacBytes("fff84c80018004000080ffff"), "1190"),
                Triple(surround, aacBytes("fff84d80018004000080ffff"), "11b0"),
            )
        for ((valid, damaged, signaledAsc) in cases) {
            for (asc in listOf(null, signaledAsc)) {
                withAacStartup(asc) { fixture, generation ->
                    val rejected = fixture.feedAac(damaged)
                    assertEquals(1, rejected.releases)
                    val prime = fixture.feedAac(valid)
                    val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
                    val codec = ReflectionHelpers.getField<MediaCodec>(decoder, "codec")
                    val native = Shadow.extract<NativeCodec>(codec)
                    val queued = mutableListOf<MediaCodec.LinearBlock?>()
                    native.onInputQueue = { queued.add(native.lastInputBlock) }
                    postCodecCallback(codec, 1, 0, null)
                    fixture.drainCodecCallbacks()
                    assertEquals(listOf(prime.block), queued)

                    val uninspected = fixture.feedAac(damaged)
                    val next = fixture.feedAac(valid)
                    postCodecCallback(codec, 1, 1, null)
                    postCodecCallback(codec, 1, 2, null)
                    fixture.drainCodecCallbacks()
                    assertEquals(listOf(prime.block, uninspected.block, next.block), queued)
                    assertEquals(generation, fixture.pipeline.currentPlaybackGenerationForTest())
                    fixture.pipeline.stop()
                    for (event in listOf(rejected, prime, uninspected, next)) {
                        assertEquals(1, event.releases)
                    }
                }
            }
        }
    }

    private fun verifyCorruptAacHeaderRetiresOldGeneration() {
        val first = aacBytes("fff84c00036004799fa0988080040000206400019000000c800070")
        withAacStartup { fixture, generation ->
            val pending = fixture.feedAac(first)
            assertNotNull(fixture.configuredAacAsc())
            // Payloadは破損していても完全なADTSヘッダは44.1 kHzを示す。
            AacProbeBoundary.failNext.set(true)
            AacProbeBoundary.failNextRecovery.set(true)
            try {
                assertEquals(1, fixture.feedAac(aacBytes("fff85000018004000080ffff")).releases)
                assertFalse(AacProbeBoundary.failNext.get())
                assertFalse(AacProbeBoundary.failNextRecovery.get())
            } finally {
                AacProbeBoundary.failNext.set(false)
                AacProbeBoundary.failNextRecovery.set(false)
            }
            assertTrue(fixture.pipeline.currentPlaybackGenerationForTest() > generation)
            assertEquals(1, pending.releases)
        }
    }

    private fun verifyUnsignaledAacChecksCompleteLayout() {
        val surround = aacBytes("fff84c0003c00476f1a098808004220020640001900002264000190000e0")
        val noPce21 = aacBytes("fff84c000280043910206400019000000c800070")
        withAacStartup { fixture, generation ->
            fixture.feedAac(surround)
            assertContentEquals(aacBytes("118004c40400211000"), fixture.configuredAacAsc())
            assertEquals(1, fixture.feedAac(noPce21).releases)
            assertTrue(fixture.pipeline.currentPlaybackGenerationForTest() > generation)
        }
    }

    private fun verifyWithdrawnPmtAacConfiguration(
        programDefined: Boolean,
        failPresentationProbe: Boolean = false,
    ) {
        val asc = if (programDefined) "118004c40400200003ac1043" else "1190"
        val pcmChannels = if (programDefined) 3 else 2
        val pcmMask = if (programDefined) 0x4000c else AudioFormat.CHANNEL_OUT_STEREO
        val steady = aacBytes(if (programDefined) "fff84c000280043910206400019000000c800070" else "fff84c8002000433b42064000190000e")
        val changed =
            aacBytes(if (programDefined) "fff84c00036004799fa0988080040000206400019000000c800070" else "fff84c4001a004692501182007")
        Fixture(RuntimeEnvironment.getApplication()).use { fixture ->
            val selection = fixture.audioSelection().copy(video = null, audioChannelConfiguration = "2/1")
            val audio = requireNotNull(selection.audio).copy(componentTag = 0x10)
            val withdrawal = selection.copy(audio = audio)
            val signaledAudio = audio.copy(codecFacts = AribCodecFacts(audioConfigHex = asc))
            val initial = withdrawal.copy(audio = signaledAudio)
            val channel = ReflectionHelpers.getField<TunerController.ResolvedChannel>(fixture.pipeline, "activeChannel")
            val started = fixture.pipeline.start(fixture.tuner, channel.copy(serviceType = 2), initial)
            assertTrue(started.startedAudio)
            val session = fixture.audioSession(initial, initial, serviceType = 2, generation = started.generation)
            val controller = ReflectionHelpers.getField<TunerController>(session, "tunerController")
            ReflectionHelpers.setField(controller, "tuneAccepted", true)
            assertFalse(fixture.pipeline.refreshAudioConfig(withdrawal))
            val first =
                if (programDefined) aacBytes("fff84c0003c0044aa9a0988080040003ac1043206400019000000c800070") else steady
            fixture.feedAac(first)
            fixture.feedAac(steady)
            if (failPresentationProbe) {
                AacProbeBoundary.failNext.set(true)
                fixture.feedAac(steady)
                assertFalse(AacProbeBoundary.failNext.get())
                fixture.feedAac(steady)
            }
            assertContentEquals(aacBytes(asc), fixture.configuredAacAsc())
            fixture.applyAacPcmFormat(48_000, channels = pcmChannels, channelMask = pcmMask)
            val filter = ReflectionHelpers.getField<Filter>(fixture.pipeline, "audioFilter")
            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
            val codec = ReflectionHelpers.getField<MediaCodec>(decoder, "codec")
            val track = ReflectionHelpers.getField<AudioTrack>(fixture.pipeline, "audioTrack")
            assertEquals(true, invokeMaybeStartPlayback(session, installAudioLayoutEvent(session, audio)))
            fixture.feedAac(steady)
            assertEquals(started.generation, fixture.pipeline.currentPlaybackGenerationForTest())
            assertContentEquals(aacBytes(asc), fixture.configuredAacAsc())
            assertEquals(audio, ReflectionHelpers.getField<TunerController.AvStreamSelection>(fixture.pipeline, "activeSelection").audio)
            assertTrue(filter === ReflectionHelpers.getField<Filter>(fixture.pipeline, "audioFilter"))
            assertTrue(decoder === ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder"))
            assertTrue(codec === ReflectionHelpers.getField<MediaCodec>(decoder, "codec"))
            assertTrue(track === ReflectionHelpers.getField<AudioTrack>(fixture.pipeline, "audioTrack"))
            assertEquals(pcmMask, track.format.channelMask)

            fixture.feedAac(changed)
            assertTrue(fixture.pipeline.currentPlaybackGenerationForTest() > started.generation)
            assertTrue(filter !== ReflectionHelpers.getField<Filter>(fixture.pipeline, "audioFilter"))
            fixture.feedAac(changed)
            assertContentEquals(aacBytes(if (programDefined) "118004c40400200000" else "1188"), fixture.configuredAacAsc())
            val changedMask = if (programDefined) 0x40c else AudioFormat.CHANNEL_OUT_MONO
            fixture.applyAacPcmFormat(48_000, channels = if (programDefined) 3 else 1, channelMask = changedMask)
            assertEquals(changedMask, ReflectionHelpers.getField<AudioTrack>(fixture.pipeline, "audioTrack").format.channelMask)
        }
    }

    private fun verifyAacProgramChangeDuringPmtWithdrawal(
        pceFirst: Boolean,
        failChangedPce: Boolean = false,
        conflictingPce: Boolean = false,
    ) {
        val ordinary = aacBytes("fff84c00036004799fa0988080040000206400019000000c800070")
        val raised = aacBytes("fff84c0003c0044aa9a0988080040003ac1043206400019000000c800070")
        val second = if (conflictingPce) aacBytes("fff84c0003c0040000a0988080040003ac1043226400019000000c800070") else raised
        val expectedAsc = if (conflictingPce) "118004c40400200000" else "118004c40400200003ac1043"
        val expectedMask = if (conflictingPce) 0x40c else 0x4000c
        val steady = aacBytes("fff84c000280043910206400019000000c800070")
        Fixture(RuntimeEnvironment.getApplication()).use { fixture ->
            val selection = fixture.audioSelection().copy(video = null, audioChannelConfiguration = "2/1")
            val audio = requireNotNull(selection.audio).copy(componentTag = 0x10)
            val signaled = audio.copy(codecFacts = AribCodecFacts(audioConfigHex = "118004c40400200000"))
            val initial = selection.copy(audio = signaled)
            val channel = ReflectionHelpers.getField<TunerController.ResolvedChannel>(fixture.pipeline, "activeChannel")
            val started = fixture.pipeline.start(fixture.tuner, channel.copy(serviceType = 2), initial)
            assertTrue(started.startedAudio)
            val session = fixture.audioSession(initial, initial, serviceType = 2, generation = started.generation)
            val controller = ReflectionHelpers.getField<TunerController>(session, "tunerController")
            ReflectionHelpers.setField(controller, "tuneAccepted", true)
            fixture.feedAac(ordinary)
            assertContentEquals(aacBytes("118004c40400200000"), fixture.configuredAacAsc())
            fixture.applyAacPcmFormat(48_000, channels = 3, channelMask = 0x40c)
            val oldFilter = ReflectionHelpers.getField<Filter>(fixture.pipeline, "audioFilter")
            if (failChangedPce) AacProbeBoundary.failNext.set(true)
            if (pceFirst) fixture.feedAac(second)
            assertFalse(AacProbeBoundary.failNext.get())
            assertEquals(true, invokeMaybeStartPlayback(session, installAudioLayoutEvent(session, audio)))
            assertEquals(!pceFirst, started.generation == fixture.pipeline.currentPlaybackGenerationForTest())
            if (!pceFirst) fixture.feedAac(second)

            val restarted = fixture.pipeline.currentPlaybackGenerationForTest()
            assertTrue(restarted > started.generation)
            assertTrue(oldFilter !== ReflectionHelpers.getField<Filter>(fixture.pipeline, "audioFilter"))
            repeat(3) { fixture.feedAac(steady) }
            assertEquals(restarted, fixture.pipeline.currentPlaybackGenerationForTest())
            assertContentEquals(aacBytes(expectedAsc), fixture.configuredAacAsc())
            fixture.applyAacPcmFormat(48_000, channels = 3, channelMask = expectedMask)
            val track = ReflectionHelpers.getField<AudioTrack>(fixture.pipeline, "audioTrack")
            assertEquals(expectedMask, track.format.channelMask)
            if (conflictingPce) return@use
            val readvertised = audio.copy(codecFacts = AribCodecFacts(audioConfigHex = "118004c40400200003ac1043"))
            assertEquals(true, invokeMaybeStartPlayback(session, installAudioLayoutEvent(session, readvertised)))
            assertEquals(restarted, fixture.pipeline.currentPlaybackGenerationForTest())
            assertEquals(true, invokeMaybeStartPlayback(session, installAudioLayoutEvent(session, audio)))
            fixture.feedAac(steady)
            assertEquals(restarted, fixture.pipeline.currentPlaybackGenerationForTest())
            assertContentEquals(aacBytes("118004c40400200003ac1043"), fixture.configuredAacAsc())
            assertTrue(track === ReflectionHelpers.getField<AudioTrack>(fixture.pipeline, "audioTrack"))
        }
    }

    private fun verifyUnsignaledAacProgramChangeRequiresMatchingElements() {
        val ordinary = aacBytes("fff84c00036004799fa0988080040000206400019000000c800070")
        val conflicting = aacBytes("fff84c0003c0040000a0988080040003ac1043226400019000000c800070")
        val conflictingAndBroken = conflicting.copyOf().apply { this[lastIndex] = 0 }
        val invalidHeight = aacBytes("fff84c0003c004ccb2a0988080040003ac1042206400019000000c800070")
        val raised = aacBytes("fff84c0003c0044aa9a0988080040003ac1043206400019000000c800070")
        val steady = aacBytes("fff84c000280043910206400019000000c800070")
        withAacStartup { fixture, initialGeneration ->
            for (frame in listOf(conflicting, conflictingAndBroken, invalidHeight)) {
                fixture.feedAac(frame)
                assertNull(fixture.configuredAacAsc())
            }
            fixture.feedAac(ordinary)
            fixture.applyAacPcmFormat(48_000, channels = 3, channelMask = 0x40c)
            val initialFilter = ReflectionHelpers.getField<Filter>(fixture.pipeline, "audioFilter")
            val initialTrack = ReflectionHelpers.getField<AudioTrack>(fixture.pipeline, "audioTrack")
            for (frame in listOf(ordinary, conflicting, invalidHeight)) {
                fixture.feedAac(frame)
                repeat(3) { fixture.feedAac(steady) }
                assertEquals(initialGeneration, fixture.pipeline.currentPlaybackGenerationForTest())
                assertEquals(0, Shadow.extract<NativeFilter>(initialFilter).closes)
                assertTrue(initialTrack === ReflectionHelpers.getField<AudioTrack>(fixture.pipeline, "audioTrack"))
                assertContentEquals(aacBytes("118004c40400200000"), fixture.configuredAacAsc())
            }
            AacProbeBoundary.failNext.set(true)
            fixture.feedAac(invalidHeight)
            assertFalse(AacProbeBoundary.failNext.get())
            assertEquals(initialGeneration, fixture.pipeline.currentPlaybackGenerationForTest())
            verifyAacRouteRestart(fixture, initialGeneration)
            val routed = fixture.pipeline.currentPlaybackGenerationForTest()
            assertTrue(routed > initialGeneration)
            for (frame in listOf(conflicting, conflictingAndBroken)) {
                fixture.feedAac(frame)
                assertNull(fixture.configuredAacAsc())
            }
            repeat(3) { fixture.feedAac(steady) }
            assertContentEquals(aacBytes("118004c40400200000"), fixture.configuredAacAsc())
            assertEquals(routed, fixture.pipeline.currentPlaybackGenerationForTest())
            val filter = ReflectionHelpers.getField<Filter>(fixture.pipeline, "audioFilter")
            fixture.feedAac(raised)
            val restarted = fixture.pipeline.currentPlaybackGenerationForTest()
            assertTrue(restarted > routed)
            assertEquals(1, Shadow.extract<NativeFilter>(filter).closes)
            repeat(3) { fixture.feedAac(steady) }
            assertEquals(restarted, fixture.pipeline.currentPlaybackGenerationForTest())
            assertContentEquals(aacBytes("118004c40400200003ac1043"), fixture.configuredAacAsc())
        }
    }

    private fun verifyAacStartupSkipsKnownPceMismatch() {
        val reversedWithoutEnd = aacBytes("fff84c000400040000a0988080042203ac104322640001900002064000190000")
        val duplicated = aacBytes("fff84c000420040000a0988080042203ac104320640001900002064000190000e0")
        val missing = aacBytes("fff84c000280040000a0988080040003ac1043e0")
        val steady = aacBytes("fff84c0002e004fe7f20640001900002264000190000e0")
        val ordinaryAsc = aacBytes("118004c40400211000")
        withAacStartup { fixture, initialGeneration ->
            for (frame in listOf(reversedWithoutEnd, duplicated, missing)) {
                fixture.feedAac(frame)
                assertNull(fixture.configuredAacAsc())
            }
            repeat(3) { fixture.feedAac(steady) }
            assertContentEquals(ordinaryAsc, fixture.configuredAacAsc())
            fixture.applyAacPcmFormat(48_000, channels = 4, channelMask = 0xcc)
            verifyAacRouteRestart(fixture, initialGeneration)
            val routed = fixture.pipeline.currentPlaybackGenerationForTest()
            assertTrue(routed > initialGeneration)
            for (frame in listOf(reversedWithoutEnd, duplicated, missing)) {
                fixture.feedAac(frame)
                assertNull(fixture.configuredAacAsc())
            }
            repeat(3) { fixture.feedAac(steady) }
            assertContentEquals(ordinaryAsc, fixture.configuredAacAsc())
            assertEquals(routed, fixture.pipeline.currentPlaybackGenerationForTest())
        }
    }

    private fun verifyAacChangeFromFixedHeader() {
        val stereo = "fff84c8002000433b42064000190000e"
        val ordinary = "fff84c00036004799fa0988080040000206400019000000c800070"
        verifyAacConfigurationChange(
            stereo,
            "fff84c40028004c5d4a098800000000001182007",
            "fff84c4001a004692501182007",
            "1188",
        )
        verifyAacConfigurationChange(ordinary, "fff84c8002e0045219a09880000400002064000190000e", stereo, "1190")
        verifyAacConfigurationChange(
            ordinary,
            "fff84d40044004428da09900800804220000c800010320000c800011320000c80007",
            "fff84d40034004340800c800010320000c800011320000c80007",
            "11a8",
        )
    }

    private fun verifyAacConfigurationChange(
        initial: String,
        changed: String,
        steady: String,
        asc: String,
    ) {
        withAacStartup { fixture, initialGeneration ->
            fixture.feedAac(aacBytes(initial))
            assertNotNull(fixture.configuredAacAsc())
            val filter = ReflectionHelpers.getField<Filter>(fixture.pipeline, "audioFilter")
            fixture.feedAac(aacBytes(changed))
            val restarted = fixture.pipeline.currentPlaybackGenerationForTest()
            assertTrue(restarted > initialGeneration)
            assertEquals(1, Shadow.extract<NativeFilter>(filter).closes)
            repeat(3) {
                fixture.feedAac(aacBytes(steady))
                assertContentEquals(aacBytes(asc), fixture.configuredAacAsc())
                assertEquals(restarted, fixture.pipeline.currentPlaybackGenerationForTest())
            }
        }
    }

    private fun verifyHeAacWithdrawalKeepsCoreProgramLayout() {
        ShadowMediaCodecList.reset()
        registerAacDecoder(includeHe = true)
        val announced = "2b018802c20200100003ac1043"
        val lc = "130005840400200003ac1043"
        val raised = aacBytes("fff8580003c004b192a0b08080040003ac1043206400019000000c800070")
        val steady = aacBytes("fff858000280044084206400019000000c800070")
        Fixture(RuntimeEnvironment.getApplication()).use { fixture ->
            val selection = fixture.audioSelection().copy(video = null, audioChannelConfiguration = "2/1")
            val audio = requireNotNull(selection.audio).copy(componentTag = 0x10, codec = "AAC-LC")
            val signaled = audio.copy(codec = "HE-AAC", codecFacts = AribCodecFacts(audioConfigHex = announced))
            val initial = selection.copy(audio = signaled)
            val channel = ReflectionHelpers.getField<TunerController.ResolvedChannel>(fixture.pipeline, "activeChannel")
            val started = fixture.pipeline.start(fixture.tuner, channel.copy(serviceType = 2), initial)
            assertTrue(started.startedAudio)
            val session = fixture.audioSession(initial, initial, serviceType = 2, generation = started.generation)
            val controller = ReflectionHelpers.getField<TunerController>(session, "tunerController")
            ReflectionHelpers.setField(controller, "tuneAccepted", true)

            fun profile(): Int {
                val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
                val format = ReflectionHelpers.getField<MediaCodec>(decoder, "codec").inputFormat
                return format.getInteger(MediaFormat.KEY_AAC_PROFILE)
            }

            fixture.feedAac(raised)
            assertTrue(fixture.unavailable.isEmpty(), fixture.unavailable.toString())
            assertContentEquals(aacBytes(announced), fixture.configuredAacAsc())
            assertEquals(MediaCodecInfo.CodecProfileLevel.AACObjectHE, profile())
            assertEquals(true, invokeMaybeStartPlayback(session, installAudioLayoutEvent(session, audio)))
            assertTrue(fixture.pipeline.currentPlaybackGenerationForTest() > started.generation)
            repeat(3) { fixture.feedAac(steady) }
            assertContentEquals(aacBytes(lc), fixture.configuredAacAsc())
            assertEquals(MediaCodecInfo.CodecProfileLevel.AACObjectLC, profile())
            fixture.applyAacPcmFormat(24_000, channels = 3, channelMask = 0x4000c)
            assertEquals(0x4000c, ReflectionHelpers.getField<AudioTrack>(fixture.pipeline, "audioTrack").format.channelMask)
        }
    }

    @Suppress("LongMethod")
    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    @Test
    fun sameAudioSelectionAndPidOnlySwitchKeepVideoAndMediaSync() {
        Fixture().use { fixture ->
            fixture.decoder(false)
            fixture.decoder(true)
            val video = fixture.avFilter(false)
            val oldAudio = fixture.avFilter(true)
            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "videoDecoder")
            val audioDecoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
            val initial = fixture.audioSelection()
            val stream =
                requireNotNull(initial.audio).copy(
                    codec = "AAC-LC",
                    codecFacts = AribCodecFacts(rawDescriptorsHex = "1c0150", profileLevel = "MPEG4_audio_profile_and_level=80"),
                )
            val videoStream =
                requireNotNull(initial.video).copy(
                    codecFacts = AribCodecFacts(avc = AribAvcSignaling(100, 0, 40), rawDescriptorsHex = "28046400281f"),
                )
            val selection = initial.copy(audio = stream, video = videoStream)
            ReflectionHelpers.setField(fixture.pipeline, "activeSelection", selection)
            fixture.attachCodec(audio = true)
            ReflectionHelpers.setField(fixture.pipeline, "audioTrack", newStereoTrack())
            val generation = fixture.pipeline.currentPlaybackGenerationForTest()
            val subtitle = AribElementaryStream(TsPid(0x130), 0x06, 0x30, null, null, isCaption = true)
            val superimpose = AribElementaryStream(TsPid(0x138), 0x06, 0x38, null, null, isSuperimpose = true)
            fixture.executor.callControl(5_000L) {
                ReflectionHelpers.setField(fixture.pipeline, "activeTuner", fixture.tuner)
            }
            fixture.pipeline.refreshCaptionInputs(generation, subtitle, superimpose)
            fixture.drain()
            val active = selection.copy(subtitle = subtitle, superimpose = superimpose)
            assertEquals(active, ReflectionHelpers.getField<Any>(fixture.pipeline, "activeSelection"))

            val pending =
                active.copy(
                    subtitle = subtitle.copy(componentTag = 0x31),
                    superimpose = superimpose.copy(componentTag = 0x39),
                )
            val nativeTuner = Shadow.extract<NativeTuner>(fixture.tuner)
            nativeTuner.failNextOpenAt = "start"
            fixture.pipeline.refreshCaptionInputs(generation, pending.subtitle, null)
            fixture.drain()
            nativeTuner.failNextOpenAt = "start"
            fixture.pipeline.refreshCaptionInputs(generation, null, pending.superimpose)
            fixture.drain()
            assertNull(ReflectionHelpers.getField<Filter?>(fixture.pipeline, "subtitleFilter"))
            assertNull(ReflectionHelpers.getField<Filter?>(fixture.pipeline, "superimposeFilter"))
            assertEquals(active, ReflectionHelpers.getField<Any>(fixture.pipeline, "activeSelection"))

            val reselected = fixture.pipeline.switchAudio(fixture.tuner, pending)
            assertTrue(reselected.switchedAudio)
            assertEquals(listOf("AUDIO_PID_UNCHANGED"), reselected.diagnostics)
            assertEquals(active, ReflectionHelpers.getField<Any>(fixture.pipeline, "activeSelection"))
            assertEquals(0, Shadow.extract<NativeFilter>(oldAudio).closes)
            val next =
                pending.copy(
                    video = videoStream.copy(codecFacts = videoStream.codecFacts.copy(rawDescriptorsHex = "28046400289f")),
                    audio =
                        stream.copy(
                            elementaryPid = TsPid(0x111),
                            codecFacts =
                                stream.codecFacts.copy(
                                    rawDescriptorsHex = "1c0151",
                                    profileLevel = "MPEG4_audio_profile_and_level=81",
                                ),
                        ),
                )
            val result = fixture.pipeline.switchAudio(fixture.tuner, next)
            assertTrue(result.switchedAudio)
            assertEquals(listOf("AUDIO_PID_SWITCHED_VIDEO_PRESERVED"), result.diagnostics)
            val switched = ReflectionHelpers.getField<Any>(fixture.pipeline, "activeSelection")
            assertEquals(active.copy(audio = next.audio, video = next.video), switched)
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
            val changedAvc =
                videoStream.copy(codecFacts = videoStream.codecFacts.copy(avc = AribAvcSignaling(100, 0, 41)))
            val changedVideo = fixture.pipeline.switchAudio(fixture.tuner, next.copy(video = changedAvc, audio = stream))
            assertFalse(changedVideo.switchedAudio)
            assertEquals(listOf("有効な映像Surfaceを待機しています"), changedVideo.diagnostics)
        }
        ShadowMediaCodecList.reset()
        registerAacDecoder()
        verifyPidSwitchToSignaledAac("1190", expectReuse = true)
        verifyPidSwitchToSignaledAac("1188", expectReuse = false)
    }

    private fun verifyPidSwitchToSignaledAac(
        asc: String,
        expectReuse: Boolean,
    ) {
        Fixture(RuntimeEnvironment.getApplication()).use { fixture ->
            val initial = fixture.audioSelection()
            val audio = requireNotNull(initial.audio).copy(codec = "AAC-LC")
            val selection = initial.copy(audio = audio)
            val channel = ReflectionHelpers.getField<TunerController.ResolvedChannel>(fixture.pipeline, "activeChannel")
            val texture = SurfaceTexture(0)
            fixture.codecTexture = texture
            fixture.codecSurface = Surface(texture)
            fixture.pipeline.setSurface(fixture.codecSurface)
            val start = fixture.pipeline.start(fixture.tuner, channel, selection)
            assertTrue(start.startedAudio && start.firstFramePending, start.diagnostics.toString())
            fixture.feedAac(aacBytes("fff84c8002000433b42064000190000e"))
            assertContentEquals(aacBytes("1190"), fixture.configuredAacAsc())
            fixture.applyAacPcmFormat(48_000)
            val oldVideo = ReflectionHelpers.getField<Filter>(fixture.pipeline, "videoFilter")
            val oldAudio = ReflectionHelpers.getField<Filter>(fixture.pipeline, "audioFilter")
            val next = audio.copy(elementaryPid = TsPid(0x111), codecFacts = AribCodecFacts(audioConfigHex = asc))
            val switched = fixture.pipeline.switchAudio(fixture.tuner, selection.copy(audio = next))
            assertTrue(switched.switchedAudio, switched.diagnostics.toString())
            assertEquals(1, Shadow.extract<NativeFilter>(oldAudio).closes)
            assertEquals(if (expectReuse) 0 else 1, Shadow.extract<NativeFilter>(oldVideo).closes)
            assertEquals(expectReuse, start.generation == fixture.pipeline.currentPlaybackGenerationForTest())
            val active = ReflectionHelpers.getField<TunerController.AvStreamSelection>(fixture.pipeline, "activeSelection")
            assertEquals(next, active.audio)
            val stale = mappedMediaEvent()
            deliver(oldAudio, stale)
            fixture.drain()
            assertEquals(0, Shadow.extract<NativeMediaEvent>(stale).blockReads)
            assertEquals(1, Shadow.extract<NativeMediaEvent>(stale).releases)
            val input = if (expectReuse) "fff84c8002000433b42064000190000e" else "fff84c4001a004692501182007"
            val current = fixture.feedAac(aacBytes(input))
            assertContentEquals(aacBytes(asc), fixture.configuredAacAsc())
            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
            val codec = ReflectionHelpers.getField<MediaCodec>(decoder, "codec")
            val output = Shadow.extract<NativeCodec>(codec)
            val queued = CountDownLatch(1)
            output.onInputQueue = { queued.countDown() }
            postCodecCallback(codec, 1, 0, null)
            assertTrue(queued.await(5, TimeUnit.SECONDS))
            assertTrue(output.lastInputBlock === current.block)
        }
    }

    @Test
    fun detachingVideoSurfaceStopsWithoutUnavailableNotification() {
        Fixture().use { fixture ->
            fixture.decoder()
            val selection = fixture.audioSelection()
            val session = fixture.audioSession(selection, selection)
            val notifications = mutableListOf<String>()
            captureSessionNotifications(session, notifications)
            assertTrue(
                ReflectionHelpers.callInstanceMethod<Boolean>(
                    session,
                    "onSetSurfaceOnSessionExecutor",
                    ReflectionHelpers.ClassParameter.from(Surface::class.java, null),
                ),
            )
            assertEquals(PlaybackStartState.Stopped, ReflectionHelpers.getField<PlaybackStartState>(session, "playbackState"))
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            assertFalse("onVideoUnavailable" in notifications)
            assertEquals(null, ReflectionHelpers.getField<Any?>(fixture.pipeline, "videoDecoder"))
        }
    }

    @Test
    fun protectedAacInspectionPreservesCodecInputAndEventLifetime() {
        Fixture().use { fixture ->
            fixture.decoder(audio = true, aac = true)
            val codec = fixture.attachCodec(audio = true, dualAac = true)
            val filter = fixture.avFilter(true)
            val dual = byteArrayOf(-1, -8, 76, 0, 2, 32, 4, 94, 87, 0, -56, 0, 0, 22, 64, 0, 56)
            val dualWithPce = aacBytes("fff84c000320047ca9a09900000002014100c8000016400038")
            // FDKで復号した対照からCRCの1ビットだけを変え、補助判定とデコーダ入力を照合する。
            val wrongCrc = dual.copyOf().apply { this[8] = (this[8].toInt() xor 1).toByte() }
            assertEquals(true, NativeAribSiParser.adtsPresentation(dual).dualMono)
            assertEquals(
                NativeAribSiParser.adtsPresentation(dual).frontPair,
                NativeAribSiParser.adtsPresentation(wrongCrc).frontPair,
            )
            postCodecCallback(codec, 1, 0, null)
            val nativeCodec = Shadow.extract<NativeCodec>(codec)
            for ((index, bytes) in listOf(dual, dualWithPce, wrongCrc).withIndex()) {
                val sample = mediaEvent(bytes.size.toLong(), pts90k = 90_000L + 1_920L * index, offset = 2)
                val block = ReflectionHelpers.callConstructor(MediaCodec.LinearBlock::class.java)
                Shadow.extract<NativeLinearBlock>(block).data = byteArrayOf(0, 0) + bytes + byteArrayOf(0)
                val nativeEvent = Shadow.extract<NativeMediaEvent>(sample)
                nativeEvent.block = block
                val queued = CountDownLatch(1)
                nativeCodec.onInputQueue = { queued.countDown() }
                deliver(filter, sample)
                assertTrue(queued.await(5, TimeUnit.SECONDS))
                assertTrue(nativeCodec.lastInputBlock === block)
                assertEquals(2, nativeCodec.lastInputOffset)
                assertEquals(bytes.size, nativeCodec.lastInputSize)
                assertEquals(((1L shl 32) + 1_920L * index) * 1_000_000L / 90_000L, nativeCodec.lastInputPtsUs)
                assertEquals(0, nativeEvent.releases)
                returnCodecInputAndAwaitEventRelease(codec, sample)
                assertEquals(1, nativeEvent.releases)
            }
        }
    }

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class, RouteDevice::class])
    @Test
    fun confirmedFixedStereoKeepsPresentationWithoutProbingEachFrame() {
        registerAacDecoder()
        val mpeg2 = aacBytes("fff84c8002000433b42064000190000e")
        verifyConfirmedFixedStereo(mpeg2)
        verifyFixedAdtsDoesNotTreatHeaderContinuityAsBodyValidation()
        verifyFixedRateChangeWithFailedPresentation()
        verifyPmtAscRecoversAfterCorruptStartupPce()
    }

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    @Test
    @Suppress("MagicNumber", "LongMethod")
    fun completeAacEventsReachCodecAsWholeAccessUnits() {
        registerAacDecoder()

        val changedInComment = aacBytes("fff854800200047a042064000190000e")
        // PCEのcommentには、CRCを含む32 kHzの完全なADTSフレームが入っている。
        val commented = aacBytes("fff84c000560043111a0988080040010fff854800200047a042064000190000e206400019000000c800070")
        val oldProductAu = aacBytes("fff84c000220045e5700c8000016400038")
        val newProductAu = aacBytes("fff84c8002000433b42064000190000e")
        for ((frame, changed) in listOf(commented to changedInComment, oldProductAu to newProductAu)) {
            withAacStartup { fixture, initialGeneration ->
                val event = mediaEvent(frame.size.toLong(), offset = 2)
                val block = ReflectionHelpers.callConstructor(MediaCodec.LinearBlock::class.java)
                Shadow.extract<NativeLinearBlock>(block).data = byteArrayOf(0, 0) + frame
                val first = Shadow.extract<NativeMediaEvent>(event).also { it.block = block }
                deliver(ReflectionHelpers.getField(fixture.pipeline, "audioFilter"), event)
                fixture.drain()
                // 範囲検査とAAC本文取得だけが元のblockをmapする。
                assertEquals(2, Shadow.extract<NativeLinearBlock>(block).maps)
                val initialAsc =
                    if (frame === commented) {
                        aacBytes("118004c40400200010fff854800200047a042064000190000e")
                    } else {
                        aacBytes("118004c80000001000")
                    }
                assertContentEquals(initialAsc, fixture.configuredAacAsc())
                val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
                val codec = ReflectionHelpers.getField<MediaCodec>(decoder, "codec")
                val native = Shadow.extract<NativeCodec>(codec)
                val queued = CountDownLatch(1)
                native.onInputQueue = { queued.countDown() }
                postCodecCallback(codec, 1, 0, null)
                assertTrue(queued.await(5, TimeUnit.SECONDS))
                assertTrue(native.lastInputBlock === block)
                assertEquals(2, native.lastInputOffset)
                assertEquals(frame.size, native.lastInputSize)
                assertEquals(0, first.releases)
                returnCodecInputAndAwaitEventRelease(codec, event)
                assertEquals(1, first.releases)
                assertEquals(1, fixture.feedAac(changed).releases)
                assertTrue(fixture.pipeline.currentPlaybackGenerationForTest() > initialGeneration)
                fixture.executor.callControl(5_000L) {
                    ReflectionHelpers
                        .getField<PlaybackPipeline.PtsEpochCoordinator>(fixture.pipeline, "ptsEpochCoordinator")
                        .normalize(PlaybackPipeline.PtsTrack.AUDIO, 0L)
                }
                val nextPts90k = 7_680L
                val next = fixture.feedAac(changed, offset = 2, pts90k = nextPts90k)
                val replacement = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
                val nextCodec = ReflectionHelpers.getField<MediaCodec>(replacement, "codec")
                val nextNative = Shadow.extract<NativeCodec>(nextCodec)
                val nextQueued = CountDownLatch(1)
                nextNative.onInputQueue = { nextQueued.countDown() }
                postCodecCallback(nextCodec, 1, 0, null)
                assertTrue(nextQueued.await(5, TimeUnit.SECONDS))
                assertTrue(nextNative.lastInputBlock === next.block)
                assertEquals(2, nextNative.lastInputOffset)
                assertEquals(changed.size, nextNative.lastInputSize)
                assertEquals(((1L shl 32) + nextPts90k) * 1_000_000L / 90_000L, nextNative.lastInputPtsUs)
                assertEquals(0, next.releases)
                val nextReleased = CountDownLatch(1)
                next.onRelease = { nextReleased.countDown() }
                postCodecCallback(nextCodec, 1, 0, null)
                assertTrue(nextReleased.await(5, TimeUnit.SECONDS))
                assertEquals(1, next.releases)
            }
        }
    }

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    @Test
    fun initialAacInferenceFailureWaitsForNextValidFrame() {
        registerAacDecoder()
        val dual = aacBytes("fff84c000220045e5700c8000016400038")
        withAacStartup { fixture, generation ->
            AacProbeBoundary.failNextInferredConfiguration.set(true)
            try {
                assertEquals(0, fixture.feedAac(dual).releases)
                assertFalse(AacProbeBoundary.failNextInferredConfiguration.get())
                assertNull(fixture.configuredAacAsc())
                assertTrue(fixture.unavailable.isEmpty())
                fixture.feedAac(dual)
                assertContentEquals(aacBytes("118004c80000001000"), fixture.configuredAacAsc())
                assertEquals(generation, fixture.pipeline.currentPlaybackGenerationForTest())
                assertTrue(fixture.unavailable.isEmpty())
            } finally {
                AacProbeBoundary.failNextInferredConfiguration.set(false)
            }
        }
    }

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    @Test
    fun failedStartupProbeDoesNotReplacePmtAsc() {
        registerAacDecoder(includeHe = true)
        val stereo = aacBytes("fff84c8002000433b42064000190000e")
        for (pmtAsc in listOf("29900800", "1210")) {
            withAacStartup(pmtAsc) { fixture, _ ->
                AacProbeBoundary.failNextInferredConfiguration.set(true)
                try {
                    fixture.feedAac(stereo)
                    assertFalse(AacProbeBoundary.failNextInferredConfiguration.get())
                    assertNull(fixture.configuredAacAsc())
                    if (pmtAsc == "29900800") {
                        assertTrue(fixture.unavailable.isEmpty())
                        fixture.feedAac(stereo)
                        assertContentEquals(aacBytes(pmtAsc), fixture.configuredAacAsc())
                    } else {
                        assertEquals(
                            PlaybackPipeline.PlaybackUnavailableReason.UNSUPPORTED_AUDIO_STREAM,
                            fixture.unavailable.single().reason,
                        )
                    }
                } finally {
                    AacProbeBoundary.failNextInferredConfiguration.set(false)
                    AacProbeBoundary.failNextRecovery.set(false)
                }
            }
        }
    }

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    @Test
    fun startupRejectsPceIncompatibleWithSignaledStereo() {
        registerAacDecoder()
        val pce4 = aacBytes("fff84c0003c00476f1a098808004220020640001900002264000190000e0")
        withAacStartup("1190") { fixture, _ ->
            assertEquals(1, fixture.feedAac(pce4).releases)
            assertEquals(PlaybackPipeline.PlaybackUnavailableReason.UNSUPPORTED_AUDIO_STREAM, fixture.unavailable.single().reason)
            assertNull(fixture.configuredAacAsc())
        }
    }

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    @Test
    fun fixedAdtsAndVerifiedPceConfigureWithoutSeparateStartupProbe() {
        registerAacDecoder()
        val cases =
            listOf(
                "fff84c8002000433b42064000190000e" to "1190",
                "fff84d40044004428da09900800804220000c800010320000c800011320000c80007" to "11a8",
                "fff84c0003c0044aa9a0988080040003ac1043206400019000000c800070" to "118004c40400200003ac1043",
            )
        for ((frame, asc) in cases) {
            withAacStartup { fixture, generation ->
                AacProbeBoundary.failNextInferredConfiguration.set(true)
                try {
                    fixture.feedAac(aacBytes(frame))
                    assertTrue(AacProbeBoundary.failNextInferredConfiguration.get())
                    assertContentEquals(aacBytes(asc), fixture.configuredAacAsc())
                    assertEquals(generation, fixture.pipeline.currentPlaybackGenerationForTest())
                    assertTrue(fixture.unavailable.isEmpty())
                } finally {
                    AacProbeBoundary.failNextInferredConfiguration.set(false)
                }
            }
        }
    }

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    @Test
    @Suppress("LongMethod")
    fun heldAacFramesUseTypedConfigurationBeforeCodecInput() {
        registerAacDecoder(includeHe = true)
        val pce4 = aacBytes("fff84c0003c00476f1a098808004220020640001900002264000190000e0")
        val pce21 = aacBytes("fff84c000360044a53a0988020040000206400019000060c800070")
        val cases =
            listOf(
                Triple("118004c40400211000", pce4, pce4),
                Triple("118004c40400211000", pce21, pce4),
            )
        for ((pmtAsc, heldFrame, nextFrame) in cases) {
            withAacStartup(pmtAsc) { fixture, _ ->
                AacProbeBoundary.failNextInferredConfiguration.set(true)
                try {
                    val held = fixture.feedAac(heldFrame)
                    assertFalse(AacProbeBoundary.failNextInferredConfiguration.get())
                    assertEquals(0, held.releases)
                    assertNull(fixture.configuredAacAsc())
                    val selected = fixture.feedAac(nextFrame)
                    val compatible = heldFrame === pce4
                    assertEquals(if (compatible) 0 else 1, held.releases)
                    fixture.assertStartupAacSubmissions(if (compatible) listOf(held, selected) else listOf(selected))
                    assertTrue(fixture.unavailable.isEmpty())
                } finally {
                    AacProbeBoundary.failNextInferredConfiguration.set(false)
                }
            }
        }
    }

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    @Test
    fun heldAacWithoutPceUsesFrameLayoutAgainstSelectedAsc() {
        registerAacDecoder()
        val noPce21 = aacBytes("fff84c000280043910206400019000000c800070")
        val raised = aacBytes("fff84c0003c0044aa9a0988080040003ac1043206400019000000c800070")
        val pce22 = aacBytes("fff84c0003c00476f1a098808004220020640001900002264000190000e0")
        for ((pmtAsc, selectedFrame, compatible) in listOf(
            Triple(null, raised, true),
            Triple("118004c40400211000", pce22, false),
        )) {
            withAacStartup(pmtAsc) { fixture, _ ->
                AacProbeBoundary.failNextInferredConfiguration.set(true)
                try {
                    val held = fixture.feedAac(noPce21)
                    assertFalse(AacProbeBoundary.failNextInferredConfiguration.get())
                    assertEquals(0, held.releases)
                    AacProbeBoundary.inheritedMatchTarget = noPce21
                    AacProbeBoundary.inheritedMatchTargetCalls.set(0)
                    val selected = fixture.feedAac(selectedFrame)
                    assertEquals(0, AacProbeBoundary.inheritedMatchTargetCalls.get())
                    assertEquals(2, Shadow.extract<NativeLinearBlock>(requireNotNull(held.block)).maps)
                    assertEquals(if (compatible) 0 else 1, held.releases)
                    fixture.assertStartupAacSubmissions(if (compatible) listOf(held, selected) else listOf(selected))
                    assertTrue(fixture.unavailable.isEmpty())
                } finally {
                    AacProbeBoundary.failNextInferredConfiguration.set(false)
                    AacProbeBoundary.inheritedMatchTarget = null
                    AacProbeBoundary.inheritedMatchTargetCalls.set(0)
                }
            }
        }
    }

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    @Test
    fun startupRecoveryKeepsConfigurationConfirmedOnItsOwnPce() {
        registerAacDecoder()
        val frame = "fff84c0003c0044aa9a0988080040003ac1043206400019000000c800070"
        val asc = "118004c40400200003ac1043"
        withAacStartup { fixture, generation ->
            AacProbeBoundary.failNext.set(true)
            AacProbeBoundary.failNextInferredConfiguration.set(true)
            try {
                fixture.feedAac(aacBytes(frame))
                assertFalse(AacProbeBoundary.failNext.get())
                assertFalse(AacProbeBoundary.failNextInferredConfiguration.get())
                assertContentEquals(aacBytes(asc), fixture.configuredAacAsc())
                assertEquals(generation, fixture.pipeline.currentPlaybackGenerationForTest())
                assertTrue(fixture.unavailable.isEmpty())
            } finally {
                AacProbeBoundary.failNext.set(false)
                AacProbeBoundary.failNextInferredConfiguration.set(false)
            }
        }
    }

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    @Test
    fun startupRejectsDisprovedRecoveryInputBeforeCodecConfiguration() {
        registerAacDecoder()
        verifyUndeterminedAacDoesNotFillStartupQueue()
        val program = aacBytes("fff84c000360044a53a0988020040000206400019000060c800070")
        val extra = program + byteArrayOf(0)
        extra[3] = ((extra[3].toInt() and 0xfc) or (extra.size ushr 11)).toByte()
        extra[4] = (extra.size ushr 3).toByte()
        extra[5] = ((extra[5].toInt() and 0x1f) or (extra.size shl 5)).toByte()
        val asc = "118004c40100200000"
        for (failPresentation in listOf(false, true)) {
            withAacStartup(asc) { fixture, _ ->
                AacProbeBoundary.failNext.set(failPresentation)
                try {
                    assertEquals(1, fixture.feedAac(extra).releases)
                    assertFalse(AacProbeBoundary.failNext.get())
                    assertNull(fixture.configuredAacAsc())
                    fixture.feedAac(program)
                    assertContentEquals(aacBytes(asc), fixture.configuredAacAsc())
                    assertTrue(fixture.unavailable.isEmpty())
                } finally {
                    AacProbeBoundary.failNext.set(false)
                }
            }
        }
    }

    private fun verifyUndeterminedAacDoesNotFillStartupQueue() {
        val unknown = aacWithUnparsedCouplingElement(aacBytes("fff84c000280043910206400019000000c800070"))
        val valid = aacBytes("fff84c00036004799fa0988080040000206400019000000c800070")
        val inferred = aacBytes("fff84c000280043910206400019000000c800070")
        for ((count, frame) in listOf(1 to valid, 95 to valid, 96 to valid, 96 to inferred)) {
            withAacStartup { fixture, generation ->
                val rejected = List(count) { fixture.feedAac(unknown) }
                assertTrue(rejected.all { it.releases == 1 })
                assertNull(fixture.configuredAacAsc())
                val selected = fixture.feedAac(frame)
                val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
                val codec = ReflectionHelpers.getField<MediaCodec>(decoder, "codec")
                val native = Shadow.extract<NativeCodec>(codec)
                val submitted = mutableListOf<MediaCodec.LinearBlock?>()
                native.onInputQueue = { submitted.add(native.lastInputBlock) }
                repeat(2) { postCodecCallback(codec, 1, it, null) }
                fixture.drainCodecCallbacks()
                assertEquals(listOf(selected.block), submitted)
                assertEquals(generation, fixture.pipeline.currentPlaybackGenerationForTest())
                assertTrue(fixture.unavailable.isEmpty())
                fixture.pipeline.stop()
                assertTrue(rejected.all { it.releases == 1 })
                assertEquals(1, selected.releases)
            }
        }
    }

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    @Test
    fun failedPresentationObservationsRejectSelectedAndHeldAacMismatch() {
        registerAacDecoder()
        val mono = aacBytes("fff84c0001a004c92701182007")
        val pce21 = aacBytes("fff84c000360044a53a0988020040000206400019000060c800070")
        val pce22 = aacBytes("fff84c0003c00476f1a098808004220020640001900002264000190000e0")
        val badDse = aacBytes("fff84c00018004000080ffff")
        val cases = listOf(mono to null, pce21 to "118004c40400211000", badDse to "118004c40400211000")
        for ((heldFrame, pmtAsc) in cases) {
            withAacStartup(pmtAsc) { fixture, _ ->
                AacProbeBoundary.missingPresentationFor = heldFrame
                AacProbeBoundary.failNextInferredConfiguration.set(pmtAsc != null)
                AacProbeBoundary.failNextRecovery.set(heldFrame === badDse)
                try {
                    val held = fixture.feedAac(heldFrame)
                    assertEquals(0, held.releases)
                    val selected = fixture.feedAac(pce22)
                    assertContentEquals(aacBytes("118004c40400211000"), fixture.configuredAacAsc())
                    assertEquals(
                        1,
                        held.releases,
                        "held=${heldFrame.joinToString("") { "%02x".format(it) }} pmt=$pmtAsc",
                    )
                    val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
                    val codec = ReflectionHelpers.getField<MediaCodec>(decoder, "codec")
                    val native = Shadow.extract<NativeCodec>(codec)
                    val queued = CountDownLatch(1)
                    native.onInputQueue = { queued.countDown() }
                    postCodecCallback(codec, 1, 0, null)
                    assertTrue(queued.await(5, TimeUnit.SECONDS))
                    assertTrue(native.lastInputBlock === selected.block)
                    assertTrue(fixture.unavailable.isEmpty())
                } finally {
                    AacProbeBoundary.missingPresentationFor = null
                    AacProbeBoundary.failNextInferredConfiguration.set(false)
                }
            }
        }
    }

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    @Test
    fun selectedAacWithoutPresentationRejectsConfirmedPmtMismatch() {
        registerAacDecoder()
        val asc = "118004c40400211000"
        val noPce21 = aacBytes("fff84c000280043910206400019000000c800070")
        val mono = aacBytes("fff84c0001a004c92701182007")
        for (frame in listOf(noPce21, mono)) {
            withAacStartup(asc) { fixture, _ ->
                AacProbeBoundary.missingPresentationFor = frame
                try {
                    val rejected = fixture.feedAac(frame)
                    assertEquals(false, NativeAribSiParser.matchesInheritedAacConfiguration(frame, aacBytes(asc)))
                    assertEquals(1, rejected.releases)
                    assertContentEquals(aacBytes(asc), fixture.configuredAacAsc())
                    assertTrue(fixture.unavailable.isEmpty())
                } finally {
                    AacProbeBoundary.missingPresentationFor = null
                }
            }
        }
    }

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    @Test
    fun pceLayoutUsesConfirmedCoreAcrossSelectedAndHeldFrames() {
        registerAacDecoder()
        val asc = "118004c40400211000"
        val pce21 = aacBytes("fff84c000360044a53a0988020040000206400019000060c800070")
        val pce22 = aacBytes("fff84c0003c00476f1a098808004220020640001900002264000190000e0")
        for ((first, rejected) in listOf(pce21 to true, pce22 to false)) {
            withAacStartup(asc) { fixture, _ ->
                val initial = fixture.feedAac(first)
                val next = fixture.feedAac(pce22)
                assertEquals(if (rejected) 1 else 0, initial.releases)
                assertContentEquals(aacBytes(asc), fixture.configuredAacAsc())
                val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
                val codec = ReflectionHelpers.getField<MediaCodec>(decoder, "codec")
                val native = Shadow.extract<NativeCodec>(codec)
                val expected = if (rejected) listOf(next.block) else listOf(initial.block, next.block)
                val queued = CountDownLatch(expected.size)
                val submitted = mutableListOf<MediaCodec.LinearBlock?>()
                native.onInputQueue = {
                    submitted.add(native.lastInputBlock)
                    queued.countDown()
                }
                repeat(expected.size) { postCodecCallback(codec, 1, it, null) }
                assertTrue(queued.await(5, TimeUnit.SECONDS))
                assertEquals(expected, submitted)
            }
        }
    }

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    @Test
    fun confirmedSignaledDualMonoDoesNotRepeatHeaderMatch() {
        registerAacDecoder()
        val asc = "118004c80000001000"
        val dual = aacBytes("fff84c000220045e5700c8000016400038")
        withAacStartup(asc) { fixture, generation ->
            fixture.feedAac(dual)
            assertContentEquals(aacBytes(asc), fixture.configuredAacAsc())
            AacProbeBoundary.inheritedMatchTarget = dual
            AacProbeBoundary.inheritedMatchTargetCalls.set(0)
            val observedBefore = AacProbeBoundary.observedMatches.get()
            try {
                repeat(8) { assertEquals(0, fixture.feedAac(dual).releases) }
                assertEquals(8, AacProbeBoundary.observedMatches.get() - observedBefore)
                assertEquals(0, AacProbeBoundary.inheritedMatchTargetCalls.get())
                assertEquals(generation, fixture.pipeline.currentPlaybackGenerationForTest())
            } finally {
                AacProbeBoundary.inheritedMatchTarget = null
                AacProbeBoundary.inheritedMatchTargetCalls.set(0)
            }
        }
    }

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    @Test
    fun omittedPceDoesNotClearConfirmedHeightMismatch() {
        registerAacDecoder()
        withAacStartup("118004c80000001000") { fixture, _ ->
            val omitted = aacBytes("fff84c000220045e5700c8000016400038")
            val raised = aacBytes("fff84c000360049b06a0990000000203ac40f400c8000016400038")
            val ordinary = aacBytes("fff84c000320047ca9a09900000002014100c8000016400038")
            assertEquals(0, fixture.feedAac(omitted).releases)
            assertEquals(1, fixture.feedAac(raised).releases)
            assertEquals(1, fixture.feedAac(omitted).releases)
            assertEquals(0, fixture.feedAac(ordinary).releases)
            assertEquals(0, fixture.feedAac(omitted).releases)
        }
    }

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    @Test
    fun configuredPmtRejectsLaterIncompatiblePce() {
        registerAacDecoder()
        val pce21 = aacBytes("fff84c00036004799fa0988080040000206400019000000c800070")
        val pce22 = aacBytes("fff84c0003c00476f1a098808004220020640001900002264000190000e0")
        val noPce21 = aacBytes("fff84c000280043910206400019000000c800070")
        withAacStartup("118004c40400211000") { fixture, _ ->
            val first = fixture.feedAac(pce22)
            assertContentEquals(aacBytes("118004c40400211000"), fixture.configuredAacAsc())
            val rejected = fixture.feedAac(pce21)
            assertEquals(1, rejected.releases)
            val mpeg2Pce21 = aacBytes("fff84c0003c0044aa9a0988080040003ac1043206400019000000c800070")
            assertEquals(1, fixture.feedAac(mpeg2Pce21).releases)
            val matchesBeforeUnchangedInput = AacProbeBoundary.observedMatches.get()
            assertEquals(1, fixture.feedAac(noPce21).releases)
            assertEquals(1, AacProbeBoundary.observedMatches.get() - matchesBeforeUnchangedInput)
            AacProbeBoundary.failNext.set(true)
            assertEquals(1, fixture.feedAac(noPce21).releases)
            assertFalse(AacProbeBoundary.failNext.get())
            AacProbeBoundary.failNext.set(true)
            try {
                assertEquals(1, fixture.feedAac(pce21).releases)
                assertFalse(AacProbeBoundary.failNext.get())
                AacProbeBoundary.failNext.set(true)
                AacProbeBoundary.failNextRecovery.set(true)
                assertEquals(1, fixture.feedAac(noPce21).releases)
                assertFalse(AacProbeBoundary.failNextRecovery.get())
            } finally {
                AacProbeBoundary.failNext.set(false)
                AacProbeBoundary.failNextRecovery.set(false)
            }
            val duplicated = aacBytes("fff84c000420040000a0988080042203ac104320640001900002064000190000e0")
            assertEquals(1, fixture.feedAac(duplicated).releases)
            AacProbeBoundary.failNext.set(true)
            assertEquals(1, fixture.feedAac(duplicated).releases)
            assertFalse(AacProbeBoundary.failNext.get())
            AacProbeBoundary.failNext.set(true)
            AacProbeBoundary.failNextRecovery.set(true)
            assertEquals(1, fixture.feedAac(duplicated).releases)
            assertFalse(AacProbeBoundary.failNextRecovery.get())
            assertEquals(0, first.releases)
            assertContentEquals(aacBytes("118004c40400211000"), fixture.configuredAacAsc())
            assertTrue(fixture.unavailable.isEmpty())
        }
    }

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    @Test
    fun heldPceRetainsItsOwnCoreAfterTransientProbeFailure() {
        registerAacDecoder()
        val pce22 = aacBytes("fff84c0003c00476f1a098808004220020640001900002264000190000e0")
        withAacStartup("118004c40400211000") { fixture, _ ->
            AacProbeBoundary.failNext.set(true)
            AacProbeBoundary.failNextInferredConfiguration.set(true)
            try {
                val held = fixture.feedAac(pce22)
                assertEquals(0, held.releases)
                assertNull(fixture.configuredAacAsc())
                val probesBeforeSelection = AacProbeBoundary.presentationProbes.get()
                val selected = fixture.feedAac(pce22)
                assertEquals(probesBeforeSelection + 1, AacProbeBoundary.presentationProbes.get())
                assertContentEquals(aacBytes("118004c40400211000"), fixture.configuredAacAsc())
                assertEquals(0, held.releases)
                val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
                val codec = ReflectionHelpers.getField<MediaCodec>(decoder, "codec")
                val native = Shadow.extract<NativeCodec>(codec)
                val queued = CountDownLatch(2)
                val submitted = mutableListOf<MediaCodec.LinearBlock?>()
                native.onInputQueue = {
                    submitted.add(native.lastInputBlock)
                    queued.countDown()
                }
                repeat(2) { postCodecCallback(codec, 1, it, null) }
                assertTrue(queued.await(5, TimeUnit.SECONDS))
                assertEquals(listOf(held.block, selected.block), submitted)
            } finally {
                AacProbeBoundary.failNext.set(false)
                AacProbeBoundary.failNextInferredConfiguration.set(false)
            }
        }
    }

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    @Test
    fun failedPmtProbeDoesNotTurnConfirmedHeaderMismatchIntoCorruptFrameRejection() {
        registerAacDecoder()
        val program = aacBytes("fff84c000360044a53a0988020040000206400019000060c800070")
        val corrupt = program.copyOf().apply { this[10] = 0xa8.toByte() }
        val trailingByte = (program + byteArrayOf(0)).apply { this[5] = (this[5].toInt() + 32).toByte() }
        for (frame in listOf(program, corrupt, trailingByte)) {
            withAacStartup("128005440100200000") { fixture, _ ->
                AacProbeBoundary.failNext.set(frame === corrupt)
                AacProbeBoundary.failNextSignaledConfiguration.set(true)
                AacProbeBoundary.failNextInheritedMatch.set(true)
                try {
                    fixture.feedAac(frame)
                    assertEquals(
                        PlaybackPipeline.PlaybackUnavailableReason.UNSUPPORTED_AUDIO_STREAM,
                        fixture.unavailable.single().reason,
                    )
                    assertNull(fixture.configuredAacAsc())
                } finally {
                    AacProbeBoundary.failNext.set(false)
                    AacProbeBoundary.failNextSignaledConfiguration.set(false)
                    AacProbeBoundary.failNextInheritedMatch.set(false)
                }
            }
        }
    }

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    @Test
    fun heAacPmtKeepsConfirmedLcCoreOnPresentationFailure() {
        registerAacDecoder(includeHe = true)
        val asc = "29900800"
        val stereo = aacBytes("fff84c8002000433b42064000190000e")
        withAacStartup(asc) { fixture, _ ->
            AacProbeBoundary.failNext.set(true)
            try {
                val first = fixture.feedAac(stereo)
                assertEquals(0, first.releases)
                assertContentEquals(aacBytes(asc), fixture.configuredAacAsc())
                val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
                val codec = ReflectionHelpers.getField<MediaCodec>(decoder, "codec")
                val native = Shadow.extract<NativeCodec>(codec)
                val queued = CountDownLatch(1)
                native.onInputQueue = { queued.countDown() }
                postCodecCallback(codec, 1, 0, null)
                assertTrue(queued.await(5, TimeUnit.SECONDS))
                assertTrue(native.lastInputBlock === first.block)
            } finally {
                AacProbeBoundary.failNext.set(false)
            }
        }
    }

    private fun withAacStartup(
        pmtAsc: String? = null,
        test: (Fixture, Long) -> Unit,
    ) {
        Fixture(RuntimeEnvironment.getApplication()).use { fixture ->
            val original = fixture.audioSelection().copy(video = null)
            val selection =
                if (pmtAsc == null) {
                    original
                } else {
                    original.copy(
                        audio = checkNotNull(original.audio).copy(codecFacts = AribCodecFacts(audioConfigHex = pmtAsc)),
                    )
                }
            val channel = ReflectionHelpers.getField<TunerController.ResolvedChannel>(fixture.pipeline, "activeChannel")
            val start = fixture.pipeline.start(fixture.tuner, channel.copy(serviceType = 2), selection)
            assertTrue(start.startedAudio)
            test(fixture, start.generation)
        }
    }

    private fun verifyPmtAscRecoversAfterCorruptStartupPce() {
        val program = aacBytes("fff84c00036004799fa0988080040000206400019000000c800070")
        val asc = aacBytes("118004c40400200000")
        val corrupt = aacBytes("fff84c00036004799fa0908080040000206400019000000c800070")
        val mismatch =
            assertFailsWith<AacConfigurationProbeException> {
                NativeAribSiParser.probeAacConfiguration(corrupt, "128005440100200000")
            }
        assertFalse(mismatch.disproved)
        val malformed =
            assertFailsWith<AacConfigurationProbeException> {
                NativeAribSiParser.probeAacConfiguration(corrupt, "118004c40400200000")
            }
        assertTrue(malformed.disproved)
        Fixture().use { fixture ->
            val selection = fixture.audioSelection().copy(video = null)
            val audio = requireNotNull(selection.audio)
            val signaled = selection.copy(audio = audio.copy(codecFacts = AribCodecFacts(audioConfigHex = "118004c40400200000")))
            val channel = ReflectionHelpers.getField<TunerController.ResolvedChannel>(fixture.pipeline, "activeChannel")
            val started = fixture.pipeline.start(fixture.tuner, channel.copy(serviceType = 2), signaled)
            assertTrue(started.startedAudio)
            val rejected = fixture.feedAac(corrupt)
            assertEquals(1, rejected.releases)
            assertNull(fixture.configuredAacAsc())
            assertTrue(fixture.unavailable.isEmpty())
            fixture.feedAac(program)
            assertContentEquals(asc, fixture.configuredAacAsc())
            assertEquals(started.generation, fixture.pipeline.currentPlaybackGenerationForTest())
        }
    }

    private fun verifyFixedRateChangeWithFailedPresentation() {
        val initial = aacBytes("fff84c8002000433b42064000190000e")
        val changed = aacBytes("fff854800200047a042064000190000e")
        Fixture().use { fixture ->
            val selection = fixture.audioSelection().copy(video = null)
            val channel = ReflectionHelpers.getField<TunerController.ResolvedChannel>(fixture.pipeline, "activeChannel")
            val started = fixture.pipeline.start(fixture.tuner, channel.copy(serviceType = 2), selection)
            assertTrue(started.startedAudio)
            repeat(2) { fixture.feedAac(initial) }
            assertContentEquals(aacBytes("1190"), fixture.configuredAacAsc())
            val oldFilter = ReflectionHelpers.getField<Filter>(fixture.pipeline, "audioFilter")
            AacProbeBoundary.failNext.set(true)
            fixture.feedAac(changed)
            assertFalse(AacProbeBoundary.failNext.get())
            val restarted = fixture.pipeline.currentPlaybackGenerationForTest()
            assertTrue(restarted > started.generation)
            assertEquals(1, Shadow.extract<NativeFilter>(oldFilter).closes)
            repeat(3) {
                AacProbeBoundary.failNext.set(true)
                fixture.feedAac(changed)
                assertFalse(AacProbeBoundary.failNext.get())
                assertContentEquals(aacBytes("1290"), fixture.configuredAacAsc())
                assertEquals(restarted, fixture.pipeline.currentPlaybackGenerationForTest())
            }
        }
    }

    private fun verifyConfirmedFixedStereo(frame: ByteArray) {
        val malformed = frame.copyOf().also { it[it.lastIndex] = 0 }
        val leadingPce = malformed.copyOf().also { it[9] = 0xa0.toByte() }
        assertNull(NativeAribSiParser.adtsPresentation(malformed).dualMono)
        assertFalse(NativeAribSiParser.adtsPresentation(malformed).fixedAdtsConfiguration)
        assertTrue(NativeAribSiParser.adtsPresentation(leadingPce).hasProgramConfig)
        Fixture().use { fixture ->
            val selection = fixture.audioSelection().copy(video = null)
            val channel = ReflectionHelpers.getField<TunerController.ResolvedChannel>(fixture.pipeline, "activeChannel")
            val start = fixture.pipeline.start(fixture.tuner, channel.copy(serviceType = 2), selection)
            assertTrue(start.startedAudio)

            fixture.feedAac(malformed)
            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
            assertNull(receivedDualMono(decoder))
            val beforeConfirmation = AacProbeBoundary.presentationProbes.get()
            fixture.feedAac(frame)
            assertEquals(beforeConfirmation + 1, AacProbeBoundary.presentationProbes.get())
            assertEquals(false, receivedDualMono(decoder))
            val fixedChecks = AacProbeBoundary.confirmedAdtsChecks.get()
            fixture.feedAac(frame)
            fixture.feedAac(frame, offset = 3)
            fixture.feedAac(malformed)
            assertEquals(beforeConfirmation + 1, AacProbeBoundary.presentationProbes.get())
            assertEquals(fixedChecks + 3, AacProbeBoundary.confirmedAdtsChecks.get())
            assertEquals(false, receivedDualMono(decoder))

            fixture.feedAac(leadingPce)
            assertEquals(beforeConfirmation + 2, AacProbeBoundary.presentationProbes.get())
            assertContentEquals(aacBytes("1190"), fixture.configuredAacAsc())
            assertEquals(start.generation, fixture.pipeline.currentPlaybackGenerationForTest())
        }
    }

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    @Test
    fun confirmedFixedMonoSkipsDetailedParsingUntilStereoSwitch() {
        registerAacDecoder()
        val mono = aacBytes("fff84c4001a004692501182007")
        val stereo = aacBytes("fff84c8002000433b42064000190000e")
        assertEquals(false, NativeAribSiParser.adtsPresentation(mono).dualMono)
        Fixture().use { fixture ->
            val selection = fixture.audioSelection().copy(video = null)
            val channel = ReflectionHelpers.getField<TunerController.ResolvedChannel>(fixture.pipeline, "activeChannel")
            val start = fixture.pipeline.start(fixture.tuner, channel.copy(serviceType = 2), selection)
            assertTrue(start.startedAudio)
            fixture.feedAac(mono)
            assertContentEquals(aacBytes("1188"), fixture.configuredAacAsc())

            val probes = AacProbeBoundary.presentationProbes.get()
            val confirmedAdtsChecks = AacProbeBoundary.confirmedAdtsChecks.get()
            repeat(3) { fixture.feedAac(mono) }
            assertEquals(probes, AacProbeBoundary.presentationProbes.get())
            assertEquals(confirmedAdtsChecks + 3, AacProbeBoundary.confirmedAdtsChecks.get())
            assertEquals(start.generation, fixture.pipeline.currentPlaybackGenerationForTest())

            fixture.feedAac(stereo)
            assertEquals(probes + 1, AacProbeBoundary.presentationProbes.get())
            assertEquals(confirmedAdtsChecks + 4, AacProbeBoundary.confirmedAdtsChecks.get())
            assertTrue(fixture.pipeline.currentPlaybackGenerationForTest() > start.generation)
            fixture.feedAac(stereo)
            assertContentEquals(aacBytes("1190"), fixture.configuredAacAsc())
            val probesAfterSwitch = AacProbeBoundary.presentationProbes.get()
            fixture.feedAac(stereo)
            assertEquals(probesAfterSwitch, AacProbeBoundary.presentationProbes.get())
            assertEquals(confirmedAdtsChecks + 5, AacProbeBoundary.confirmedAdtsChecks.get())
        }
        verifyFixedSurroundHeaderChecks()
    }

    private fun verifyFixedSurroundHeaderChecks() {
        val frames =
            listOf(
                "fff84cc0028004efc60000000100000000000070",
                "fff84d00030004d582000000010000000000000100000380",
                "fff84d40034004612e0000000100000000000011000000000007",
                "fff84d8003c0043d52000000010000000000001100000000000300000038",
            )
        Fixture().use { fixture ->
            val selection = fixture.audioSelection().copy(video = null)
            val channel = ReflectionHelpers.getField<TunerController.ResolvedChannel>(fixture.pipeline, "activeChannel")
            assertTrue(fixture.pipeline.start(fixture.tuner, channel.copy(serviceType = 2), selection).startedAudio)
            for ((index, hex) in frames.withIndex()) {
                val frame = aacBytes(hex)
                assertTrue(NativeAribSiParser.adtsPresentation(frame).fixedAdtsConfiguration)
                val previousGeneration = fixture.pipeline.currentPlaybackGenerationForTest()
                fixture.feedAac(frame)
                if (index != 0) {
                    assertTrue(fixture.pipeline.currentPlaybackGenerationForTest() > previousGeneration)
                    fixture.feedAac(frame)
                }
                assertContentEquals(byteArrayOf(0x11, (0x98 + 8 * index).toByte()), fixture.configuredAacAsc())
                val probes = AacProbeBoundary.presentationProbes.get()
                val checks = AacProbeBoundary.confirmedAdtsChecks.get()
                repeat(3) { fixture.feedAac(frame) }
                assertEquals(probes, AacProbeBoundary.presentationProbes.get())
                assertEquals(checks + 3, AacProbeBoundary.confirmedAdtsChecks.get())
            }
        }
    }

    private fun registerAacDecoder(includeHe: Boolean = false) {
        val profiles = mutableListOf(MediaCodecInfo.CodecProfileLevel.AACObjectLC)
        if (includeHe) profiles += MediaCodecInfo.CodecProfileLevel.AACObjectHE
        val capabilities =
            MediaCodecInfoBuilder.CodecCapabilitiesBuilder
                .newBuilder()
                .setMediaFormat(MediaFormat.createAudioFormat(MediaFormat.MIMETYPE_AUDIO_AAC, 48_000, 2))
                .setProfileLevels(profiles.map { value -> MediaCodecInfo.CodecProfileLevel().apply { profile = value } }.toTypedArray())
                .build()
        ShadowMediaCodecList.addCodec(
            MediaCodecInfoBuilder
                .newBuilder()
                .setName("c2.android.aac.decoder")
                .setCapabilities(capabilities)
                .build(),
        )
    }

    @Suppress("LongMethod")
    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class, RouteDevice::class])
    @Test
    fun inBandAacConfigurationChangeReconfiguresThroughNewFilter() {
        registerAacDecoder()
        val stereo48 = byteArrayOf(-1, -8, 76, -128, 2, 0, 4, 51, -76, 32, 100, 0, 1, -112, 0, 14)
        val stereo32 = aacBytes("fff854800200047a042064000190000e")
        val parser = NativeAribSiParser
        val observed48 = parser.adtsPresentation(stereo48)
        assertEquals(48_000, parser.configurationFromObservation(observed48)?.samplingFrequency)
        assertEquals(false, parser.adtsPresentation(stereo32).dualMono)
        assertNull(parser.probeAacConfiguration(byteArrayOf(), null))
        assertEquals(32_000, parser.probeAacConfiguration(stereo32, null)?.samplingFrequency)
        val dual48 = byteArrayOf(-1, -8, 76, 0, 2, 32, 4, 94, 87, 0, -56, 0, 0, 22, 64, 0, 56)

        val dual48WithComment = aacBytes("fff84c000320047ca9a09900000002014100c8000016400038")
        val pce3 = aacBytes("fff84c00036004799fa0988080040000206400019000000c800070")
        val pce4 = aacBytes("fff84c0003c00476f1a098808004220020640001900002264000190000e0")
        val invalidPce3 = pce3.copyOf()
        invalidPce3[10] = (invalidPce3[10].toInt() xor 0x08).toByte()
        // 同じ2/1、2/2のraw data blockから先頭PCEを除き、ADTS長とprotection_absentを合わせた入力。
        val noPce3 = aacBytes("fff84c000280043910206400019000000c800070")
        val noPce4 = aacBytes("fff84c0002e004fe7f20640001900002264000190000e0")
        verifyAacFrameWithoutPce(noPce3)
        verifyAacFrameWithoutPce(noPce4)
        val stereoAsc = byteArrayOf(0x11, 0x90.toByte())
        val dualAsc =
            checkNotNull(
                NativeAribSiParser
                    .probeAacConfiguration(dual48, null, inferMissingPceLayout = true),
            ).audioSpecificConfig
        Fixture(RuntimeEnvironment.getApplication()).use { fixture ->
            val original = fixture.audioSelection()
            val channel = ReflectionHelpers.getField<TunerController.ResolvedChannel>(fixture.pipeline, "activeChannel")
            val selection = original.copy(video = null)
            val start = fixture.pipeline.start(fixture.tuner, channel.copy(serviceType = 2), selection)
            assertTrue(start.startedAudio, start.diagnostics.toString())

            fun feed(
                filter: Filter,
                frame: ByteArray,
            ): NativeMediaEvent {
                val event = mediaEvent(frame.size.toLong())
                val block = ReflectionHelpers.callConstructor(MediaCodec.LinearBlock::class.java)
                Shadow.extract<NativeLinearBlock>(block).data = frame
                val nativeEvent = Shadow.extract<NativeMediaEvent>(event).also { it.block = block }
                deliver(filter, event)
                fixture.drain()
                return nativeEvent
            }

            fun currentFilter(): Filter = ReflectionHelpers.getField(fixture.pipeline, "audioFilter")

            fun configuredCodec(expectedAsc: ByteArray): MediaCodec {
                val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
                assertContentEquals(expectedAsc, configuredAacAsc(decoder))
                return ReflectionHelpers.getField(decoder, "codec")
            }

            fun supplyCodecInputs(
                codec: MediaCodec,
                count: Int,
            ) {
                repeat(count) { postCodecCallback(codec, 1, it, null) }
                val delivered = CountDownLatch(1)
                ReflectionHelpers.getField<Handler>(fixture.pipeline, "codecCallbackHandler").post { delivered.countDown() }
                assertTrue(delivered.await(5, TimeUnit.SECONDS))
                fixture.drain()
                val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
                assertEquals(1, ReflectionHelpers.getField<Collection<Int>>(decoder, "availableInputIndexes").size)
            }

            var filter = currentFilter()
            feed(filter, stereo48)
            var codec = configuredCodec(stereoAsc)
            feed(filter, stereo48)
            assertEquals(start.generation, fixture.pipeline.currentPlaybackGenerationForTest())
            assertTrue(filter === currentFilter() && codec === configuredCodec(stereoAsc))
            supplyCodecInputs(codec, 3)

            val asc3 = aacBytes("118004c40400200000")
            val asc4 = aacBytes("118004c40400211000")
            val swappedNoPce4 = aacBytes("fff84c0002e004981622640001900002064000190000e0")
            assertEquals(false, NativeAribSiParser.matchesInheritedAacConfiguration(noPce3, asc4))
            assertEquals(false, NativeAribSiParser.matchesInheritedAacConfiguration(noPce4, asc3))
            assertEquals(true, NativeAribSiParser.matchesInheritedAacConfiguration(noPce4, asc4))
            assertEquals(false, NativeAribSiParser.matchesInheritedAacConfiguration(swappedNoPce4, asc4))
            val transitions =
                listOf(
                    Triple(stereo32, byteArrayOf(0x12, 0x90.toByte()), stereo32),
                    Triple(stereo48, stereoAsc, stereo48),
                    Triple(dual48, dualAsc, dual48),
                    Triple(stereo48, stereoAsc, stereo48),
                    Triple(pce3, asc3, pce3),
                    Triple(pce4, asc4, pce4),
                    Triple(dual48, dualAsc, dual48),
                    Triple(pce3, asc3, noPce3),
                    Triple(pce4, asc4, noPce4),
                    Triple(noPce3, asc3, pce3),
                    Triple(pce4, asc4, noPce4),
                    // 旧Filterの2/1候補より、新Filterが先頭で受けた2/2 PCEを優先する。
                    Triple(pce3, asc4, pce4),
                )
            for ((frame, asc, followUp) in transitions) {
                val previousGeneration = fixture.pipeline.currentPlaybackGenerationForTest()
                val oldCodec = Shadow.extract<NativeCodec>(codec)
                if (frame === noPce3) {
                    val undecidable = NativeAribSiParser.adtsPresentation(invalidPce3)
                    assertTrue(undecidable.hasProgramConfig)
                    assertNull(undecidable.dualMono)
                    assertFailsWith<IllegalArgumentException> { NativeAribSiParser.probeAacConfiguration(invalidPce3, null) }
                    assertEquals(1, feed(filter, invalidPce3).releases)
                    val same = feed(filter, noPce4)
                    supplyCodecInputs(codec, 1)
                    assertTrue(oldCodec.lastInputBlock === same.block)
                    assertEquals(previousGeneration, fixture.pipeline.currentPlaybackGenerationForTest())
                }
                val queuedBlock = checkNotNull(oldCodec.lastInputBlock)
                val trigger = feed(filter, frame)
                assertEquals(1, trigger.releases)
                assertTrue(oldCodec.lastInputBlock === queuedBlock)
                assertEquals(1, Shadow.extract<NativeFilter>(filter).closes)
                assertTrue(fixture.pipeline.currentPlaybackGenerationForTest() > previousGeneration)
                val nextFilter = currentFilter()
                assertTrue(nextFilter !== filter)
                feed(nextFilter, followUp)
                val nextCodec = configuredCodec(asc)
                assertTrue(nextCodec !== codec)
                val nextGeneration = fixture.pipeline.currentPlaybackGenerationForTest()
                val sameConfigurationFrames =
                    if (frame === dual48) listOf(dual48WithComment, dual48, dual48WithComment) else listOf(followUp)
                for (sameFrame in sameConfigurationFrames) {
                    feed(nextFilter, sameFrame)
                    assertEquals(nextGeneration, fixture.pipeline.currentPlaybackGenerationForTest())
                    assertTrue(nextFilter === currentFilter() && nextCodec === configuredCodec(asc))
                }
                supplyCodecInputs(nextCodec, sameConfigurationFrames.size + 2)
                verifyAacOutputWithoutRepeatedPce(fixture, nextCodec, nextGeneration, frame, followUp)
                filter = nextFilter
                codec = nextCodec
            }
            val previousGeneration = fixture.pipeline.currentPlaybackGenerationForTest()
            verifyAacRouteRestart(fixture, previousGeneration)
            assertEquals(1, Shadow.extract<NativeFilter>(filter).closes)
            assertTrue(previousGeneration < fixture.pipeline.currentPlaybackGenerationForTest())
            val undecidable = aacWithUnparsedCouplingElement(noPce4)
            assertNull(NativeAribSiParser.matchesInheritedAacConfiguration(undecidable, asc4))
            feed(currentFilter(), undecidable)
            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
            assertNull(ReflectionHelpers.getField<MediaCodec?>(decoder, "codec"))
            feed(currentFilter(), noPce4)
            val routedCodec = configuredCodec(asc4)
            assertTrue(routedCodec !== codec)
            supplyCodecInputs(routedCodec, 3)
            val routedGeneration = fixture.pipeline.currentPlaybackGenerationForTest()
            verifyAacOutputWithoutRepeatedPce(fixture, routedCodec, routedGeneration, pce4, noPce4)
        }
    }

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class, RouteDevice::class])
    @Test
    fun dualMonoKeepsPceAscWhenFramesOmitPce() {
        registerAacDecoder()
        // DSE参照を持つPCEと、同じ2 SCE・DSEを持つPCEなし対照。
        val withPce = aacBytes("fff84c00038004ca94a0990004000200000000000010000020004ab8")
        val withoutPce = aacBytes("fff84c0002800459350000000010000020004ab8")
        val asc = aacBytes("118004c80020001000")
        assertEquals(true, NativeAribSiParser.adtsPresentation(withPce).dualMono)
        assertEquals(true, NativeAribSiParser.matchesInheritedAacConfiguration(withoutPce, asc))
        withAacStartup { fixture, initialGeneration ->
            fixture.feedAac(withPce)
            assertContentEquals(asc, fixture.configuredAacAsc())
            fixture.applyAacPcmFormat(48_000)
            // 補助判定だけを失効させ、起動済みCodecで同じ配置を再照合させる。
            AacProbeBoundary.failNext.set(true)
            fixture.feedAac(withoutPce)
            assertFalse(AacProbeBoundary.failNext.get())
            fixture.feedAac(withoutPce)
            assertEquals(initialGeneration, fixture.pipeline.currentPlaybackGenerationForTest())
            assertContentEquals(asc, fixture.configuredAacAsc())

            verifyAacRouteRestart(fixture, initialGeneration)
            val generation = fixture.pipeline.currentPlaybackGenerationForTest()
            assertTrue(generation > initialGeneration)
            fixture.verifyRestartedAac(asc, withPce, withoutPce, generation)
            fixture.feedAac(withPce)
            assertEquals(generation, fixture.pipeline.currentPlaybackGenerationForTest())
            fixture.feedAac(withoutPce)
            assertEquals(generation, fixture.pipeline.currentPlaybackGenerationForTest())
            assertContentEquals(asc, fixture.configuredAacAsc())

            val stereo = aacBytes("fff84c8002000433b42064000190000e")
            fixture.feedAac(stereo)
            val changed = fixture.pipeline.currentPlaybackGenerationForTest()
            assertTrue(changed > generation)
            fixture.verifyRestartedAac(aacBytes("1190"), withPce, stereo, changed)
        }
    }

    private fun Fixture.configuredAacAsc(): ByteArray? {
        val decoder = ReflectionHelpers.getField<Any?>(pipeline, "audioDecoder") ?: return null
        return configuredAacAsc(decoder)
    }

    private fun configuredAacAsc(decoder: Any): ByteArray? {
        val codec = ReflectionHelpers.getField<MediaCodec?>(decoder, "codec")
        val csd = codec?.inputFormat?.getByteBuffer("csd-0")?.duplicate() ?: return null
        return ByteArray(csd.remaining()).also { csd.get(it) }
    }

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class, RouteDevice::class])
    @Test
    fun aacPceIsNotRequiredAfterPcmChangeOrRouteChangeFollowingJniFailure() {
        registerAacDecoder()
        val pce = aacBytes("fff84c0003c00476f1a098808004220020640001900002264000190000e0")
        val noPce = aacBytes("fff84c0002e004fe7f20640001900002264000190000e0")
        val asc = aacBytes("118004c40400211000")
        withAacStartup { fixture, initialGeneration ->
            fixture.feedAac(pce)
            fixture.applyAacPcmFormat(48_000)
            fixture.applyAacPcmFormat(32_000)
            val changed = fixture.pipeline.currentPlaybackGenerationForTest()
            assertTrue(changed > initialGeneration)
            fixture.verifyRestartedAac(asc, pce, noPce, changed)
            AacProbeBoundary.failNext.set(true)
            fixture.feedAac(noPce)
            assertFalse(AacProbeBoundary.failNext.get())
            verifyAacRouteRestart(fixture, changed)
            val routed = fixture.pipeline.currentPlaybackGenerationForTest()
            assertTrue(routed > changed)

            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
            val inherited = assertNotNull(ReflectionHelpers.getField<AribAacConfiguration?>(decoder, "startupAacConfiguration"))
            AacProbeBoundary.failNextObservedMatch.set(true)
            AacProbeBoundary.failNextInheritedMatch.set(true)
            val pending =
                try {
                    fixture.feedAac(noPce).also {
                        assertFalse(AacProbeBoundary.failNextObservedMatch.get())
                        assertFalse(AacProbeBoundary.failNextInheritedMatch.get())
                    }
                } finally {
                    AacProbeBoundary.failNextObservedMatch.set(false)
                    AacProbeBoundary.failNextInheritedMatch.set(false)
                }
            assertEquals(routed, fixture.pipeline.currentPlaybackGenerationForTest())
            assertNull(ReflectionHelpers.getField<MediaCodec?>(decoder, "codec"))
            assertTrue(inherited === ReflectionHelpers.getField<AribAacConfiguration?>(decoder, "startupAacConfiguration"))
            assertEquals(0, pending.releases)
            assertTrue(
                ShadowLog.getLogsForTag(LogTags.TIS).any {
                    it.msg.startsWith("PLAYBACK_AAC_PRESENTATION_FAILED ") && it.msg.contains("generation=$routed reason=JNI_INPUT")
                },
            )

            fixture.verifyRestartedAac(asc, pce, noPce, routed)
            val codec = ReflectionHelpers.getField<MediaCodec>(decoder, "codec")
            assertTrue(pending.block === Shadow.extract<NativeCodec>(codec).lastInputBlock)
        }
    }

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class, RouteDevice::class])
    @Test
    fun routedAacDiscardsOnlyIncompatiblePendingFrames() = verifyPendingAacAfterRoute(failMatch = false)

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class, RouteDevice::class])
    @Test
    fun pendingAacObservedMatchJniFailureUsesIndependentFrameCheck() = verifyPendingAacAfterRoute(failMatch = true)

    private fun verifyPendingAacAfterRoute(failMatch: Boolean) {
        registerAacDecoder()
        val pce4 = aacBytes("fff84c0003c00476f1a098808004220020640001900002264000190000e0")
        val noPce3 = aacBytes("fff84c000280043910206400019000000c800070")
        val noPce4 = aacBytes("fff84c0002e004fe7f20640001900002264000190000e0")
        val asc4 = aacBytes("118004c40400211000")
        withAacStartup { fixture, initialGeneration ->
            fixture.feedAac(pce4)
            fixture.applyAacPcmFormat(48_000)
            verifyAacRouteRestart(fixture, initialGeneration)
            val generation = fixture.pipeline.currentPlaybackGenerationForTest()
            assertTrue(generation > initialGeneration)

            assertEquals(false, NativeAribSiParser.matchesInheritedAacConfiguration(noPce3, asc4))
            AacProbeBoundary.failNextInferredConfiguration.set(true)
            val mismatched =
                try {
                    fixture.feedAac(noPce3)
                } finally {
                    AacProbeBoundary.failNextInferredConfiguration.set(false)
                }
            val undecidable = fixture.feedAac(undecidableProtectedAac(noPce4, asc4))
            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
            assertNull(ReflectionHelpers.getField<MediaCodec?>(decoder, "codec"))
            assertEquals(0, mismatched.releases)
            assertEquals(0, undecidable.releases)

            AacProbeBoundary.failNextObservedMatch.set(failMatch)
            val configured = fixture.feedAac(pce4)
            assertFalse(AacProbeBoundary.failNextObservedMatch.get())
            val codec = assertNotNull(ReflectionHelpers.getField<MediaCodec?>(decoder, "codec"))
            val nativeCodec = Shadow.extract<NativeCodec>(codec)
            val queuedBlocks = mutableListOf<MediaCodec.LinearBlock?>()
            nativeCodec.onInputQueue = { queuedBlocks.add(nativeCodec.lastInputBlock) }
            repeat(3) { postCodecCallback(codec, 1, it, null) }
            val delivered = CountDownLatch(1)
            ReflectionHelpers.getField<Handler>(fixture.pipeline, "codecCallbackHandler").post { delivered.countDown() }
            assertTrue(delivered.await(5, TimeUnit.SECONDS))
            fixture.drain()

            val compatible = listOf(undecidable.block, configured.block)
            assertEquals(compatible, queuedBlocks)
            assertEquals(1, mismatched.releases)
            assertEquals(0, undecidable.releases)
            assertEquals(0, configured.releases)
            fixture.applyAacPcmFormat(48_000)
            verifyAacDecodedOutput(fixture, codec, generation, pce4.size)
            fixture.pipeline.stop()
            for (event in listOf(mismatched, undecidable, configured)) {
                assertEquals(1, event.releases)
                assertEquals(1, Shadow.extract<NativeLinearBlock>(requireNotNull(event.block)).recycles)
            }
        }
    }

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class, RouteDevice::class])
    @Test
    fun routedAacCanConfigureWithFullStartupQueue() {
        registerAacDecoder()
        val unknown = aacWithUnparsedCouplingElement(aacBytes("fff84c000280043910206400019000000c800070"))
        val pce = aacBytes("fff84c0003c00476f1a098808004220020640001900002264000190000e0")
        val inferred = aacBytes("fff84c0002e004fe7f20640001900002264000190000e0")
        for ((count, next) in listOf(1 to pce, 95 to pce, 96 to pce, 96 to inferred)) {
            withAacStartup { fixture, original ->
                fixture.feedAac(pce)
                fixture.applyAacPcmFormat(48_000)
                verifyAacRouteRestart(fixture, original)
                val generation = fixture.pipeline.currentPlaybackGenerationForTest()
                val held = List(count) { fixture.feedAac(unknown) }
                assertTrue(held.all { it.releases == 0 })
                assertNull(fixture.configuredAacAsc())
                if (count == 96) {
                    assertEquals(1, fixture.feedAac(unknown).releases)
                    assertNull(fixture.configuredAacAsc())
                }

                val valid = fixture.feedAac(next)
                assertContentEquals(aacBytes("118004c40400211000"), fixture.configuredAacAsc())
                val accepted = held + valid
                fixture.assertStartupAacSubmissions(accepted)
                assertEquals(generation, fixture.pipeline.currentPlaybackGenerationForTest())
                assertTrue(fixture.unavailable.isEmpty())
                fixture.pipeline.stop()
                assertTrue(accepted.all { it.releases == 1 })
            }
        }
    }

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    @Test
    fun aacRestartRetainsUndeterminedFramesWithoutInheritedAsc() {
        registerAacDecoder()
        val unknown = aacWithUnparsedCouplingElement(aacBytes("fff84c000280043910206400019000000c800070"))
        val dualMono = aacBytes("fff84c000220045e5700c8000016400038")
        val stereo = aacBytes("fff84c8002000433b42064000190000e")
        val corrupt = aacBytes("fff84c00018004000080ffff")
        verifyFirstAudioFilterAfterVideoOnlyStartup(unknown, dualMono)
        verifyRestartBeforeFirstAacConfiguration(unknown, dualMono)
        for (viaSession in listOf(false, true)) {
            for (changePid in listOf(false, true)) {
                for ((count, matchingHeader) in listOf(1 to true, 1 to false, 96 to true)) {
                    withAacStartup(if (changePid) null else "118004c80000001000") { fixture, generation ->
                        val context = "session=$viaSession pidChanged=$changePid count=$count matchingHeader=$matchingHeader"
                        val initial = fixture.feedAac(dualMono)
                        fixture.assertStartupAacSubmissions(listOf(initial))
                        fixture.applyAacPcmFormat(48_000)
                        if (changePid) {
                            // 旧Codecを維持したまま、同一ヘッダの破損AUで引継ぎ候補を失効させる。
                            assertEquals(1, fixture.feedAac(corrupt).releases, context)
                            assertEquals(generation, fixture.pipeline.currentPlaybackGenerationForTest(), context)
                        }
                        val previous =
                            ReflectionHelpers.getField<TunerController.AvStreamSelection>(fixture.pipeline, "activeSelection")
                        val oldAudio = requireNotNull(previous.audio)
                        val nextAudio =
                            oldAudio.copy(
                                elementaryPid = if (changePid) TsPid(0x111) else oldAudio.elementaryPid,
                                codecFacts = oldAudio.codecFacts.copy(audioConfigHex = null),
                            )
                        if (viaSession) {
                            val session = fixture.audioSession(previous, previous, serviceType = 2, generation = generation)
                            val controller = ReflectionHelpers.getField<TunerController>(session, "tunerController")
                            ReflectionHelpers.setField(controller, "tuneAccepted", true)
                            assertEquals(true, invokeMaybeStartPlayback(session, installAudioLayoutEvent(session, nextAudio)))
                        } else {
                            val switched = fixture.pipeline.switchAudio(fixture.tuner, previous.copy(audio = nextAudio))
                            assertTrue(switched.switchedAudio, switched.diagnostics.toString())
                        }

                        assertTrue(fixture.pipeline.currentPlaybackGenerationForTest() > generation, context)
                        val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
                        assertNull(ReflectionHelpers.getField<AribAacConfiguration?>(decoder, "startupAacConfiguration"), context)
                        val held = List(count) { fixture.feedAac(unknown) }
                        assertTrue(held.all { it.releases == 0 }, context)
                        if (count == 96) assertEquals(1, fixture.feedAac(unknown).releases, context)
                        val successor = fixture.feedAac(if (matchingHeader) dualMono else stereo)
                        fixture.assertStartupAacSubmissions(if (matchingHeader) held + successor else listOf(successor))
                        assertTrue(held.all { it.releases == if (matchingHeader) 0 else 1 }, context)
                        fixture.pipeline.stop()
                        assertTrue((held + successor).all { it.releases == 1 }, context)
                        assertTrue(fixture.unavailable.isEmpty(), context)
                    }
                }
            }
        }
    }

    private fun verifyFirstAudioFilterAfterVideoOnlyStartup(
        unknown: ByteArray,
        dualMono: ByteArray,
    ) {
        for (priorStartup in listOf("videoOnly", "audioFilterFailure", "missingSurface")) {
            Fixture(RuntimeEnvironment.getApplication()).use { fixture ->
                val selection = fixture.audioSelection()
                val channel = ReflectionHelpers.getField<TunerController.ResolvedChannel>(fixture.pipeline, "activeChannel")
                val videoOnly = selection.copy(audio = null)
                fixture.codecTexture = SurfaceTexture(0)
                fixture.codecSurface = Surface(fixture.codecTexture)
                if (priorStartup != "missingSurface") fixture.pipeline.setSurface(fixture.codecSurface)
                val tuner = Shadow.extract<NativeTuner>(fixture.tuner)
                tuner.rejectNextAudioStart = priorStartup == "audioFilterFailure"
                val initial = if (priorStartup == "videoOnly") videoOnly else selection
                val first = fixture.pipeline.start(fixture.tuner, channel, initial)
                assertFalse(first.startedAudio, priorStartup)
                assertEquals(priorStartup != "missingSurface", first.firstFramePending, priorStartup)
                assertNull(ReflectionHelpers.getField<Filter?>(fixture.pipeline, "audioFilter"))

                when (priorStartup) {
                    "videoOnly" -> {
                        val session = fixture.audioSession(selection, selection, generation = first.generation)
                        val controller = ReflectionHelpers.getField<TunerController>(session, "tunerController")
                        ReflectionHelpers.setField(controller, "tuneAccepted", true)
                        val request = PlaybackStartRequest(videoOnly, requiresCas = false, casLinkageReady = false)
                        ReflectionHelpers.setField(session, "playbackState", PlaybackStartState.Started(request, first.generation))
                        ReflectionHelpers.setField(session, "surface", fixture.codecSurface)
                        val service = installAudioLayoutEvent(session, requireNotNull(selection.audio), selection.video)
                        assertEquals(false, invokeMaybeStartPlayback(session, service))
                        val state = ReflectionHelpers.getField<PlaybackStartState>(session, "playbackState")
                        assertTrue(state is PlaybackStartState.WaitingFirstOutput)
                        assertTrue(fixture.pipeline.currentPlaybackGenerationForTest() > first.generation)
                    }

                    "audioFilterFailure" -> {
                        val nextAudio = requireNotNull(selection.audio).copy(elementaryPid = TsPid(0x111))
                        val switched = fixture.pipeline.switchAudio(fixture.tuner, selection.copy(audio = nextAudio))
                        assertTrue(switched.switchedAudio, switched.diagnostics.toString())
                    }

                    else -> {
                        fixture.pipeline.setSurface(fixture.codecSurface)
                        assertTrue(fixture.pipeline.start(fixture.tuner, channel, selection).startedAudio)
                    }
                }

                val rejected = fixture.feedAac(unknown)
                assertEquals(1, rejected.releases, priorStartup)
                assertNull(fixture.configuredAacAsc(), priorStartup)
                val accepted = fixture.feedAac(dualMono)
                fixture.assertStartupAacSubmissions(listOf(accepted))
                fixture.pipeline.stop()
                assertEquals(1, rejected.releases, priorStartup)
                assertEquals(1, accepted.releases, priorStartup)
            }
        }
    }

    private fun verifyRestartBeforeFirstAacConfiguration(
        unknown: ByteArray,
        dualMono: ByteArray,
    ) {
        withAacStartup { fixture, generation ->
            val selection = ReflectionHelpers.getField<TunerController.AvStreamSelection>(fixture.pipeline, "activeSelection")
            val channel = ReflectionHelpers.getField<TunerController.ResolvedChannel>(fixture.pipeline, "activeChannel")
            val oldFilter = assertNotNull(ReflectionHelpers.getField<Filter?>(fixture.pipeline, "audioFilter"))
            assertNull(fixture.configuredAacAsc())
            val restarted = fixture.pipeline.start(fixture.tuner, channel, selection)
            assertTrue(restarted.startedAudio && restarted.generation > generation)
            assertEquals(1, Shadow.extract<NativeFilter>(oldFilter).closes)
            val held = fixture.feedAac(unknown)
            assertEquals(0, held.releases)
            assertNull(fixture.configuredAacAsc())
            val successor = fixture.feedAac(dualMono)
            fixture.assertStartupAacSubmissions(listOf(held, successor))
            fixture.pipeline.stop()
            assertEquals(1, held.releases)
            assertEquals(1, successor.releases)
        }
    }

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    @Test
    fun initialAacProbesAtCapacityAfterTransientConfigurationFailures() {
        registerAacDecoder()
        val asc = "118004c80000001000"
        val dual = aacBytes("fff84c000220045e5700c8000016400038")
        val conflictingHeader = aacBytes("fff84c8002000433b42064000190000e")
        for (count in listOf(95, 96)) {
            for (signaled in listOf(null, asc)) {
                withAacStartup(signaled) { fixture, generation ->
                    val held = fixture.holdAacAfterProbeFailures(count, dual, signaled != null)
                    val valid = fixture.feedAac(dual)
                    assertContentEquals(aacBytes(asc), fixture.configuredAacAsc())
                    fixture.assertStartupAacSubmissions(held + valid)
                    assertEquals(generation, fixture.pipeline.currentPlaybackGenerationForTest())
                    assertTrue(fixture.unavailable.isEmpty())
                    fixture.pipeline.stop()
                    assertTrue((held + valid).all { it.releases == 1 })
                }
            }
            withAacStartup(asc) { fixture, _ ->
                val held = fixture.holdAacAfterProbeFailures(count, dual, signaled = true)
                val rejected = fixture.feedAac(conflictingHeader)
                assertEquals(
                    PlaybackPipeline.PlaybackUnavailableReason.UNSUPPORTED_AUDIO_STREAM,
                    fixture.unavailable.single().reason,
                )
                assertEquals(1, rejected.releases)
                assertTrue(held.all { it.releases == 1 })
            }
        }
    }

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class, RouteDevice::class])
    @Test
    fun routedAacReconcilesTriggerAtFullStartupQueue() {
        registerAacDecoder()
        val asc = "118004c80000001000"
        val dual = aacBytes("fff84c000220045e5700c8000016400038")
        val unknown = aacWithUnparsedCouplingElement(aacBytes("fff84c000280043910206400019000000c800070"))
        val conflicts =
            listOf(
                "fff84c00036004799fa0988080040000206400019000000c800070",
                "fff84c000280043910206400019000000c800070",
                "fff84c0003c00476f1a098808004220020640001900002264000190000e0",
                "fff84c0002e004fe7f20640001900002264000190000e0",
            ).map(::aacBytes)
        for (count in listOf(95, 96)) {
            for (conflict in conflicts) {
                withAacStartup(asc) { fixture, generation ->
                    fixture.feedAac(dual)
                    fixture.applyAacPcmFormat(48_000)
                    verifyAacRouteRestart(fixture, generation)
                    val held = fixture.holdAacAfterProbeFailures(count, unknown, signaled = true)
                    val rejected = fixture.feedAac(conflict)
                    assertEquals(1, rejected.releases)
                    val valid = fixture.feedAac(dual)
                    assertContentEquals(aacBytes(asc), fixture.configuredAacAsc())
                    fixture.assertStartupAacSubmissions(held + valid)
                    assertTrue(fixture.unavailable.isEmpty())
                    fixture.pipeline.stop()
                    assertTrue((held + valid + rejected).all { it.releases == 1 })
                }
            }
        }
    }

    private fun Fixture.holdAacAfterProbeFailures(
        count: Int,
        frame: ByteArray,
        signaled: Boolean,
    ): List<NativeMediaEvent> {
        val failure =
            if (signaled) {
                AacProbeBoundary.failNextSignaledConfiguration
            } else {
                AacProbeBoundary.failNextInferredConfiguration
            }
        val events =
            List(count) {
                failure.set(true)
                try {
                    feedAac(frame).also { assertFalse(failure.get()) }
                } finally {
                    failure.set(false)
                }
            }
        assertTrue(events.all { it.releases == 0 })
        assertNull(configuredAacAsc())
        return events
    }

    private fun receivedDualMono(decoder: Any): Boolean? =
        ReflectionHelpers.getField<Any?>(decoder, "receivedAacPresentation")?.let {
            ReflectionHelpers.getField(it, "dualMono")
        }

    private fun Fixture.assertStartupAacSubmissions(accepted: List<NativeMediaEvent>) {
        val decoder = ReflectionHelpers.getField<Any>(pipeline, "audioDecoder")
        val codec = assertNotNull(ReflectionHelpers.getField<MediaCodec?>(decoder, "codec"))
        val native = Shadow.extract<NativeCodec>(codec)
        val submitted = mutableListOf<MediaCodec.LinearBlock?>()
        native.onInputQueue = { submitted.add(native.lastInputBlock) }
        accepted.indices.forEach { postCodecCallback(codec, 1, it, null) }
        drainCodecCallbacks()
        assertEquals(accepted.map { it.block }, submitted)
    }

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class, RouteDevice::class])
    @Test
    fun routeRestartInfersAacLayoutAfterInheritedAscMismatch() {
        registerAacDecoder()
        val pce4 = aacBytes("fff84c0003c00476f1a098808004220020640001900002264000190000e0")
        val noPce3 = aacBytes("fff84c000280043910206400019000000c800070")
        val asc3 = aacBytes("118004c40400200000")
        withAacStartup { fixture, initialGeneration ->
            fixture.feedAac(pce4)
            fixture.applyAacPcmFormat(48_000)
            verifyAacRouteRestart(fixture, initialGeneration)
            val generation = fixture.pipeline.currentPlaybackGenerationForTest()
            assertTrue(generation > initialGeneration)

            val first = fixture.feedAac(noPce3)
            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
            assertContentEquals(asc3, configuredAacAsc(decoder))
            fixture.feedAac(noPce3)
            val codec = ReflectionHelpers.getField<MediaCodec>(decoder, "codec")
            val nativeCodec = Shadow.extract<NativeCodec>(codec)
            postCodecCallback(codec, 1, 0, null)
            assertTrue(nativeCodec.inputQueued.await(5, TimeUnit.SECONDS))
            fixture.drain()
            assertTrue(first.block === nativeCodec.lastInputBlock)
            assertEquals(0, first.releases)
            verifyAacOutputWithoutRepeatedPce(fixture, codec, generation, pce4, noPce3)
        }
        verifyAacFirstFrameAfterPcmRestart(pce4, noPce3, asc3)
        verifyAacFirstFrameAfterPmtWithdrawal(pce4, noPce3, asc3)
        verifyAacFirstFrameAfterIsolatedPidSwitch(noPce3, asc3)
    }

    private fun verifyAacFirstFrameAfterPcmRestart(
        pce: ByteArray,
        evidence: ByteArray,
        expectedAsc: ByteArray,
    ) {
        withAacStartup { fixture, generation ->
            fixture.feedAac(pce)
            fixture.applyAacPcmFormat(48_000)
            fixture.applyAacPcmFormat(44_100)
            assertTrue(fixture.pipeline.currentPlaybackGenerationForTest() > generation)
            fixture.verifyFirstAacFrameReplacesStartupAsc(evidence, expectedAsc)
        }
    }

    private fun verifyAacFirstFrameAfterPmtWithdrawal(
        pce: ByteArray,
        evidence: ByteArray,
        expectedAsc: ByteArray,
    ) {
        Fixture(RuntimeEnvironment.getApplication()).use { fixture ->
            val selection = fixture.audioSelection().copy(video = null)
            val audio = requireNotNull(selection.audio)
            val asc = "118004c40400211000"
            val initial = selection.copy(audio = audio.copy(codecFacts = AribCodecFacts(audioConfigHex = asc)))
            val channel =
                ReflectionHelpers
                    .getField<TunerController.ResolvedChannel>(
                        fixture.pipeline,
                        "activeChannel",
                    ).copy(serviceType = 2)
            assertTrue(fixture.pipeline.start(fixture.tuner, channel, initial).startedAudio)
            fixture.feedAac(pce)
            assertContentEquals(aacBytes(asc), fixture.configuredAacAsc())
            assertTrue(fixture.pipeline.start(fixture.tuner, channel, selection).startedAudio)
            fixture.verifyFirstAacFrameReplacesStartupAsc(evidence, expectedAsc)
        }
    }

    private fun verifyAacFirstFrameAfterIsolatedPidSwitch(
        evidence: ByteArray,
        expectedAsc: ByteArray,
    ) {
        val dualMono = aacBytes("fff84c00038004ca94a0990004000200000000000010000020004ab8")
        withAacStartup { fixture, generation ->
            fixture.feedAac(dualMono)
            fixture.applyAacPcmFormat(48_000)
            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
            val codec = ReflectionHelpers.getField<MediaCodec>(decoder, "codec")
            val native = Shadow.extract<NativeCodec>(codec)
            postCodecCallback(codec, 1, 0, null)
            assertTrue(native.inputQueued.await(5, TimeUnit.SECONDS))
            fixture.drain()
            val selection = ReflectionHelpers.getField<TunerController.AvStreamSelection>(fixture.pipeline, "activeSelection")
            val next = selection.copy(audio = requireNotNull(selection.audio).copy(elementaryPid = TsPid(0x111)))
            val switched = fixture.pipeline.switchAudio(fixture.tuner, next)
            assertTrue(switched.switchedAudio, switched.diagnostics.toString())
            assertTrue(fixture.pipeline.currentPlaybackGenerationForTest() > generation)
            fixture.verifyFirstAacFrameReplacesStartupAsc(evidence, expectedAsc)
        }
    }

    private fun Fixture.verifyFirstAacFrameReplacesStartupAsc(
        evidence: ByteArray,
        expectedAsc: ByteArray,
    ) {
        val decoder = ReflectionHelpers.getField<Any>(pipeline, "audioDecoder")
        assertNotNull(ReflectionHelpers.getField<AribAacConfiguration?>(decoder, "startupAacConfiguration"))
        assertNull(configuredAacAsc())
        feedAac(evidence)
        assertContentEquals(expectedAsc, configuredAacAsc())
    }

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class, RouteDevice::class])
    @Test
    fun switchedAudioCanReuseAscVerifiedOnTheNewInput() {
        registerAacDecoder()
        val pce = aacBytes("fff84c00038004ca94a0990004000200000000000010000020004ab8")
        val noPce = aacBytes("fff84c0002800459350000000010000020004ab8")
        val asc = aacBytes("118004c80020001000")
        Fixture(RuntimeEnvironment.getApplication()).use { fixture ->
            val selection = fixture.audioSelection().copy(video = null)
            val channel = ReflectionHelpers.getField<TunerController.ResolvedChannel>(fixture.pipeline, "activeChannel")
            val start = fixture.pipeline.start(fixture.tuner, channel.copy(serviceType = 2), selection)
            assertTrue(start.startedAudio)
            fixture.feedAac(pce)
            fixture.applyAacPcmFormat(48_000)
            val previousFilter = ReflectionHelpers.getField<Filter>(fixture.pipeline, "audioFilter")
            val previousCallback = ReflectionHelpers.getField<FilterCallback>(previousFilter, "mCallback")
            val next = selection.copy(audio = requireNotNull(selection.audio).copy(elementaryPid = TsPid(0x111)))
            assertTrue(fixture.pipeline.switchAudio(fixture.tuner, next).switchedAudio)
            val nextFilter = ReflectionHelpers.getField<Filter>(fixture.pipeline, "audioFilter")
            assertTrue(nextFilter !== previousFilter)
            assertEquals(1, Shadow.extract<NativeFilter>(previousFilter).closes)
            val late = mappedMediaEvent()
            previousCallback.onFilterEvent(previousFilter, arrayOf(late))
            fixture.drain()
            assertEquals(0, Shadow.extract<NativeMediaEvent>(late).blockReads)
            assertEquals(1, Shadow.extract<NativeMediaEvent>(late).releases)
            fixture.feedAac(undecidableProtectedAac(noPce, asc))
            fixture.assertNoAacRestartCandidate()
            assertEquals(true, NativeAribSiParser.matchesInheritedAacConfiguration(noPce, asc))
            val matching = fixture.feedAac(noPce)
            assertEquals(0, matching.releases)
            assertContentEquals(asc, fixture.configuredAacAsc())
            val currentDecoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
            val codec = ReflectionHelpers.getField<MediaCodec>(currentDecoder, "codec")
            val native = Shadow.extract<NativeCodec>(codec)
            val matchingQueued = CountDownLatch(1)
            native.onInputQueue = {
                if (native.lastInputBlock === matching.block) matchingQueued.countDown()
            }
            repeat(2) { postCodecCallback(codec, 1, it, null) }
            assertTrue(matchingQueued.await(5, TimeUnit.SECONDS))
            fixture.drain()
            val active = ReflectionHelpers.getField<TunerController.AvStreamSelection>(fixture.pipeline, "activeSelection")
            assertEquals(next.audio, active.audio)
            val generation = fixture.pipeline.currentPlaybackGenerationForTest()
            verifyAacRouteRestart(fixture, generation)
            val routed = fixture.pipeline.currentPlaybackGenerationForTest()
            assertTrue(routed > generation)
            fixture.verifyRestartedAac(asc, pce, noPce, routed)
        }
    }

    private fun Fixture.assertNoAacRestartCandidate() {
        assertNull(
            executor.callControl(5_000L) {
                val currentDecoder = ReflectionHelpers.getField<Any>(pipeline, "audioDecoder")
                ReflectionHelpers.callInstanceMethod<AribAacConfiguration?>(
                    currentDecoder,
                    "aacConfigurationForRestart",
                    ReflectionHelpers.ClassParameter.from(Boolean::class.javaPrimitiveType, true),
                )
            },
        )
    }

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class, RouteDevice::class])
    @Test
    fun switchedAudioReconfiguresWhenInheritedAscDoesNotMatch() {
        registerAacDecoder()
        val pce4 = aacBytes("fff84c0003c00476f1a098808004220020640001900002264000190000e0")
        for (resendPce in listOf(false, true)) {
            verifySwitchedAudioReconfigures(
                initial = pce4,
                withoutPce = aacBytes("fff84c000280043910206400019000000c800070"),
                nextPce = if (resendPce) aacBytes("fff84c00036004799fa0988080040000206400019000000c800070") else null,
                expectedAsc = aacBytes("118004c40400200000"),
            )
            verifySwitchedAudioReconfigures(
                initial = aacBytes("fff84c8002000433b42064000190000e"),
                withoutPce = aacBytes("fff84c0002e004fe7f20640001900002264000190000e0"),
                nextPce = pce4.takeIf { resendPce },
                expectedAsc = aacBytes("118004c40400211000"),
            )
        }
    }

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class, RouteDevice::class])
    @Test
    fun switchedAudioKeepsConfirmedMismatchWhenAscInferenceFails() {
        registerAacDecoder()
        verifySwitchedAudioReconfigures(
            initial = aacBytes("fff84c0003c00476f1a098808004220020640001900002264000190000e0"),
            withoutPce = aacBytes("fff84c000280043910206400019000000c800070"),
            expectedAsc = aacBytes("118004c40400200000"),
            failAscInference = true,
        )
    }

    private fun verifySwitchedAudioReconfigures(
        initial: ByteArray,
        withoutPce: ByteArray,
        expectedAsc: ByteArray,
        nextPce: ByteArray? = null,
        failAscInference: Boolean = false,
    ) {
        Fixture(RuntimeEnvironment.getApplication()).use { fixture ->
            val selection = fixture.audioSelection().copy(video = null)
            val channel = ReflectionHelpers.getField<TunerController.ResolvedChannel>(fixture.pipeline, "activeChannel")
            val start = fixture.pipeline.start(fixture.tuner, channel.copy(serviceType = 2), selection)
            assertTrue(start.startedAudio)
            fixture.feedAac(initial)
            fixture.applyAacPcmFormat(48_000)
            val oldDecoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
            val oldCodec = ReflectionHelpers.getField<MediaCodec>(oldDecoder, "codec")
            val nativeCodec = Shadow.extract<NativeCodec>(oldCodec)
            val next = selection.copy(audio = requireNotNull(selection.audio).copy(elementaryPid = TsPid(0x111)))
            val configuredAsc = assertNotNull(configuredAacAsc(oldDecoder))
            assertTrue(fixture.pipeline.switchAudio(fixture.tuner, next).switchedAudio)
            assertNull(NativeAribSiParser.probeAacConfiguration(withoutPce, null))
            assertEquals(false, NativeAribSiParser.matchesInheritedAacConfiguration(withoutPce, configuredAsc))

            val undecidable = fixture.feedAac(undecidableProtectedAac(initial, configuredAsc))
            if (!NativeAribSiParser.adtsPresentation(initial).fixedAdtsConfiguration) {
                fixture.assertNoAacRestartCandidate()
            }
            repeat(2) { postCodecCallback(oldCodec, 1, it, null) }
            fixture.drainCodecCallbacks()
            val currentDecoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
            val codecBeforeMismatch = ReflectionHelpers.getField<MediaCodec?>(currentDecoder, "codec")
            val incompatibleCodec =
                codecBeforeMismatch?.takeIf {
                    configuredAsc.contentEquals(configuredAacAsc(currentDecoder))
                }
            val staleInputs =
                listOfNotNull(nativeCodec, incompatibleCodec?.let { Shadow.extract<NativeCodec>(it) })
                    .associateWith { it.lastInputBlock }
            AacProbeBoundary.failNextInferredConfiguration.set(failAscInference)
            val mismatched = fixture.feedAac(withoutPce)
            assertFalse(AacProbeBoundary.failNextInferredConfiguration.get())
            if (incompatibleCodec != null) {
                assertEquals(1, mismatched.releases)
                assertEquals(1, Shadow.extract<NativeLinearBlock>(requireNotNull(mismatched.block)).recycles)
            }
            if (failAscInference) {
                assertTrue(
                    ShadowLog.getLogsForTag(LogTags.TIS).any {
                        it.msg.startsWith("PLAYBACK_AAC_PRESENTATION_FAILED ") && it.msg.endsWith("reason=JNI_INPUT")
                    },
                )
            }
            val followUp = nextPce ?: withoutPce
            val resumed = fixture.verifyRecoveredSwitchedAudio(expectedAsc, followUp, mismatched, incompatibleCodec == null)
            for ((staleCodec, lastInput) in staleInputs) {
                assertSame(lastInput, staleCodec.lastInputBlock)
            }
            fixture.pipeline.stop()
            for (event in listOf(undecidable, mismatched, resumed)) {
                assertEquals(1, event.releases)
                assertEquals(1, Shadow.extract<NativeLinearBlock>(requireNotNull(event.block)).recycles)
            }
        }
    }

    private fun Fixture.drainCodecCallbacks() {
        val delivered = CountDownLatch(1)
        ReflectionHelpers.getField<Handler>(pipeline, "codecCallbackHandler").post { delivered.countDown() }
        assertTrue(delivered.await(5, TimeUnit.SECONDS))
        drain()
    }

    private fun Fixture.verifyRecoveredSwitchedAudio(
        expectedAsc: ByteArray,
        frame: ByteArray,
        first: NativeMediaEvent,
        expectFirstInput: Boolean,
    ): NativeMediaEvent {
        val firstBlock = assertNotNull(first.block)
        val sample = feedAac(frame)
        val generation = pipeline.currentPlaybackGenerationForTest()
        val decoder = ReflectionHelpers.getField<Any>(pipeline, "audioDecoder")
        assertContentEquals(expectedAsc, configuredAacAsc(decoder))
        val codec = assertNotNull(ReflectionHelpers.getField<MediaCodec?>(decoder, "codec"))
        val configuredCodec = Shadow.extract<NativeCodec>(codec)
        val resumedBlock = assertNotNull(sample.block)
        val expectedBlocks = listOfNotNull(firstBlock.takeIf { expectFirstInput }, resumedBlock)
        val queuedBlocks = mutableListOf<MediaCodec.LinearBlock?>()
        configuredCodec.onInputQueue = { queuedBlocks.add(configuredCodec.lastInputBlock) }
        repeat(3) { postCodecCallback(codec, 1, it, null) }
        drainCodecCallbacks()
        assertEquals(expectedBlocks, queuedBlocks.filter { it === firstBlock || it === resumedBlock })
        applyAacPcmFormat(48_000)
        val track = ReflectionHelpers.getField<AudioTrack>(pipeline, "audioTrack")
        assertTrue(Shadow.extract<DualMonoAudioTrack>(track).modes.isEmpty())
        verifyAacDecodedOutput(this, codec, generation, frame.size)
        return sample
    }

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class, RouteDevice::class])
    @Test
    fun latestEitModeIsUsedByPlaybackRestart() {
        registerAacDecoder()
        val dual = aacBytes("fff84c000220045e5700c8000016400038")
        val ascHex = "118004c80000001000"
        Fixture(RuntimeEnvironment.getApplication()).use { fixture ->
            val initial = fixture.audioSelection()
            val selection =
                initial.copy(
                    video = null,
                    audio = requireNotNull(initial.audio).copy(codecFacts = AribCodecFacts(audioConfigHex = ascHex)),
                    audioDualMono = true,
                    dualMonoPresentation = PlaybackPipeline.DualMonoPresentation.SUB,
                )
            val channel = ReflectionHelpers.getField<TunerController.ResolvedChannel>(fixture.pipeline, "activeChannel")
            val start = fixture.pipeline.start(fixture.tuner, channel.copy(serviceType = 2), selection)
            assertTrue(start.startedAudio)
            fixture.feedAac(dual)
            fixture.applyAacPcmFormat(48_000)
            val firstTrack = ReflectionHelpers.getField<AudioTrack>(fixture.pipeline, "audioTrack")
            val modes = Shadow.extract<DualMonoAudioTrack>(firstTrack).modes
            assertEquals(true, fixture.pipeline.setDualMonoPresentation(PlaybackPipeline.DualMonoPresentation.SUB))
            assertEquals(listOf(AudioTrack.DUAL_MONO_MODE_RR), modes)
            val pid = requireNotNull(selection.audio).elementaryPid
            fixture.verifySubWithUndecidedAac(selection, dual, aacBytes(ascHex))
            fixture.pipeline.updateAudioPresentation(selection.serviceKey, emptyList()) { error("現PIDがPMTにありません") }
            assertNull(fixture.pipeline.audioPresentationOutput(selection.serviceKey, emptyList()))
            fixture.pipeline.updateAudioPresentation(selection.serviceKey, listOfNotNull(selection.audio)) {
                AribComponentEntry(esPid = pid, dualMono = false)
            }
            val state = fixture.pipeline.audioPresentationOutput(selection.serviceKey, listOfNotNull(selection.audio))
            assertEquals(pid, state?.pid)
            assertEquals(false, state?.selectable)
            assertEquals(AudioTrack.DUAL_MONO_MODE_OFF, Shadow.extract<DualMonoAudioTrack>(firstTrack).modes.last())
            assertEquals(start.generation, fixture.pipeline.currentPlaybackGenerationForTest())
            verifyAacRouteRestart(fixture, start.generation)
            assertTrue(fixture.pipeline.currentPlaybackGenerationForTest() > start.generation)
            fixture.feedAac(dual)
            fixture.applyAacPcmFormat(48_000)
            val newTrack = ReflectionHelpers.getField<AudioTrack>(fixture.pipeline, "audioTrack")
            assertTrue(newTrack !== firstTrack)
            assertTrue(Shadow.extract<DualMonoAudioTrack>(newTrack).modes.isEmpty())
        }
    }

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    @Test
    fun startupPmtContradictionWithholdsSubUntilMatchingInput() {
        registerAacDecoder()
        val asc = "118004c80000001000"
        val dual = aacBytes("fff84c000220045e5700c8000016400038")
        val different = aacBytes("fff84c000280043910206400019000000c800070")
        Fixture(RuntimeEnvironment.getApplication()).use { fixture ->
            val initial = fixture.audioSelection()
            val audio = requireNotNull(initial.audio).copy(codecFacts = AribCodecFacts(audioConfigHex = asc))
            val selection =
                initial.copy(
                    video = null,
                    audio = audio,
                    audioDualMono = true,
                    dualMonoPresentation = PlaybackPipeline.DualMonoPresentation.SUB,
                )
            val channel = ReflectionHelpers.getField<TunerController.ResolvedChannel>(fixture.pipeline, "activeChannel")
            assertTrue(fixture.pipeline.start(fixture.tuner, channel.copy(serviceType = 2), selection).startedAudio)
            AacProbeBoundary.failNextInferredConfiguration.set(true)
            val good = fixture.feedAac(dual)
            assertFalse(AacProbeBoundary.failNextInferredConfiguration.get())
            assertNull(fixture.configuredAacAsc())
            assertEquals(1, fixture.feedAac(different).releases)
            assertEquals(0, good.releases)
            fixture.applyAacPcmFormat(48_000)
            val streams = listOf(audio)
            assertEquals(false, fixture.pipeline.audioPresentationOutput(selection.serviceKey, streams)?.selectable)
            fixture.feedAac(undecidableProtectedAac(dual, aacBytes(asc)))
            assertEquals(false, fixture.pipeline.audioPresentationOutput(selection.serviceKey, streams)?.selectable)
            fixture.feedAac(dual)
            val state = fixture.pipeline.audioPresentationOutput(selection.serviceKey, streams)
            assertEquals(PlaybackPipeline.DualMonoPresentation.SUB, state?.applied)
        }
    }

    private fun Fixture.verifySubWithUndecidedAac(
        selection: TunerController.AvStreamSelection,
        dualFrame: ByteArray,
        asc: ByteArray,
    ) {
        val track = ReflectionHelpers.getField<AudioTrack>(pipeline, "audioTrack")
        val modes = Shadow.extract<DualMonoAudioTrack>(track).modes
        val streams = listOfNotNull(selection.audio)

        fun output() = pipeline.audioPresentationOutput(selection.serviceKey, streams)

        AacProbeBoundary.failNext.set(true)
        feedAac(dualFrame)
        assertFalse(AacProbeBoundary.failNext.get())
        feedAac(undecidableProtectedAac(dualFrame, asc))
        assertEquals(PlaybackPipeline.DualMonoPresentation.SUB, output()?.applied)
        assertEquals(listOf(AudioTrack.DUAL_MONO_MODE_RR), modes)

        val mismatch = aacBytes("fff84c8002000433b42064000190000e")
        for (failObservation in listOf(false, true)) {
            AacProbeBoundary.failNext.set(failObservation)
            assertEquals(1, feedAac(mismatch).releases)
            assertFalse(AacProbeBoundary.failNext.get())
            assertEquals(false, output()?.selectable)
            assertEquals(AudioTrack.DUAL_MONO_MODE_OFF, modes.last())
            feedAac(dualFrame)
            assertEquals(PlaybackPipeline.DualMonoPresentation.SUB, output()?.applied)
        }
    }

    private fun aacBytes(hex: String): ByteArray = hex.chunked(2).map { it.toInt(16).toByte() }.toByteArray()

    private fun aacWithUnparsedCouplingElement(frame: ByteArray): ByteArray =
        frame.copyOf().apply {
            // 保護付き ADTS の本文を、構成走査が未対応の ID_CCE (010) で始める。
            fill(0, fromIndex = 9)
            this[9] = 0x40
        }

    private fun undecidableProtectedAac(
        frame: ByteArray,
        asc: ByteArray,
    ): ByteArray {
        val undecidable = aacWithUnparsedCouplingElement(frame)
        val observed = NativeAribSiParser.adtsPresentation(undecidable)
        assertEquals(AacProbeStatusDto.Ready, observed.status)
        assertEquals(NativeAribSiParser.adtsPresentation(frame).configuration, observed.configuration)
        assertNull(observed.dualMono)
        assertFalse(observed.hasProgramConfig)
        assertNull(NativeAribSiParser.matchesInheritedAacConfiguration(undecidable, asc))
        return undecidable
    }

    private fun Fixture.feedAac(
        frame: ByteArray,
        offset: Int = 0,
        pts90k: Long = 0L,
    ): NativeMediaEvent {
        val event = mappedMediaEvent(frame, pts90k = pts90k, offset = offset)
        deliver(ReflectionHelpers.getField(pipeline, "audioFilter"), event)
        drain()
        return Shadow.extract(event)
    }

    private fun Fixture.applyAacPcmFormat(
        rate: Int,
        acceptDualMono: Boolean? = null,
        channels: Int = 2,
        channelMask: Int? = AudioFormat.CHANNEL_OUT_STEREO,
    ) {
        val format = MediaFormat.createAudioFormat(MediaFormat.MIMETYPE_AUDIO_RAW, rate, channels)
        if (channelMask != null) format.setInteger(MediaFormat.KEY_CHANNEL_MASK, channelMask)
        executor.callControl(5_000L) {
            val decoder = ReflectionHelpers.getField<Any>(pipeline, "audioDecoder")
            val codec = ReflectionHelpers.getField<MediaCodec>(decoder, "codec")
            Shadow.extract<NativeCodec>(codec).registeredName = "c2.android.aac.decoder"
            if (acceptDualMono != null) DualMonoAudioTrack.acceptOnNextRouteRead.set(acceptDualMono)
            try {
                ReflectionHelpers.callInstanceMethod<Unit>(
                    decoder,
                    "onOutputFormatChanged",
                    ReflectionHelpers.ClassParameter.from(MediaFormat::class.java, format),
                )
            } finally {
                if (acceptDualMono != null) DualMonoAudioTrack.acceptOnNextRouteRead.remove()
            }
        }
    }

    private fun Fixture.verifyRestartedAac(
        asc: ByteArray,
        pce: ByteArray,
        frame: ByteArray,
        generation: Long,
    ) {
        feedAac(frame)
        val decoder = ReflectionHelpers.getField<Any>(pipeline, "audioDecoder")
        assertContentEquals(asc, configuredAacAsc(decoder))
        val codec = ReflectionHelpers.getField<MediaCodec>(decoder, "codec")
        postCodecCallback(codec, 1, 0, null)
        assertTrue(Shadow.extract<NativeCodec>(codec).inputQueued.await(5, TimeUnit.SECONDS))
        drain()
        verifyAacOutputWithoutRepeatedPce(this, codec, generation, pce, frame)
    }

    private fun newStereoTrack(): AudioTrack =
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

    private fun verifyAacRouteRestart(
        fixture: Fixture,
        generation: Long,
    ) {
        val track =
            ReflectionHelpers.getField<AudioTrack?>(fixture.pipeline, "audioTrack")
                ?: newStereoTrack().also { created ->
                    fixture.executor.callControl(5_000L) {
                        ReflectionHelpers.setField(fixture.pipeline, "audioTrack", created)
                        fixture.invoke("observeAudioRouting", created, generation)
                    }
                }
        val listener =
            ReflectionHelpers.getField<AudioRouting.OnRoutingChangedListener>(fixture.pipeline, "audioRoutingListener")
        for (id in 1..2) {
            Shadow.extract<DualMonoAudioTrack>(track).route = routeDevice(id)
            listener.onRoutingChanged(track)
            fixture.drain()
        }
    }

    private fun verifyAacFrameWithoutPce(frame: ByteArray) {
        val fact = NativeAribSiParser.adtsPresentation(frame)
        assertEquals(AacProbeStatusDto.Ready, fact.status)
        assertEquals(false, fact.dualMono)
        assertFalse(fact.hasProgramConfig)
        assertNull(NativeAribSiParser.probeAacConfiguration(frame, null))
    }

    private fun verifyAacOutputWithoutRepeatedPce(
        fixture: Fixture,
        codec: MediaCodec,
        generation: Long,
        trigger: ByteArray,
        followUp: ByteArray,
    ) {
        if (trigger === followUp) return
        val channels = codec.inputFormat.getInteger(MediaFormat.KEY_CHANNEL_COUNT)
        val rate = codec.inputFormat.getInteger(MediaFormat.KEY_SAMPLE_RATE)
        fixture.applyAacPcmFormat(
            rate,
            channels = channels,
            channelMask = if (channels == 2) AudioFormat.CHANNEL_OUT_STEREO else null,
        )
        verifyAacDecodedOutput(fixture, codec, generation, followUp.size, pcmFrameSize = channels * 2)
    }

    private fun verifyAacDecodedOutput(
        fixture: Fixture,
        codec: MediaCodec,
        generation: Long,
        inputSize: Int,
        pcmFrameSize: Int = 4,
    ) {
        val nativeCodec = Shadow.extract<NativeCodec>(codec)
        assertEquals(inputSize, nativeCodec.lastInputSize)
        val block = ReflectionHelpers.callConstructor(MediaCodec.LinearBlock::class.java)
        val pcmSize = pcmFrameSize * 4
        Shadow.extract<NativeLinearBlock>(block).data = ByteArray(pcmSize)
        nativeCodec.outputBlock = block
        postCodecCallback(codec, 2, 0, MediaCodec.BufferInfo().apply { set(0, pcmSize, 0L, 0) })
        val outputDelivered = CountDownLatch(1)
        ReflectionHelpers.getField<Handler>(fixture.pipeline, "codecCallbackHandler").post { outputDelivered.countDown() }
        assertTrue(outputDelivered.await(5, TimeUnit.SECONDS))
        fixture.drain()
        val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
        val deadline = ReflectionHelpers.getField<DecoderStartupDeadline>(decoder, "startupDeadline")
        assertTrue(deadline.firstOutputSeen)
        Shadows.shadowOf(Looper.getMainLooper()).idleFor(Duration.ofSeconds(10))
        fixture.drain()
        assertTrue(fixture.unavailable.isEmpty())
        assertEquals(generation, fixture.pipeline.currentPlaybackGenerationForTest())
    }

    @Test
    fun aacObservationDistinguishesPendingInvalidAndJniFailure() {
        val dual = byteArrayOf(-1, -8, 76, 0, 2, 32, 4, 94, 87, 0, -56, 0, 0, 22, 64, 0, 56)
        assertEquals(AacProbeStatusDto.Pending, NativeAribSiParser.adtsPresentation(dual.copyOf(12)).status)
        val tooLarge = NativeAribSiParser.adtsPresentation(ByteArray(8192))
        assertEquals(AacProbeStatusDto.Invalid, tooLarge.status)
        assertNull(tooLarge.configuration)
        assertEquals(AacProbeStatusDto.Invalid, NativeAribSiParser.adtsPresentation(ByteArray(8)).status)
        val native = NativeAribSiParser::class.java.getDeclaredMethod("probeDualMono", ByteArray::class.java)
        native.isAccessible = true
        val failure =
            assertFailsWith<InvocationTargetException> { native.invoke(null, null) }.cause as NativeSiException
        assertEquals(NativeSiFailureReason.JNI_INPUT, failure.reason)

        Fixture().use { fixture ->
            fixture.decoder(audio = true, aac = true)
            val codec = fixture.attachCodec(audio = true, dualAac = true)
            val filter = fixture.avFilter(true)
            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
            for ((index, bytes) in listOf(dual, dual).withIndex()) {
                val event = mediaEvent(bytes.size.toLong())
                val block = ReflectionHelpers.callConstructor(MediaCodec.LinearBlock::class.java)
                Shadow.extract<NativeLinearBlock>(block).data = bytes
                Shadow.extract<NativeMediaEvent>(event).block = block
                val nativeCodec = Shadow.extract<NativeCodec>(codec)
                val queued = CountDownLatch(1)
                nativeCodec.onInputQueue = { queued.countDown() }
                postCodecCallback(codec, 1, index, null)
                AacProbeBoundary.failNext.set(index == 1)
                deliver(filter, event)
                assertTrue(queued.await(5, TimeUnit.SECONDS))
                fixture.drain()
                assertTrue(nativeCodec.lastInputBlock === block)
                if (index == 0) {
                    assertEquals(true, receivedDualMono(decoder))
                }
            }
            assertNull(receivedDualMono(decoder))
            assertTrue(fixture.unavailable.isEmpty())
            assertTrue(ReflectionHelpers.getField<Filter>(fixture.pipeline, "audioFilter") === filter)
        }
    }

    // 同じSessionの公開・選択・失敗時保持を順に検査し、通知履歴を別fixtureへ分断しない。
    @Suppress("CyclomaticComplexMethod", "LongMethod")
    @Test
    fun advertisedDualMonoSelectionCommitsOnlyAfterAudioTrackAccepts() {
        Fixture().use { fixture ->
            fixture.decoder(audio = true, aac = true)
            val dualFrame = byteArrayOf(-1, -8, 76, 0, 2, 32, 4, 94, 87, 0, -56, 0, 0, 22, 64, 0, 56)
            val stereoFrame = byteArrayOf(-1, -8, 76, -128, 2, 0, 4, 51, -76, 32, 100, 0, 1, -112, 0, 14)
            assertEquals(
                true,
                NativeAribSiParser
                    .adtsPresentation(dualFrame)
                    .dualMono,
            )
            assertEquals(
                false,
                NativeAribSiParser
                    .adtsPresentation(stereoFrame)
                    .dualMono,
            )
            assertEquals(
                AacProbeStatusDto.Pending,
                NativeAribSiParser.adtsPresentation(dualFrame.copyOf(12)).status,
            )
            val malformed = dualFrame.copyOf().also { it[it.lastIndex] = 0 }
            val withPce =
                byteArrayOf(-1, -7, 76, 0, 2, -33, -4, -96, -103, 0, 0, 0, 2, 0) +
                    dualFrame.copyOfRange(9, dualFrame.size)
            verifyAacConfigurationAcrossJni(dualFrame, stereoFrame, malformed, withPce)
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
                            if (args!![0] == TvTrackInfo.TYPE_AUDIO) {
                                val id = args[1] as String?
                                if (id != null) assertTrue(published.last().any { track -> track.id == id })
                                selected += id
                            }
                        }
                    }
                    null
                }
            ReflectionHelpers.setField(session, "mSessionCallback", callback)
            ReflectionHelpers.setField(session, "mHandler", Handler(Looper.getMainLooper()))
            val started = ReflectionHelpers.getField<PlaybackStartState.Started>(session, "playbackState")
            val physical = TunerSelectionPolicy.trackIdForAudio(selection.audio!!)
            ReflectionHelpers.setField(session, "playbackState", PlaybackStartState.Idle)
            ReflectionHelpers.callInstanceMethod<Unit>(
                session,
                "updateTracks",
                ReflectionHelpers.ClassParameter.from(com.maleicacid.tvinput.aribsi.AribService::class.java, service),
            )
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            assertEquals(listOf(physical), published.last().filter { it.type == TvTrackInfo.TYPE_AUDIO }.map { it.id })
            assertFalse(fixture.selectAudio(session, "$physical:sub"))
            assertTrue(selected.isEmpty())
            ReflectionHelpers.setField(session, "playbackState", started)
            ReflectionHelpers.setField(fixture.pipeline, "activeSelection", selection)
            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
            var filter = fixture.avFilter(true)
            val nativeCodec = Shadow.extract<NativeCodec>(fixture.attachCodec(audio = true, dualAac = true))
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
            val output = MediaFormat.createAudioFormat(MediaFormat.MIMETYPE_AUDIO_RAW, 48_000, 2)
            output.setInteger(MediaFormat.KEY_CHANNEL_MASK, AudioFormat.CHANNEL_OUT_STEREO)

            fun outputChanged() {
                ReflectionHelpers.callInstanceMethod<Unit>(
                    decoder,
                    "onOutputFormatChanged",
                    ReflectionHelpers.ClassParameter.from(MediaFormat::class.java, output),
                )
            }

            fun refresh(trackService: com.maleicacid.tvinput.aribsi.AribService = service) {
                ReflectionHelpers.callInstanceMethod<Unit>(
                    session,
                    "updateTracksFromSi",
                    ReflectionHelpers.ClassParameter.from(com.maleicacid.tvinput.aribsi.AribService::class.java, trackService),
                )
                Shadows.shadowOf(Looper.getMainLooper()).idle()
            }

            fun feed(
                bytes: ByteArray,
                source: Filter = filter,
            ): MediaEvent {
                val sampleEvent = mediaEvent(bytes.size.toLong(), offset = 2)
                val block = ReflectionHelpers.callConstructor(MediaCodec.LinearBlock::class.java)
                Shadow.extract<NativeLinearBlock>(block).data = byteArrayOf(0, 0) + bytes + byteArrayOf(0)
                Shadow.extract<NativeMediaEvent>(sampleEvent).block = block
                deliver(source, sampleEvent)
                fixture.drain()
                return sampleEvent
            }
            feed(dualFrame)
            refresh()
            nativeTrack.accept = false
            outputChanged()
            val update = {
                ReflectionHelpers.callInstanceMethod<Unit>(
                    session,
                    "updateTracks",
                    ReflectionHelpers.ClassParameter.from(com.maleicacid.tvinput.aribsi.AribService::class.java, service),
                )
            }
            update()
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            assertEquals(listOf(physical), published.last().filter { it.type == TvTrackInfo.TYPE_AUDIO }.map { it.id })
            assertFalse(fixture.selectAudio(session, "$physical:sub"))
            nativeTrack.accept = true
            val noticesBeforeSubtitle = selected.size
            val modesBeforeQuery = nativeTrack.modes.toList()
            val failuresBeforeQuery = fixture.failures.toList()
            // 選択検証・一覧の再公開・出力照会だけでは、未適用のLLを再試行しない。
            assertFalse(
                MaleicacidLiveSession::class.java
                    .getDeclaredMethod("onSelectTrackOnSessionExecutor", Int::class.javaPrimitiveType, String::class.java)
                    .apply { isAccessible = true }
                    .invoke(session, TvTrackInfo.TYPE_SUBTITLE, "missing-subtitle") as Boolean,
            )
            repeat(2) {
                assertEquals(false, fixture.pipeline.audioPresentationOutput(selection.serviceKey, service.streams)?.selectable)
                update()
            }
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            assertEquals(modesBeforeQuery, nativeTrack.modes)
            assertEquals(failuresBeforeQuery, fixture.failures)
            assertEquals(noticesBeforeSubtitle, selected.size)
            // 次の正常入力でLLの適用を再試行し、実適用済みの結果を一覧の後で通知する。
            feed(dualFrame)
            update()
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            assertEquals(
                listOf("$physical:main", "$physical:sub", "$physical:main_sub"),
                published.last().filter { it.type == TvTrackInfo.TYPE_AUDIO }.map { it.id },
            )
            assertEquals(noticesBeforeSubtitle + 1, selected.size)
            assertEquals("$physical:main", selected.last())
            // 公開済みの旧物理IDは、回復後の一覧に残らない。
            assertFalse(fixture.selectAudio(session, physical))
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            assertEquals(
                listOf("$physical:main", "$physical:sub", "$physical:main_sub"),
                published.last().filter { it.type == TvTrackInfo.TYPE_AUDIO }.map { it.id },
            )
            assertEquals("$physical:main", selected.last())
            // 別入口の回帰は、再びLL未適用・物理ID公開の状態から開始する。
            val ordinaryEvent =
                event.copy(
                    descriptors =
                        event.descriptors.copy(
                            components =
                                event.descriptors.components.copy(
                                    audio =
                                        event.descriptors.components.audio
                                            .map { it.copy(dualMono = false) },
                                ),
                        ),
                )
            ReflectionHelpers.setField(
                session,
                "latestLiveSnapshot",
                snapshot.copy(services = listOf(service), programs = snapshot.programs.copy(events = listOf(ordinaryEvent))),
            )
            val modesBeforeWithdrawalQuery = nativeTrack.modes.toList()
            val failuresBeforeWithdrawalQuery = fixture.failures.toList()
            nativeTrack.rejectMode = AudioTrack.DUAL_MONO_MODE_OFF
            // EITの変更を照会しただけでは、OFFの失敗や音声経路の停止を発生させない。
            repeat(2) {
                assertEquals(true, fixture.pipeline.audioPresentationOutput(selection.serviceKey, service.streams)?.selectable)
                update()
            }
            assertEquals(modesBeforeWithdrawalQuery, nativeTrack.modes)
            assertEquals(failuresBeforeWithdrawalQuery, fixture.failures)
            nativeTrack.rejectMode = null
            refresh()
            assertEquals(physical, selected.last())
            assertEquals(AudioTrack.DUAL_MONO_MODE_OFF, nativeTrack.modes.last())
            // p/fが未確定のとき、実AudioTrackへの適用中に番組終了をまたいでも同じEITで通知する。
            val ordinarySnapshot = ReflectionHelpers.getField<LivePlaybackSnapshot>(session, "latestLiveSnapshot")
            val enteringPrograms = ordinarySnapshot.programs.copy(events = listOf(event), eitInstances = emptyList())
            ReflectionHelpers.setField(session, "latestLiveSnapshot", ordinarySnapshot.copy(programs = enteringPrograms))
            val expireEvent = {
                val expired = event.copy(durationMillis = 1L)
                ReflectionHelpers.setField(
                    session,
                    "latestLiveSnapshot",
                    ordinarySnapshot.copy(programs = enteringPrograms.copy(events = listOf(expired))),
                )
            }
            nativeTrack.onModeChange = expireEvent
            try {
                refresh()
            } finally {
                nativeTrack.onModeChange = null
            }
            assertEquals(AudioTrack.DUAL_MONO_MODE_LL, nativeTrack.modes.last())
            assertEquals("eng", published.last().single { it.id == "$physical:sub" }.language)
            // 番組とAAC観測の失効を、次のSIや手動選択を待たずに出力更新だけで反映する。
            ReflectionHelpers.callInstanceMethod<Unit>(decoder, "clearReceivedAacPresentation")
            ReflectionHelpers.callInstanceMethod<Unit>(
                session,
                "requestAudioPresentationRefresh",
                ReflectionHelpers.ClassParameter.from(Long::class.javaPrimitiveType, 7L),
            )
            drainRouteAudioNotifications(session)
            assertEquals(AudioTrack.DUAL_MONO_MODE_OFF, nativeTrack.modes.last())
            assertEquals(listOf(physical), published.last().filter { it.type == TvTrackInfo.TYPE_AUDIO }.map { it.id })
            assertEquals(physical, selected.last())
            assertFalse(fixture.selectAudio(session, "$physical:sub"))
            ReflectionHelpers.setField(session, "latestLiveSnapshot", ordinarySnapshot)
            feed(dualFrame)
            refresh()
            nativeTrack.accept = false
            ReflectionHelpers.setField(
                session,
                "latestLiveSnapshot",
                snapshot.copy(services = listOf(service), programs = snapshot.programs.copy(events = listOf(event))),
            )
            refresh()
            assertEquals(listOf(physical), published.last().filter { it.type == TvTrackInfo.TYPE_AUDIO }.map { it.id })
            assertEquals(physical, selected.last())
            nativeTrack.accept = true
            nativeTrack.rejectMode = AudioTrack.DUAL_MONO_MODE_RR
            val noticesBeforePrivateCommand = selected.size
            session.onAppPrivateCommand(
                MaleicacidLiveSession.ACTION_SET_DUAL_MONO_PRESENTATION,
                android.os.Bundle().apply {
                    putString(MaleicacidLiveSession.EXTRA_DUAL_MONO_PRESENTATION, MaleicacidLiveSession.DUAL_MONO_SUB)
                },
            )
            val privateCommandDrained = CountDownLatch(1)
            ReflectionHelpers.getField<LifecycleSerialExecutor>(session, "sessionExecutor").executeData {
                privateCommandDrained.countDown()
            }
            assertTrue(privateCommandDrained.await(5, TimeUnit.SECONDS))
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            assertEquals(
                listOf(AudioTrack.DUAL_MONO_MODE_LL, AudioTrack.DUAL_MONO_MODE_RR),
                nativeTrack.modes.takeLast(2),
            )
            assertEquals(
                listOf("$physical:main", "$physical:sub", "$physical:main_sub"),
                published.last().filter { it.type == TvTrackInfo.TYPE_AUDIO }.map { it.id },
            )
            assertEquals(noticesBeforePrivateCommand + 1, selected.size)
            assertEquals("$physical:main", selected.last())
            nativeTrack.rejectMode = null
            outputChanged()
            val commandSnapshot = ReflectionHelpers.getField<LivePlaybackSnapshot>(session, "latestLiveSnapshot")
            ReflectionHelpers.setField(session, "latestLiveSnapshot", ordinarySnapshot.copy(programs = enteringPrograms))
            nativeTrack.onModeChange = expireEvent
            session.onAppPrivateCommand(
                MaleicacidLiveSession.ACTION_SET_DUAL_MONO_PRESENTATION,
                android.os.Bundle().apply {
                    putString(MaleicacidLiveSession.EXTRA_DUAL_MONO_PRESENTATION, MaleicacidLiveSession.DUAL_MONO_SUB)
                },
            )
            val commandDrained = CountDownLatch(1)
            ReflectionHelpers.getField<LifecycleSerialExecutor>(session, "sessionExecutor").executeData {
                commandDrained.countDown()
            }
            assertTrue(commandDrained.await(5, TimeUnit.SECONDS))
            nativeTrack.onModeChange = null
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            assertEquals("$physical:sub", selected.last())
            assertEquals("eng", published.last().single { it.id == "$physical:sub" }.language)
            ReflectionHelpers.setField(session, "latestLiveSnapshot", commandSnapshot)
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
            val selectionBeforeRejection =
                ReflectionHelpers.getField<TunerController.AvStreamSelection>(fixture.pipeline, "activeSelection")
            val noticesBeforeRejection = selected.size
            nativeTrack.accept = false
            assertFalse(
                fixture.pipeline
                    .switchAudio(
                        fixture.tuner,
                        selectionBeforeRejection.copy(dualMonoPresentation = PlaybackPipeline.DualMonoPresentation.MAIN),
                        requirePresentation = true,
                    ).switchedAudio,
            )
            assertEquals(
                selectionBeforeRejection,
                ReflectionHelpers.getField<TunerController.AvStreamSelection>(fixture.pipeline, "activeSelection"),
            )
            assertEquals(
                PlaybackPipeline.DualMonoPresentation.SUB,
                ReflectionHelpers.getField<Any>(decoder, "dualMonoPresentation"),
            )
            assertEquals(noticesBeforeRejection, selected.size)
            nativeTrack.accept = true
            // 同じPIDの物理ESを明示選択した意図は、EITの主副が再び有効になっても維持する。
            val unchangedGeneration = fixture.pipeline.currentPlaybackGenerationForTest()
            ReflectionHelpers.setField(
                session,
                "latestLiveSnapshot",
                snapshot.copy(services = listOf(service), programs = snapshot.programs.copy(events = listOf(ordinaryEvent))),
            )
            refresh()
            assertEquals(physical, selected.last())
            assertEquals(AudioTrack.DUAL_MONO_MODE_OFF, nativeTrack.modes.last())
            assertTrue(fixture.selectAudio(session, physical))
            assertEquals(
                PlaybackPipeline.DualMonoPresentation.MAIN,
                ReflectionHelpers.getField<Any>(decoder, "dualMonoPresentation"),
            )
            assertEquals(
                PlaybackPipeline.DualMonoPresentation.MAIN,
                ReflectionHelpers.getField<TunerController.AvStreamSelection>(fixture.pipeline, "activeSelection").dualMonoPresentation,
            )
            ReflectionHelpers.setField(
                session,
                "latestLiveSnapshot",
                snapshot.copy(services = listOf(service), programs = snapshot.programs.copy(events = listOf(event))),
            )
            refresh()
            assertEquals(AudioTrack.DUAL_MONO_MODE_LL, nativeTrack.modes.last())
            assertEquals("$physical:main", selected.last())
            assertEquals(unchangedGeneration, fixture.pipeline.currentPlaybackGenerationForTest())
            assertTrue(fixture.selectAudio(session, "$physical:sub"))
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
            // 未選局の別PIDには出力確認前の論理選択肢を公開しない。
            assertFalse(fixture.selectAudio(session, "${TunerSelectionPolicy.trackIdForAudio(otherAudio)}:main"))
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            assertEquals(beforePidSwitch, selected.size)
            assertEquals(AudioTrack.DUAL_MONO_MODE_RR, nativeTrack.modes.last())
            // EIT消失かつ現行AACの根拠も失効したら物理trackへ戻す。
            ReflectionHelpers.callInstanceMethod<Unit>(decoder, "invalidateAudioInput")
            ReflectionHelpers.setField(session, "latestLiveSnapshot", snapshot.copy(services = listOf(service)))
            refresh()
            assertEquals(physical, selected.last())
            assertEquals(PlaybackPipeline.DualMonoPresentation.SUB, ReflectionHelpers.getField<Any>(session, "dualMonoPresentation"))
            assertEquals(AudioTrack.DUAL_MONO_MODE_OFF, nativeTrack.modes.last())
            ReflectionHelpers.setField(
                session,
                "latestLiveSnapshot",
                snapshot.copy(services = listOf(service), programs = snapshot.programs.copy(events = listOf(event))),
            )
            refresh()
            feed(dualFrame)
            refresh()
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
            assertNull(fixture.pipeline.setDualMonoPresentation(PlaybackPipeline.DualMonoPresentation.SUB, physical))
            // 現入力の根拠を失った論理選択は受理せず、公開中の物理trackから再取得する。
            assertFalse(fixture.selectAudio(session, "$physical:main"))
            assertTrue(fixture.selectAudio(session, physical))
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            assertEquals(physical, selected.last())
            assertTrue(ReflectionHelpers.getField<Filter>(fixture.pipeline, "audioFilter") !== lostFilter)
            assertEquals(AudioTrack.DUAL_MONO_MODE_OFF, nativeTrack.modes.last())
            assertEquals(7L, fixture.pipeline.currentPlaybackGenerationForTest())
            filter = ReflectionHelpers.getField(fixture.pipeline, "audioFilter")

            // EIT優先中にもAACの最新構成を保持し、EIT消失後に古い主副へ戻さない。
            feed(stereoFrame)
            refresh()
            assertEquals(physical, selected.last())
            ReflectionHelpers.setField(session, "latestLiveSnapshot", snapshot.copy(services = listOf(service)))
            refresh()
            assertEquals(physical, selected.last())
            feed(dualFrame)
            refresh()
            assertNull(published.last().single { it.id == "$physical:sub" }.language)
            assertTrue(fixture.selectAudio(session, "$physical:sub"))
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            assertEquals("$physical:sub", selected.last())
            feed(dualFrame.copyOf(12))
            refresh()
            assertEquals("$physical:sub", selected.last())
            AacProbeBoundary.failNext.set(true)
            feed(dualFrame)
            refresh()
            assertNull(receivedDualMono(decoder))
            assertEquals(physical, selected.last())
            assertEquals(AudioTrack.DUAL_MONO_MODE_OFF, nativeTrack.modes.last())
            feed(dualFrame)
            refresh()
            assertTrue(fixture.selectAudio(session, "$physical:sub"))
            nativeCodec.registeredName = "c2.test.aac.decoder"
            outputChanged()
            refresh()
            assertEquals(true, receivedDualMono(decoder))
            assertEquals(listOf(physical), published.last().filter { it.type == TvTrackInfo.TYPE_AUDIO }.map { it.id })
            assertFalse(fixture.selectAudio(session, "$physical:sub"))
            assertEquals(physical, selected.last())
            assertEquals(AudioTrack.DUAL_MONO_MODE_OFF, nativeTrack.modes.last())
            nativeCodec.registeredName = "c2.android.aac.decoder"
            outputChanged()
            refresh()
            assertEquals("$physical:sub", selected.last())
            output.removeKey(MediaFormat.KEY_CHANNEL_MASK)
            outputChanged()
            refresh()
            assertEquals(listOf(physical), published.last().filter { it.type == TvTrackInfo.TYPE_AUDIO }.map { it.id })
            assertEquals(physical, selected.last())
            assertEquals(AudioTrack.DUAL_MONO_MODE_OFF, nativeTrack.modes.last())
            output.setInteger(MediaFormat.KEY_CHANNEL_MASK, AudioFormat.CHANNEL_OUT_STEREO)
            outputChanged()
            refresh()
            assertEquals("$physical:sub", selected.last())
            feed(stereoFrame)
            refresh()
            assertEquals(physical, selected.last())
            feed(dualFrame)
            refresh()
            assertNull(published.last().single { it.id == "$physical:sub" }.language)
            assertTrue(fixture.selectAudio(session, "$physical:sub"))
            val second = selection.copy(audio = otherAudio, audioDualMono = true)
            assertTrue(fixture.pipeline.switchAudio(fixture.tuner, second).switchedAudio)
            assertEquals(AudioTrack.DUAL_MONO_MODE_OFF, nativeTrack.modes.last())
            val secondFilter = ReflectionHelpers.getField<Filter>(fixture.pipeline, "audioFilter")
            feed(dualFrame, secondFilter)
            refresh()
            assertEquals(AudioTrack.DUAL_MONO_MODE_LL, nativeTrack.modes.last())
            assertTrue(fixture.pipeline.switchAudio(fixture.tuner, selection.copy(audioDualMono = null)).switchedAudio)
            refresh()
            assertEquals(physical, selected.last())
            val currentFilter = ReflectionHelpers.getField<Filter>(fixture.pipeline, "audioFilter")
            feed(dualFrame, filter)
            refresh()
            assertEquals(physical, selected.last())
            feed(dualFrame, currentFilter)
            refresh()
            assertTrue(fixture.selectAudio(session, "$physical:sub"))
            nativeTrack.accept = false
            feed(stereoFrame, currentFilter)
            refresh()
            assertEquals(AudioTrack.DUAL_MONO_MODE_OFF, nativeTrack.modes.last())
            assertEquals(PlaybackPipeline.PlaybackUnavailableReason.AUDIO_UNAVAILABLE, fixture.failures.last().first)
            assertNull(selected.last())
            assertTrue(track === ReflectionHelpers.getField<Any>(fixture.pipeline, "audioTrack"))
            assertTrue(decoder === ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder"))
            assertEquals(7L, fixture.pipeline.currentPlaybackGenerationForTest())
            nativeTrack.accept = true
            refresh()
            assertEquals(physical, selected.last())
            ReflectionHelpers.setField(
                session,
                "latestLiveSnapshot",
                snapshot.copy(services = listOf(otherService), programs = snapshot.programs.copy(events = listOf(otherEvent))),
            )
            output.removeKey(MediaFormat.KEY_CHANNEL_MASK)
            outputChanged()
            nativeTrack.accept = false
            val otherPhysical = TunerSelectionPolicy.trackIdForAudio(otherAudio)
            assertTrue(fixture.selectAudio(session, otherPhysical))
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            assertEquals(otherPhysical, selected.last())
            assertEquals(otherPhysical, ReflectionHelpers.getField<String?>(session, "preferredAudioTrackId"))
            val otherFilter = requireNotNull(ReflectionHelpers.getField<Filter?>(fixture.pipeline, "audioFilter"))
            assertEquals(7L, fixture.pipeline.currentPlaybackGenerationForTest())

            nativeTrack.accept = true
            output.setInteger(MediaFormat.KEY_CHANNEL_MASK, AudioFormat.CHANNEL_OUT_STEREO)
            outputChanged()
            feed(dualFrame, otherFilter)
            refresh(otherService)
            assertEquals("$otherPhysical:main", selected.last())
            assertEquals(7L, fixture.pipeline.currentPlaybackGenerationForTest())

            ReflectionHelpers.setField(fixture.pipeline, "activeTuner", fixture.tuner)
            val restarts = mutableListOf<PlaybackPipeline.PlaybackGenerationRestart>()
            fixture.pipeline.setOnPlaybackGenerationRestartedCallback { restarts += it }
            val changed = dualFrame.copyOf().also { it[9] = 4 }
            val changedFact =
                NativeAribSiParser
                    .adtsPresentation(changed)
            assertEquals(true, changedFact.dualMono)
            val discarded = feed(changed, otherFilter)
            assertEquals(1, Shadow.extract<NativeMediaEvent>(discarded).releases)
            val restart = restarts.single()
            assertTrue(fixture.pipeline.currentPlaybackGenerationForTest() > 7L)
            assertEquals(1, Shadow.extract<NativeFilter>(otherFilter).closes)
            // Surfaceがないため新世代の出力は得られない。次のSI更新なしで旧論理IDを解除する。
            ReflectionHelpers.callInstanceMethod<Unit>(
                session,
                "handlePlaybackGenerationRestart",
                ReflectionHelpers.ClassParameter.from(PlaybackPipeline.PlaybackGenerationRestart::class.java, restart),
            )
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            assertNull(selected.last())
            assertEquals(
                listOf(physical, otherPhysical),
                published.last().filter { it.type == TvTrackInfo.TYPE_AUDIO }.map { it.id },
            )
            val registered = ReflectionHelpers.getField<LivePlaybackSnapshot>(session, "latestLiveSnapshot")
            val noVideo = otherService.copy(streams = otherService.streams.filter { it.streamType != 0x1b })
            val invalidFacts = mapOf(noVideo.serviceKey to registrationFacts(noVideo))
            ReflectionHelpers.setField(
                session,
                "latestLiveSnapshot",
                registered.copy(services = listOf(noVideo), semanticFactsByServiceKey = invalidFacts),
            )
            ReflectionHelpers.callInstanceMethod<Unit>(session, "stopPlaybackAndRefreshTracks")
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            assertTrue(published.last().isEmpty())
            for (trackId in listOf("$otherPhysical:sub", otherPhysical, null)) {
                assertFalse(session.onSelectTrack(TvTrackInfo.TYPE_AUDIO, trackId))
                Shadows.shadowOf(Looper.getMainLooper()).idle()
                assertTrue(published.last().isEmpty())
                assertNull(selected.last())
            }
            ReflectionHelpers.setField(session, "latestLiveSnapshot", registered)
            refresh(otherService)
            assertTrue(published.last().isNotEmpty())
            ReflectionHelpers.setField(
                session,
                "latestLiveSnapshot",
                registered.copy(services = emptyList(), semanticFactsByServiceKey = emptyMap()),
            )
            ReflectionHelpers.callInstanceMethod<Unit>(session, "stopPlaybackAndRefreshTracks")
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            assertTrue(published.last().isEmpty())
            assertNull(selected.last())
        }
    }

    @Test
    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class, RouteDevice::class])
    fun routingRestartReappliesSubBeforePublishingTheNewStereoSelection() = checkRoutingRestart(2)

    @Test
    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class, RouteDevice::class])
    fun routingRestartPublishesPhysicalAudioWhenTheNewOutputIsMono() = checkRoutingRestart(1)

    @Test
    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class, RouteDevice::class])
    fun routingRestartPublishesPhysicalAudioWhenSubReapplicationIsRejected() = checkRoutingRestart(2, acceptDualMono = false)

    @Test
    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class, RouteDevice::class])
    fun multichannelAacPublishesOnlyPhysicalTrack() {
        registerAacDecoder()
        verifyAacStartupWithPhysicalTrack(
            withoutPce = aacBytes("fff84c000280043910206400019000000c800070"),
            asc = aacBytes("118004c40400200000"),
            channels = 3,
            channelMask = AudioFormat.CHANNEL_OUT_STEREO or AudioFormat.CHANNEL_OUT_BACK_CENTER,
        )
        verifyAacStartupWithPhysicalTrack(
            withoutPce = aacBytes("fff84c0002e004fe7f20640001900002264000190000e0"),
            asc = aacBytes("118004c40400211000"),
            channels = 4,
            channelMask = AudioFormat.CHANNEL_OUT_QUAD,
        )
        verifyEitChannelConfigurationRefresh(withExplicitMask = true)
        verifyEitChannelConfigurationRefresh(withExplicitMask = false)
        verifyEitChannelConfigurationDuringRouteRestart(withExplicitMask = false)
        verifyEitChannelConfigurationDuringRouteRestart(withExplicitMask = true)
    }

    private fun verifyEitChannelConfigurationRefresh(withExplicitMask: Boolean) {
        Fixture(RuntimeEnvironment.getApplication()).use { fixture ->
            val initial = fixture.audioSelection()
            val audio = requireNotNull(initial.audio).copy(componentTag = 0x10)
            val selection = initial.copy(video = null, audio = audio)
            val channel = ReflectionHelpers.getField<TunerController.ResolvedChannel>(fixture.pipeline, "activeChannel")
            val start = fixture.pipeline.start(fixture.tuner, channel.copy(serviceType = 2), selection)
            assertTrue(start.startedAudio)
            val session = fixture.audioSession(selection, selection, serviceType = 2, generation = start.generation)
            val controller = ReflectionHelpers.getField<TunerController>(session, "tunerController")
            ReflectionHelpers.setField(controller, "tuneAccepted", true)
            val service = installAudioLayoutEvent(session, audio)
            val frame = aacBytes("fff84c000280043910206400019000000c800070")
            fixture.feedAac(frame)
            val mask = AudioFormat.CHANNEL_OUT_STEREO or AudioFormat.CHANNEL_OUT_BACK_CENTER
            fixture.applyAacPcmFormat(48_000, channels = 3, channelMask = mask.takeIf { withExplicitMask })
            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
            val codec = ReflectionHelpers.getField<MediaCodec>(decoder, "codec")
            val track = ReflectionHelpers.getField<AudioTrack>(fixture.pipeline, "audioTrack")
            assertTrue(invokeMaybeStartPlayback(session, service))
            val state = ReflectionHelpers.getField<PlaybackStartState.Started>(session, "playbackState")
            assertEquals("2/1", state.request.selection.audioChannelConfiguration)
            if (withExplicitMask) {
                assertEquals(start.generation, state.pipelineGeneration)
                assertTrue(codec === ReflectionHelpers.getField<MediaCodec>(decoder, "codec"))
                assertTrue(track === ReflectionHelpers.getField<AudioTrack>(fixture.pipeline, "audioTrack"))
            } else {
                assertTrue(state.pipelineGeneration > start.generation)
                fixture.feedAac(frame)
                fixture.applyAacPcmFormat(48_000, channels = 3, channelMask = null)
                val replacement = ReflectionHelpers.getField<AudioTrack>(fixture.pipeline, "audioTrack")
                assertTrue(track !== replacement)
                assertEquals(mask, replacement.format.channelMask)
            }
            assertEquals(state.pipelineGeneration, fixture.pipeline.currentPlaybackGenerationForTest())
        }
    }

    private fun verifyEitChannelConfigurationDuringRouteRestart(withExplicitMask: Boolean) {
        Fixture(RuntimeEnvironment.getApplication()).use { fixture ->
            val initial = fixture.audioSelection()
            val audio = requireNotNull(initial.audio).copy(componentTag = 0x10)
            val selection = initial.copy(video = null, audio = audio)
            val session = fixture.audioSession(selection, selection, serviceType = 2)
            val service = installAudioLayoutEvent(session, audio)
            val channel = ReflectionHelpers.getField<TunerController.ResolvedChannel>(fixture.pipeline, "activeChannel")
            val started = fixture.pipeline.start(fixture.tuner, channel.copy(serviceType = 2), selection)
            assertTrue(started.startedAudio)
            val request = PlaybackStartRequest(selection, false, false)
            ReflectionHelpers.setField(session, "playbackState", PlaybackStartState.Started(request, started.generation))
            val frame = aacBytes("fff84c000280043910206400019000000c800070")
            val mask = AudioFormat.CHANNEL_OUT_STEREO or AudioFormat.CHANNEL_OUT_BACK_CENTER
            val reportedMask = mask.takeIf { withExplicitMask }
            fixture.feedAac(frame)
            fixture.applyAacPcmFormat(48_000, channels = 3, channelMask = reportedMask)
            var pending: PlaybackPipeline.PlaybackGenerationRestart? = null
            fixture.pipeline.setOnPlaybackGenerationRestartedCallback { pending = it }
            verifyAacRouteRestart(fixture, started.generation)
            val restart = assertNotNull(pending)
            assertEquals(started.generation, restart.originGeneration)
            assertTrue(restart.result.generation > started.generation)

            fixture.feedAac(frame)
            if (withExplicitMask) fixture.applyAacPcmFormat(48_000, channels = 3, channelMask = reportedMask)
            val trackBeforeEit = ReflectionHelpers.getField<AudioTrack?>(fixture.pipeline, "audioTrack")
            assertEquals(true, invokeMaybeStartPlayback(session, service))
            assertEquals("2/1", request.selection.audioChannelConfiguration)
            val restartHandler =
                MaleicacidLiveSession::class.java
                    .getDeclaredMethod("handlePlaybackGenerationRestart", PlaybackPipeline.PlaybackGenerationRestart::class.java)
                    .apply { isAccessible = true }
            restartHandler.invoke(session, restart)
            assertEquals(true, invokeMaybeStartPlayback(session, service))
            if (!withExplicitMask) fixture.applyAacPcmFormat(48_000, channels = 3, channelMask = null)
            val output = ReflectionHelpers.getField<AudioTrack>(fixture.pipeline, "audioTrack")
            assertEquals(mask, output.format.channelMask)
            if (withExplicitMask) assertTrue(output === trackBeforeEit)
            assertEquals(restart.result.generation, fixture.pipeline.currentPlaybackGenerationForTest())
        }
    }

    private fun invokeMaybeStartPlayback(
        session: MaleicacidLiveSession,
        service: AribService,
    ): Boolean =
        MaleicacidLiveSession::class.java
            .getDeclaredMethod("maybeStartPlayback", AribService::class.java)
            .apply { isAccessible = true }
            .invoke(session, service) as Boolean

    private fun registrationFacts(service: AribService) =
        ServiceSemanticFacts(
            serviceKey = service.serviceKey,
            serviceType = service.serviceType,
            pmtPidResolved = true,
            pmtParsed = true,
            pcrPidResolved = true,
            elementaryStreams = service.streams,
            requiresCas = false,
            caDescriptorsResolved = true,
            freeCaMode = false,
            smd = SmdSemanticFacts(true, true, 0x0300, 0, 3, BroadcastSystem.ISDB_T, 0, "", SmdSemanticState.SUPPORTED_BROADCAST, null),
            missingComponents = emptyList(),
            semanticDiagnostics = emptyList(),
            casFactsCanonicalJson = testCasFacts(),
        )

    private fun installAudioLayoutEvent(
        session: MaleicacidLiveSession,
        audio: AribElementaryStream,
        video: AribElementaryStream? = null,
        channelConfiguration: String? = "2/1",
        dualMono: Boolean? = null,
    ): AribService {
        val snapshot = ReflectionHelpers.getField<LivePlaybackSnapshot>(session, "latestLiveSnapshot")
        val service = snapshot.services.single().copy(streams = listOfNotNull(video, audio), freeCaMode = false)
        val key = service.serviceKey
        val facts = registrationFacts(service)
        val component =
            AribComponentEntry(
                audio.elementaryPid,
                componentTag = audio.componentTag,
                channelConfiguration = channelConfiguration,
                dualMono = dualMono,
            )
        val event =
            AribEvent(
                serviceKey = key,
                stableIdentity = null,
                eventId = 1,
                startTimeMillis = System.currentTimeMillis() - 1_000L,
                durationMillis = 60_000L,
                title = "試験番組",
                description = "",
                descriptors = AribEventDescriptors(components = AribComponents(audio = listOf(component))),
            )
        val serviceFacts = mapOf(key to facts)
        val programs = snapshot.programs.copy(events = listOf(event), semanticFactsByServiceKey = serviceFacts)
        ReflectionHelpers.setField(
            session,
            "latestLiveSnapshot",
            snapshot.copy(services = listOf(service), programs = programs, semanticFactsByServiceKey = serviceFacts),
        )
        return service
    }

    @Test
    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    fun publishedAudioModesCanBeSelectedBeforeFirstVideoOutput() {
        registerAacDecoder()
        Fixture(RuntimeEnvironment.getApplication()).use { fixture ->
            val selection = fixture.audioSelection()
            val channel = ReflectionHelpers.getField<TunerController.ResolvedChannel>(fixture.pipeline, "activeChannel")
            fixture.codecTexture = SurfaceTexture(0)
            fixture.codecSurface = Surface(fixture.codecTexture)
            fixture.pipeline.setSurface(fixture.codecSurface)
            val result = fixture.pipeline.start(fixture.tuner, channel, selection)
            assertTrue(result.startedAudio && result.firstFramePending)
            val session = fixture.audioSession(selection, selection, connectNotifications = true, generation = result.generation)
            val old = ReflectionHelpers.getField<PlaybackStartState.Started>(session, "playbackState")
            val waiting = PlaybackStartState.WaitingFirstOutput(old.request, result.generation)
            ReflectionHelpers.setField(session, "playbackState", waiting)
            val physical = TunerSelectionPolicy.trackIdForAudio(requireNotNull(selection.audio))
            val sub = "$physical:sub"
            val published = observeRouteAudioNotifications(session, fixture.pipeline, sub)
            assertFalse(fixture.selectAudio(session, sub))
            fixture.feedAac(aacBytes("fff84c000220045e5700c8000016400038"))
            fixture.applyAacPcmFormat(48_000, acceptDualMono = true)
            drainRouteAudioNotifications(session)
            val track = ReflectionHelpers.getField<AudioTrack>(fixture.pipeline, "audioTrack")
            val native = Shadow.extract<DualMonoAudioTrack>(track)
            assertEquals("選択:$physical:main", published.last())
            native.rejectMode = AudioTrack.DUAL_MONO_MODE_RR
            assertFalse(fixture.selectAudio(session, sub))
            drainRouteAudioNotifications(session)
            assertEquals("選択:$physical:main", published.last())
            native.rejectMode = null
            assertTrue(fixture.selectAudio(session, sub))
            drainRouteAudioNotifications(session)
            assertEquals("選択:$sub", published.last())
            assertEquals(AudioTrack.DUAL_MONO_MODE_RR, native.modes.last())
            assertTrue(fixture.selectAudio(session, "$physical:main_sub"))
            drainRouteAudioNotifications(session)
            assertEquals("選択:$physical:main_sub", published.last())
            assertEquals(AudioTrack.DUAL_MONO_MODE_LR, native.modes.last())

            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
            val codec = ReflectionHelpers.getField<MediaCodec>(decoder, "codec")
            val snapshot = ReflectionHelpers.getField<LivePlaybackSnapshot>(session, "latestLiveSnapshot")
            val audio = requireNotNull(selection.audio).copy(componentTag = 0x11)
            val service = snapshot.services.single().copy(streams = listOfNotNull(selection.video, audio))
            ReflectionHelpers.setField(session, "latestLiveSnapshot", snapshot.copy(services = listOf(service)))
            published.clear()
            refreshAudioTracks(session)
            val updated = TunerSelectionPolicy.trackIdForAudio(audio)
            assertFalse(session.onSelectTrack(TvTrackInfo.TYPE_AUDIO, sub))
            assertTrue(session.onSelectTrack(TvTrackInfo.TYPE_AUDIO, "$updated:sub"))
            drainRouteAudioNotifications(session)
            val expectedList = "一覧:$updated:main,$updated:sub,$updated:main_sub"
            assertEquals(listOf(expectedList, "選択:$updated:main_sub", "選択:$updated:sub"), published)
            assertEquals(AudioTrack.DUAL_MONO_MODE_RR, native.modes.last())
            assertEquals(waiting, ReflectionHelpers.getField<PlaybackStartState>(session, "playbackState"))
            assertEquals(result.generation, fixture.pipeline.currentPlaybackGenerationForTest())
            val currentDecoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
            assertTrue(codec === ReflectionHelpers.getField<MediaCodec>(currentDecoder, "codec"))
            assertTrue(track === ReflectionHelpers.getField<AudioTrack>(fixture.pipeline, "audioTrack"))
        }
    }

    @Test
    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    fun pmtStreamTypeChangeDoesNotPublishOldAudioPresentation() {
        verifyPmtChangeDoesNotPublishOldAudioPresentation { audio -> audio.copy(streamType = 0x04) }
    }

    @Test
    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    fun pmtAacConfigurationChangeDoesNotPublishOldAudioPresentation() {
        verifyPmtChangeDoesNotPublishOldAudioPresentation { audio ->
            audio.copy(componentTag = 0x11, codecFacts = AribCodecFacts(audioConfigHex = "1190"))
        }
    }

    @Test
    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    fun withdrawalMatchRecoveryPublishesEitDualMonoRemoval() = verifyAacSignalingPublication(dualMono = false, failures = 1)

    @Test
    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    fun withdrawalMatchRecoveryRepublishesUnchangedEit() = verifyAacSignalingPublication(dualMono = true, failures = 1)

    @Test
    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    fun pendingWithdrawalRepublishesOnAacInput() = verifyAacSignalingPublication(dualMono = true, failures = 2, failuresAfterSi = 1)

    @Test
    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    fun lateAscMatchRecoveryRepublishesUnchangedEit() =
        verifyAacSignalingPublication(dualMono = true, failures = 1, initialAsc = null, nextAsc = "118004c80000001000")

    @Test
    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    fun ascCommentMatchRecoveryRepublishesUnchangedEit() =
        verifyAacSignalingPublication(dualMono = true, failures = 2, nextAsc = "118004c8000000100141")

    @Suppress("LongMethod")
    @Test
    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    fun changedAscReevaluatesUnchangedEitWithoutNextAu() {
        registerAacDecoder()
        val asc = "118004c80000001000"
        for ((initialAsc, nextAsc) in listOf(null to asc, asc to null)) {
            Fixture(RuntimeEnvironment.getApplication()).use { fixture ->
                val initial = fixture.audioSelection()
                val audio =
                    requireNotNull(initial.audio).copy(
                        componentTag = 0x10,
                        codecFacts = AribCodecFacts(audioConfigHex = initialAsc),
                    )
                val selection = initial.copy(video = null, audio = audio, audioDualMono = true)
                val channel = ReflectionHelpers.getField<TunerController.ResolvedChannel>(fixture.pipeline, "activeChannel")
                val start = fixture.pipeline.start(fixture.tuner, channel.copy(serviceType = 2), selection)
                assertTrue(start.startedAudio)
                val session =
                    fixture.audioSession(selection, selection, connectNotifications = true, serviceType = 2, generation = start.generation)
                installAudioLayoutEvent(session, audio, channelConfiguration = null, dualMono = true)
                val physical = TunerSelectionPolicy.trackIdForAudio(audio)
                val sub = "$physical:sub"
                val published = observeRouteAudioNotifications(session, fixture.pipeline, sub)
                val frame = aacBytes("fff84c000320047ca9a09900000002014100c8000016400038")
                fixture.feedAac(frame)
                fixture.applyAacPcmFormat(48_000, acceptDualMono = true)
                refreshAudioTracks(session)
                assertTrue(fixture.selectAudio(session, sub))
                drainRouteAudioNotifications(session)
                val track = ReflectionHelpers.getField<AudioTrack>(fixture.pipeline, "audioTrack")
                val native = Shadow.extract<DualMonoAudioTrack>(track)
                assertEquals(AudioTrack.DUAL_MONO_MODE_RR, native.modes.last())

                AacProbeBoundary.failNext.set(true)
                try {
                    fixture.feedAac(frame)
                    assertFalse(AacProbeBoundary.failNext.get())
                } finally {
                    AacProbeBoundary.failNext.set(false)
                }
                drainRouteAudioNotifications(session)
                val oldMode = if (initialAsc == null) AudioTrack.DUAL_MONO_MODE_OFF else AudioTrack.DUAL_MONO_MODE_RR
                assertEquals(oldMode, native.modes.last())
                val updated = audio.copy(codecFacts = AribCodecFacts(audioConfigHex = nextAsc))
                val service = installAudioLayoutEvent(session, updated, channelConfiguration = null, dualMono = true)
                published.clear()
                refreshAudioTracks(session)
                assertTrue(invokeMaybeStartPlayback(session, service))
                drainRouteAudioNotifications(session)
                val nextMode = if (nextAsc == null) AudioTrack.DUAL_MONO_MODE_OFF else AudioTrack.DUAL_MONO_MODE_RR
                assertEquals(nextMode, native.modes.last())
                assertPublishedAudioSelection(published, if (nextAsc == null) physical else sub)
                assertEquals(start.generation, fixture.pipeline.currentPlaybackGenerationForTest())
                assertSame(track, ReflectionHelpers.getField<AudioTrack>(fixture.pipeline, "audioTrack"))
            }
        }
    }

    @Test
    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    fun pendingWithdrawalWithoutConfirmedLayoutReconcilesOnCodecInput() = verifyWithdrawnAscRecovery(false)

    @Suppress("LongMethod")
    @Test
    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    fun withdrawnAscNeverProvesDualMonoForReplacementTag() {
        registerAacDecoder()
        val asc = "118004c80000001000"
        Fixture(RuntimeEnvironment.getApplication()).use { fixture ->
            val initial = fixture.audioSelection()
            val audio =
                requireNotNull(initial.audio).copy(
                    componentTag = 0x10,
                    codecFacts = AribCodecFacts(audioConfigHex = asc),
                )
            val selection = initial.copy(video = null, audio = audio, audioDualMono = false, audioChannelConfiguration = "2/0")
            val channel = ReflectionHelpers.getField<TunerController.ResolvedChannel>(fixture.pipeline, "activeChannel")
            val start = fixture.pipeline.start(fixture.tuner, channel.copy(serviceType = 2), selection)
            assertTrue(start.startedAudio)
            val session =
                fixture.audioSession(selection, selection, connectNotifications = true, serviceType = 2, generation = start.generation)
            installAudioLayoutEvent(session, audio, channelConfiguration = "2/0", dualMono = false)
            val updated = audio.copy(componentTag = 0x11, codecFacts = AribCodecFacts(audioConfigHex = null))
            val physical = TunerSelectionPolicy.trackIdForAudio(updated)
            val sub = "$physical:sub"
            val published = observeRouteAudioNotifications(session, fixture.pipeline, sub)
            val frame = aacBytes("fff84c000320047ca9a09900000002014100c8000016400038")
            fixture.feedAac(frame)
            fixture.applyAacPcmFormat(48_000, acceptDualMono = true)
            refreshAudioTracks(session)
            drainRouteAudioNotifications(session)
            val track = ReflectionHelpers.getField<AudioTrack>(fixture.pipeline, "audioTrack")
            val native = Shadow.extract<DualMonoAudioTrack>(track)
            assertTrue(native.modes.isEmpty(), "modes=${native.modes}")
            AacProbeBoundary.failNext.set(true)
            try {
                fixture.feedAac(frame)
                assertFalse(AacProbeBoundary.failNext.get())
            } finally {
                AacProbeBoundary.failNext.set(false)
            }
            drainRouteAudioNotifications(session)
            assertTrue(native.modes.isEmpty(), "modes=${native.modes}")
            val service = installAudioLayoutEvent(session, updated, channelConfiguration = "1/0+1/0", dualMono = true)
            published.clear()
            refreshAudioTracks(session)
            assertTrue(invokeMaybeStartPlayback(session, service))
            drainRouteAudioNotifications(session)
            val detail = "published=$published, modes=${native.modes}"
            assertTrue(native.modes.isEmpty(), detail)
            assertTrue(published.none { sub in it }, detail)
            assertEquals("選択:$physical", published.last(), detail)
            assertEquals(start.generation, fixture.pipeline.currentPlaybackGenerationForTest())
            assertSame(track, ReflectionHelpers.getField<AudioTrack>(fixture.pipeline, "audioTrack"))
        }
    }

    @Test
    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    fun confirmedInputClearsContradictionOfWithdrawnAsc() = verifyWithdrawnAscRecovery(true)

    @Suppress("LongMethod")
    private fun verifyWithdrawnAscRecovery(contradicted: Boolean) {
        registerAacDecoder()
        val asc = "118004c80000001000"
        Fixture(RuntimeEnvironment.getApplication()).use { fixture ->
            val initial = fixture.audioSelection()
            val audio =
                requireNotNull(initial.audio).copy(
                    componentTag = 0x10,
                    codecFacts = AribCodecFacts(audioConfigHex = asc),
                )
            val selection = initial.copy(video = null, audio = audio, audioDualMono = true)
            val channel = ReflectionHelpers.getField<TunerController.ResolvedChannel>(fixture.pipeline, "activeChannel")
            val start = fixture.pipeline.start(fixture.tuner, channel.copy(serviceType = 2), selection)
            assertTrue(start.startedAudio)
            val session =
                fixture.audioSession(selection, selection, connectNotifications = true, serviceType = 2, generation = start.generation)
            installAudioLayoutEvent(session, audio, channelConfiguration = null, dualMono = true)
            val physical = TunerSelectionPolicy.trackIdForAudio(audio)
            val sub = "$physical:sub"
            val published = observeRouteAudioNotifications(session, fixture.pipeline, sub)
            val frame = aacBytes("fff84c000320047ca9a09900000002014100c8000016400038")
            fixture.feedAac(frame)
            fixture.applyAacPcmFormat(48_000, acceptDualMono = true)
            refreshAudioTracks(session)
            assertTrue(fixture.selectAudio(session, sub))
            drainRouteAudioNotifications(session)
            val track = ReflectionHelpers.getField<AudioTrack>(fixture.pipeline, "audioTrack")
            val native = Shadow.extract<DualMonoAudioTrack>(track)
            assertEquals(AudioTrack.DUAL_MONO_MODE_RR, native.modes.last())
            if (contradicted) {
                val differentPce = aacBytes("fff84c0003c0044aa9a0988080040003ac1043206400019000000c800070")
                assertEquals(1, fixture.feedAac(differentPce).releases)
                drainRouteAudioNotifications(session)
                assertEquals(AudioTrack.DUAL_MONO_MODE_OFF, native.modes.last())
            } else {
                AacProbeBoundary.failNext.set(true)
                try {
                    fixture.feedAac(frame)
                    assertFalse(AacProbeBoundary.failNext.get())
                } finally {
                    AacProbeBoundary.failNext.set(false)
                }
                drainRouteAudioNotifications(session)
                val oldMode = AudioTrack.DUAL_MONO_MODE_RR
                assertEquals(oldMode, native.modes.last())
            }
            val updated = audio.copy(codecFacts = AribCodecFacts(audioConfigHex = null))
            val service = installAudioLayoutEvent(session, updated, channelConfiguration = null, dualMono = true)
            published.clear()
            AacProbeBoundary.failMixdownComparisons.set(2)
            try {
                refreshAudioTracks(session)
                assertEquals(1, AacProbeBoundary.failMixdownComparisons.get())
                assertTrue(invokeMaybeStartPlayback(session, service))
                drainRouteAudioNotifications(session)
                assertEquals(0, AacProbeBoundary.failMixdownComparisons.get())
                assertEquals("選択:null", published.last())
                if (contradicted) {
                    val resumed = aacBytes("fff84c000220045e5700c8000016400038")
                    assertEquals(0, fixture.feedAac(resumed).releases)
                    assertEquals(0, fixture.feedAac(frame).releases)
                    assertEquals(0, fixture.feedAac(resumed).releases)
                    drainRouteAudioNotifications(session)
                } else {
                    val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
                    val codec = ReflectionHelpers.getField<MediaCodec>(decoder, "codec")
                    postCodecCallback(codec, 1, 0, null)
                    assertTrue(Shadow.extract<NativeCodec>(codec).inputQueued.await(5, TimeUnit.SECONDS))
                    fixture.drain()
                    drainRouteAudioNotifications(session)
                }
            } finally {
                AacProbeBoundary.failMixdownComparisons.set(0)
            }
            assertEquals(start.generation, fixture.pipeline.currentPlaybackGenerationForTest())
            assertSame(track, ReflectionHelpers.getField<AudioTrack>(fixture.pipeline, "audioTrack"))
            if (contradicted) {
                assertEquals(AudioTrack.DUAL_MONO_MODE_RR, native.modes.last())
                assertPublishedAudioSelection(published, sub)
            } else {
                assertEquals(AudioTrack.DUAL_MONO_MODE_OFF, native.modes.last())
                assertPublishedAudioSelection(published, physical)
            }
        }
    }

    private fun verifyAacSignalingPublication(
        dualMono: Boolean,
        failures: Int,
        failuresAfterSi: Int = 0,
        initialAsc: String? = "118004c80000001000",
        nextAsc: String? = null,
    ) {
        registerAacDecoder()
        Fixture(RuntimeEnvironment.getApplication()).use { fixture ->
            val initial = fixture.audioSelection()
            val audio =
                requireNotNull(initial.audio).copy(
                    componentTag = 0x10,
                    codecFacts = AribCodecFacts(audioConfigHex = initialAsc),
                )
            val selection = initial.copy(video = null, audio = audio, audioDualMono = true)
            val channel = ReflectionHelpers.getField<TunerController.ResolvedChannel>(fixture.pipeline, "activeChannel")
            val start = fixture.pipeline.start(fixture.tuner, channel.copy(serviceType = 2), selection)
            assertTrue(start.startedAudio)
            val session =
                fixture.audioSession(selection, selection, connectNotifications = true, serviceType = 2, generation = start.generation)
            installAudioLayoutEvent(session, audio, channelConfiguration = null, dualMono = true)
            val physical = TunerSelectionPolicy.trackIdForAudio(audio)
            val sub = "$physical:sub"
            val published = observeRouteAudioNotifications(session, fixture.pipeline, sub)
            val frame = aacBytes("fff84c000320047ca9a09900000002014100c8000016400038")
            fixture.feedAac(frame)
            fixture.applyAacPcmFormat(48_000, acceptDualMono = true)
            refreshAudioTracks(session)
            assertTrue(fixture.selectAudio(session, sub))
            drainRouteAudioNotifications(session)
            assertEquals("選択:$sub", published.last())
            val track = ReflectionHelpers.getField<AudioTrack>(fixture.pipeline, "audioTrack")
            val native = Shadow.extract<DualMonoAudioTrack>(track)
            assertEquals(AudioTrack.DUAL_MONO_MODE_RR, native.modes.last())
            val updated = audio.copy(codecFacts = AribCodecFacts(audioConfigHex = nextAsc))
            val service = installAudioLayoutEvent(session, updated, channelConfiguration = null, dualMono = dualMono)
            published.clear()
            AacProbeBoundary.failMixdownComparisons.set(failures)
            try {
                refreshAudioTracks(session)
                assertEquals(failuresAfterSi, AacProbeBoundary.failMixdownComparisons.get())
                assertEquals(listOf("一覧:$physical", "選択:null"), published)
                assertTrue(invokeMaybeStartPlayback(session, service))
                drainRouteAudioNotifications(session)
                if (failuresAfterSi > 0) {
                    assertEquals("選択:null", published.last())
                    val modes = native.modes.toList()
                    sendPrivateMainAudioCommand(session)
                    assertEquals(modes, native.modes)
                    assertEquals("選択:null", published.last())
                    fixture.feedAac(frame)
                    drainRouteAudioNotifications(session)
                }
                val mode = if (dualMono) AudioTrack.DUAL_MONO_MODE_RR else AudioTrack.DUAL_MONO_MODE_OFF
                assertEquals(mode, native.modes.last())
                assertPublishedAudioSelection(published, if (dualMono) sub else physical)
                assertEquals(start.generation, fixture.pipeline.currentPlaybackGenerationForTest())
            } finally {
                AacProbeBoundary.failMixdownComparisons.set(0)
            }
        }
    }

    private fun verifyPmtChangeDoesNotPublishOldAudioPresentation(change: (AribElementaryStream) -> AribElementaryStream) {
        registerAacDecoder()
        withAacStartup("118004c80000001000") { fixture, generation ->
            val selection = ReflectionHelpers.getField<TunerController.AvStreamSelection>(fixture.pipeline, "activeSelection")
            val session = fixture.audioSession(selection, selection, connectNotifications = true, serviceType = 2, generation = generation)
            val audio = requireNotNull(selection.audio)
            val physical = TunerSelectionPolicy.trackIdForAudio(audio)
            val sub = "$physical:sub"
            val published = observeRouteAudioNotifications(session, fixture.pipeline, sub)
            fixture.feedAac(aacBytes("fff84c000220045e5700c8000016400038"))
            fixture.applyAacPcmFormat(48_000, acceptDualMono = true)
            drainRouteAudioNotifications(session)
            assertTrue(session.onSelectTrack(TvTrackInfo.TYPE_AUDIO, sub))
            drainRouteAudioNotifications(session)
            assertEquals("選択:$sub", published.last())
            val track = ReflectionHelpers.getField<AudioTrack>(fixture.pipeline, "audioTrack")
            val native = Shadow.extract<DualMonoAudioTrack>(track)
            val modes = native.modes.toList()

            val snapshot = ReflectionHelpers.getField<LivePlaybackSnapshot>(session, "latestLiveSnapshot")
            val next = change(audio)
            val service = snapshot.services.single().copy(streams = listOf(next))
            ReflectionHelpers.setField(session, "latestLiveSnapshot", snapshot.copy(services = listOf(service)))
            published.clear()
            refreshAudioTracks(session)
            assertEquals(listOf("一覧:${TunerSelectionPolicy.trackIdForAudio(next)}", "選択:null"), published)
            assertFalse(session.onSelectTrack(TvTrackInfo.TYPE_AUDIO, sub))
            sendPrivateMainAudioCommand(session)
            assertEquals(modes, native.modes)
            assertEquals("選択:null", published.last())
            assertEquals(generation, fixture.pipeline.currentPlaybackGenerationForTest())
        }
    }

    @Test
    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    fun audioPresentationBurstPublishesLatestModeWithoutReleasingSession() {
        registerAacDecoder()
        val dual = aacBytes("fff84c000220045e5700c8000016400038")
        val layout21 = aacBytes("fff84c000280043910206400019000000c800070")
        withAacStartup("118004c80000001000") { fixture, generation ->
            val selection = ReflectionHelpers.getField<TunerController.AvStreamSelection>(fixture.pipeline, "activeSelection")
            val session = fixture.audioSession(selection, selection, connectNotifications = true, serviceType = 2, generation = generation)
            val sub = "${TunerSelectionPolicy.trackIdForAudio(requireNotNull(selection.audio))}:sub"
            val published = observeRouteAudioNotifications(session, fixture.pipeline, sub)
            fixture.feedAac(dual)
            fixture.applyAacPcmFormat(48_000, acceptDualMono = true)
            drainRouteAudioNotifications(session)
            val callback = ReflectionHelpers.getField<(Long) -> Unit>(fixture.pipeline, "onAudioPresentationChanged")
            val notifications = AtomicInteger()
            fixture.pipeline.setOnAudioPresentationChanged {
                notifications.incrementAndGet()
                callback(it)
            }
            val owner = ReflectionHelpers.getField<LifecycleSerialExecutor>(session, "sessionExecutor")
            val entered = CountDownLatch(1)
            val resume = CountDownLatch(1)
            owner.executeData {
                entered.countDown()
                check(resume.await(10, TimeUnit.SECONDS))
            }
            try {
                assertTrue(entered.await(5, TimeUnit.SECONDS))
                val events =
                    List(80) { index ->
                        val frame = if (index % 2 == 0) dual else layout21
                        mediaEvent(frame.size.toLong(), pts90k = 90_000L + index * 1_920L).also { event ->
                            val block = ReflectionHelpers.callConstructor(MediaCodec.LinearBlock::class.java)
                            Shadow.extract<NativeLinearBlock>(block).data = frame
                            Shadow.extract<NativeMediaEvent>(event).block = block
                        }
                    }
                deliver(ReflectionHelpers.getField<Filter>(fixture.pipeline, "audioFilter"), events.toTypedArray())
                fixture.drain()
                assertTrue(notifications.get() > 64)
                assertFalse(ReflectionHelpers.getField<AtomicBoolean>(session, "releaseOnce").get())
            } finally {
                resume.countDown()
            }
            drainRouteAudioNotifications(session)
            assertFalse(ReflectionHelpers.getField<AtomicBoolean>(session, "releaseOnce").get())
            assertPublishedAudioSelection(published, TunerSelectionPolicy.trackIdForAudio(requireNotNull(selection.audio)))
            fixture.feedAac(dual)
            drainRouteAudioNotifications(session)
            assertTrue(fixture.selectAudio(session, sub))
            drainRouteAudioNotifications(session)
            assertEquals("選択:$sub", published.last())
            verifyLateAudioNotificationAfterRegistrationLoss(session, generation, callback, published)
        }
    }

    private fun verifyLateAudioNotificationAfterRegistrationLoss(
        session: MaleicacidLiveSession,
        generation: Long,
        onAudioPresentationChanged: (Long) -> Unit,
        published: MutableList<String>,
    ) {
        val owner = ReflectionHelpers.getField<LifecycleSerialExecutor>(session, "sessionExecutor")
        owner.callControl(5_000L) {
            val failure =
                PlaybackPipeline.PlaybackUnavailable(
                    PlaybackPipeline.PlaybackUnavailableReason.AUDIO_UNAVAILABLE,
                    generation = generation,
                )
            ReflectionHelpers.callInstanceMethod<Unit>(
                session,
                "handlePlaybackUnavailable",
                ReflectionHelpers.ClassParameter.from(PlaybackPipeline.PlaybackUnavailable::class.java, failure),
            )
            assertTrue(ReflectionHelpers.getField<PlaybackStartState>(session, "playbackState") is PlaybackStartState.Failed)
            val snapshot = ReflectionHelpers.getField<LivePlaybackSnapshot>(session, "latestLiveSnapshot")
            val key = snapshot.services.single().serviceKey
            val facts = snapshot.semanticFactsByServiceKey.getValue(key).copy(pcrPidResolved = false)
            ReflectionHelpers.setField(session, "latestLiveSnapshot", snapshot.copy(semanticFactsByServiceKey = mapOf(key to facts)))
            ReflectionHelpers.callInstanceMethod<Unit>(session, "refreshPublishedTracks")
        }
        drainRouteAudioNotifications(session)
        assertEquals(listOf("一覧:", "選択:null"), published.takeLast(2))
        val withdrawn = published.toList()
        onAudioPresentationChanged(generation)
        drainRouteAudioNotifications(session)
        assertEquals(withdrawn, published)
    }

    @Test
    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class, RouteDevice::class])
    fun audioPresentationAcrossRouteRestartPublishesNewGeneration() {
        registerAacDecoder()
        val dual = aacBytes("fff84c000220045e5700c8000016400038")
        withAacStartup("118004c80000001000") { fixture, generation ->
            val selection = ReflectionHelpers.getField<TunerController.AvStreamSelection>(fixture.pipeline, "activeSelection")
            val session = fixture.audioSession(selection, selection, connectNotifications = true, serviceType = 2, generation = generation)
            val physical = TunerSelectionPolicy.trackIdForAudio(requireNotNull(selection.audio))
            val published = observeRouteAudioNotifications(session, fixture.pipeline, "$physical:sub")
            val service = checkNotNull(ReflectionHelpers.callInstanceMethod<AribService?>(session, "getLatestService"))
            ReflectionHelpers.callInstanceMethod<Unit>(
                session,
                "updateTracks",
                ReflectionHelpers.ClassParameter.from(AribService::class.java, service),
            )
            drainRouteAudioNotifications(session)
            assertEquals(listOf("一覧:$physical"), published)
            published.clear()

            val owner = ReflectionHelpers.getField<LifecycleSerialExecutor>(session, "sessionExecutor")
            val entered = CountDownLatch(1)
            val resume = CountDownLatch(1)
            owner.executeData {
                entered.countDown()
                check(resume.await(10, TimeUnit.SECONDS))
            }
            try {
                assertTrue(entered.await(5, TimeUnit.SECONDS))
                fixture.feedAac(dual)
                fixture.applyAacPcmFormat(48_000, acceptDualMono = true)
                val previous = ReflectionHelpers.getField<AudioTrack>(fixture.pipeline, "audioTrack")
                verifyAacRouteRestart(fixture, generation)
                assertTrue(fixture.pipeline.currentPlaybackGenerationForTest() > generation)
                fixture.feedAac(dual)
                fixture.applyAacPcmFormat(48_000, acceptDualMono = true)
                assertTrue(previous !== ReflectionHelpers.getField<AudioTrack>(fixture.pipeline, "audioTrack"))
            } finally {
                resume.countDown()
            }
            drainRouteAudioNotifications(session)
            assertEquals(listOf("一覧:$physical:main,$physical:sub,$physical:main_sub", "選択:$physical:main"), published)
        }
    }

    @Test
    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    fun frontPairJniFailureKeepsPhysicalAudioAndPlayback() {
        registerAacDecoder()
        val dual = aacBytes("fff84c000220045e5700c8000016400038")
        val asc = requireNotNull(NativeAribSiParser.probeAacConfiguration(dual, null, inferMissingPceLayout = true)).audioSpecificConfig
        val frontPair = assertNotNull(NativeAribSiParser.adtsPresentation(dual).frontPair)
        assertEquals(AacFrontPairDto(frequencyIndex = 3, firstSceTag = 0, secondSceTag = 1), frontPair)
        assertEquals(frontPair, NativeAribSiParser.frontPairForDecoder(asc))
        assertEquals(
            frontPair.copy(firstSceTag = 1, secondSceTag = 0),
            NativeAribSiParser.frontPairForDecoder(aacBytes("118004c80000020000")),
        )
        assertEquals(
            frontPair.copy(frequencyIndex = 4),
            NativeAribSiParser.frontPairForDecoder(aacBytes("120005080000001000")),
        )
        verifyAacStartupWithPhysicalTrack(
            withoutPce = dual,
            asc = asc,
            failFrontPair = true,
        )
        verifyRaisedPceKeepsPhysicalAudio(dual)
    }

    private fun verifyRaisedPceKeepsPhysicalAudio(dual: ByteArray) {
        val raisedAsc = "118004c80000001003ac40f4"
        assertNull(NativeAribSiParser.frontPairForDecoder(aacBytes(raisedAsc)))
        Fixture(RuntimeEnvironment.getApplication()).use { fixture ->
            val initial = fixture.audioSelection()
            val audio = requireNotNull(initial.audio).copy(codecFacts = AribCodecFacts(audioConfigHex = raisedAsc))
            val selection = initial.copy(video = null, audio = audio, audioDualMono = true)
            val channel = ReflectionHelpers.getField<TunerController.ResolvedChannel>(fixture.pipeline, "activeChannel")
            val started = fixture.pipeline.start(fixture.tuner, channel.copy(serviceType = 2), selection)
            assertTrue(started.startedAudio)
            val session = fixture.audioSession(selection, selection, serviceType = 2, generation = started.generation)
            fixture.feedAac(dual)
            assertContentEquals(aacBytes(raisedAsc), fixture.configuredAacAsc())
            fixture.applyAacPcmFormat(48_000, acceptDualMono = true)
            val physical = TunerSelectionPolicy.trackIdForAudio(audio)
            refreshAudioTracks(session)
            val published = ReflectionHelpers.getField<Set<TvTrackInfo>>(session, "publishedTracks")
            assertEquals(listOf(physical), published.filter { it.type == TvTrackInfo.TYPE_AUDIO }.map { it.id })
            assertFalse(fixture.selectAudio(session, "$physical:sub"))
            val track = ReflectionHelpers.getField<AudioTrack>(fixture.pipeline, "audioTrack")
            assertTrue(Shadow.extract<DualMonoAudioTrack>(track).modes.isEmpty())
            assertEquals(started.generation, fixture.pipeline.currentPlaybackGenerationForTest())
        }
    }

    private fun verifyAacStartupWithPhysicalTrack(
        withoutPce: ByteArray,
        asc: ByteArray,
        failFrontPair: Boolean = false,
        channels: Int = 2,
        channelMask: Int = AudioFormat.CHANNEL_OUT_STEREO,
    ) {
        Fixture(RuntimeEnvironment.getApplication()).use { fixture ->
            val selection = fixture.audioSelection().copy(video = null)
            val channel = ReflectionHelpers.getField<TunerController.ResolvedChannel>(fixture.pipeline, "activeChannel")
            val session = fixture.audioSession(selection, selection, connectNotifications = true, serviceType = 2)
            val physical = TunerSelectionPolicy.trackIdForAudio(requireNotNull(selection.audio))
            val sub = "$physical:sub"
            val start = fixture.pipeline.start(fixture.tuner, channel.copy(serviceType = 2), selection)
            assertTrue(start.startedAudio, start.diagnostics.toString())
            val state = ReflectionHelpers.getField<PlaybackStartState.Started>(session, "playbackState")
            ReflectionHelpers.setField(session, "playbackState", state.copy(pipelineGeneration = start.generation))
            val notifications = observeRouteAudioNotifications(session, fixture.pipeline, sub)

            AacProbeBoundary.failNextConfiguredFrontPair.set(failFrontPair)
            val first = fixture.feedAac(withoutPce)
            assertFalse(AacProbeBoundary.failNextConfiguredFrontPair.get())
            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
            assertContentEquals(asc, configuredAacAsc(decoder))
            val codec = assertNotNull(ReflectionHelpers.getField<MediaCodec?>(decoder, "codec"))
            val nativeCodec = Shadow.extract<NativeCodec>(codec)
            postCodecCallback(codec, 1, 0, null)
            assertTrue(nativeCodec.inputQueued.await(5, TimeUnit.SECONDS))
            fixture.drain()
            assertTrue(first.block === nativeCodec.lastInputBlock)

            fixture.applyAacPcmFormat(48_000, channels = channels, channelMask = channelMask)
            val sync = ReflectionHelpers.getField<MediaSync>(fixture.pipeline, "mediaSync")
            val queuedAudioSizes = Shadow.extract<PlaybackStartupCleanupTest.NativeMediaSync>(sync).queuedAudioSizes
            val queuedBefore = queuedAudioSizes.size
            val pcmFrameSize = channels * Short.SIZE_BYTES
            verifyAacDecodedOutput(fixture, codec, start.generation, withoutPce.size, pcmFrameSize)
            assertEquals(listOf(pcmFrameSize * 4), queuedAudioSizes.drop(queuedBefore))
            drainRouteAudioNotifications(session)
            assertFalse(fixture.selectAudio(session, sub))
            assertTrue(fixture.selectAudio(session, physical))
            drainRouteAudioNotifications(session)
            assertEquals(listOf("一覧:$physical"), notifications.filter { it.startsWith("一覧:") }.distinct())
            assertEquals("選択:$physical", notifications.last())
            assertTrue(notifications.filter { it.startsWith("選択:") }.all { it == "選択:null" || it == "選択:$physical" })
            val track = ReflectionHelpers.getField<AudioTrack>(fixture.pipeline, "audioTrack")
            assertEquals(channels, track.channelCount)
            assertEquals(channelMask, track.format.channelMask)
            assertTrue(Shadow.extract<DualMonoAudioTrack>(track).modes.isEmpty())
            if (failFrontPair) {
                fixture.feedAac(withoutPce)
                drainRouteAudioNotifications(session)
                assertTrue(fixture.selectAudio(session, sub))
                drainRouteAudioNotifications(session)
                assertEquals("選択:$sub", notifications.last())
                assertEquals(AudioTrack.DUAL_MONO_MODE_RR, Shadow.extract<DualMonoAudioTrack>(track).modes.last())
                assertEquals(start.generation, fixture.pipeline.currentPlaybackGenerationForTest())
                assertTrue(codec === ReflectionHelpers.getField<MediaCodec>(decoder, "codec"))
                assertTrue(track === ReflectionHelpers.getField<AudioTrack>(fixture.pipeline, "audioTrack"))
            }
            fixture.pipeline.stop()
            assertEquals(1, first.releases)
            assertEquals(1, Shadow.extract<NativeLinearBlock>(requireNotNull(first.block)).recycles)
        }
    }

    // 登録済みlistenerから本番の再生成とSessionの通知を通し、Android入出力の境界だけを模擬する。
    @Suppress("LongMethod")
    private fun checkRoutingRestart(
        channels: Int,
        acceptDualMono: Boolean = true,
    ) {
        Fixture(RuntimeEnvironment.getApplication()).use { fixture ->
            val selection = fixture.audioSelection().copy(video = null)
            val activeChannel = ReflectionHelpers.getField<TunerController.ResolvedChannel>(fixture.pipeline, "activeChannel")
            val channel = activeChannel.copy(serviceType = 2)
            val session = fixture.audioSession(selection, selection, connectNotifications = true, serviceType = channel.serviceType)
            val physical = TunerSelectionPolicy.trackIdForAudio(requireNotNull(selection.audio))
            val sub = "$physical:sub"
            val started = fixture.pipeline.start(fixture.tuner, channel, selection)
            assertTrue(started.startedAudio, started.diagnostics.toString())
            val state = ReflectionHelpers.getField<PlaybackStartState.Started>(session, "playbackState")
            ReflectionHelpers.setField(session, "playbackState", state.copy(pipelineGeneration = started.generation))
            val callbacks = observeRouteAudioNotifications(session, fixture.pipeline, sub)
            val previous = fixture.deliverRoutePcmFormat(2)
            drainRouteAudioNotifications(session)
            assertTrue(fixture.selectAudio(session, sub))
            drainRouteAudioNotifications(session)
            assertEquals("選択:$sub", callbacks.last())
            val listener =
                ReflectionHelpers.getField<AudioRouting.OnRoutingChangedListener>(fixture.pipeline, "audioRoutingListener")
            val nativeTrack = Shadow.extract<DualMonoAudioTrack>(previous)
            assertEquals(AudioTrack.DUAL_MONO_MODE_RR, nativeTrack.modes.last())

            nativeTrack.route = routeDevice(1)
            listener.onRoutingChanged(previous)
            fixture.drain()
            assertEquals(started.generation, fixture.pipeline.currentPlaybackGenerationForTest())

            callbacks.clear()
            nativeTrack.route = routeDevice(2)
            listener.onRoutingChanged(previous)
            fixture.drain()
            assertTrue(fixture.pipeline.currentPlaybackGenerationForTest() > started.generation)
            drainRouteAudioNotifications(session)
            assertNull(ReflectionHelpers.getField<AudioTrack?>(fixture.pipeline, "audioTrack"))
            assertTrue("選択:null" in callbacks, callbacks.toString())
            assertFalse("選択:$sub" in callbacks, callbacks.toString())
            val outputBoundary = callbacks.size
            callbacks += "新出力"
            val replacement = fixture.deliverRoutePcmFormat(channels, acceptDualMono)
            assertTrue(previous !== replacement)
            drainRouteAudioNotifications(session)

            val publication = callbacks.indexOfLast { it.startsWith("一覧:") }
            val selectionNotice = callbacks.indexOfLast { it.startsWith("選択:") }
            assertTrue(publication >= 0 && selectionNotice > publication, callbacks.toString())
            assertTrue(selectionNotice > outputBoundary, callbacks.toString())
            val reappliesSub = channels == 2 && acceptDualMono
            val expected = if (reappliesSub) sub else physical
            assertEquals("選択:$expected", callbacks[selectionNotice])
            val published = callbacks[publication].removePrefix("一覧:").split(",")
            val replacementShadow = Shadow.extract<DualMonoAudioTrack>(replacement)
            assertEquals(acceptDualMono, replacementShadow.accept)
            val modes = replacementShadow.modes
            if (reappliesSub) {
                assertTrue(publication > outputBoundary, callbacks.toString())
                assertTrue(sub in published)
                assertEquals(AudioTrack.DUAL_MONO_MODE_RR, modes.last())
            } else {
                assertEquals(listOf(physical), published)
                assertEquals(channels == 2, AudioTrack.DUAL_MONO_MODE_RR in modes)
                assertTrue("選択:$sub" !in callbacks)
            }
        }
    }

    private fun routeDevice(id: Int): AudioDeviceInfo =
        Shadow.newInstanceOf(AudioDeviceInfo::class.java).also { Shadow.extract<RouteDevice>(it).id = id }

    private fun sendPrivateMainAudioCommand(session: MaleicacidLiveSession) {
        session.onAppPrivateCommand(
            MaleicacidLiveSession.ACTION_SET_DUAL_MONO_PRESENTATION,
            android.os.Bundle().apply {
                putString(MaleicacidLiveSession.EXTRA_DUAL_MONO_PRESENTATION, MaleicacidLiveSession.DUAL_MONO_MAIN)
            },
        )
        drainRouteAudioNotifications(session)
    }

    private fun drainRouteAudioNotifications(session: MaleicacidLiveSession) {
        val owner = ReflectionHelpers.getField<LifecycleSerialExecutor>(session, "sessionExecutor")
        val drained = CountDownLatch(1)
        owner.executeData { drained.countDown() }
        assertTrue(drained.await(5, TimeUnit.SECONDS))
        Shadows.shadowOf(Looper.getMainLooper()).idle()
    }

    private fun assertPublishedAudioSelection(
        events: List<String>,
        selected: String,
    ) {
        val listIndex = events.indexOfLast { it.startsWith("一覧:") }
        val selectionIndex = events.indexOfLast { it.startsWith("選択:") }
        assertTrue(listIndex >= 0 && selectionIndex > listIndex, events.toString())
        assertTrue(selected in events[listIndex].removePrefix("一覧:").split(","), events.toString())
        assertEquals("選択:$selected", events[selectionIndex])
    }

    private fun observeRouteAudioNotifications(
        session: MaleicacidLiveSession,
        pipeline: PlaybackPipeline,
        sub: String,
    ): MutableList<String> {
        val events = mutableListOf<String>()
        val callbackType = Class.forName("android.media.tv.ITvInputSessionCallback")
        val callback =
            java.lang.reflect.Proxy.newProxyInstance(callbackType.classLoader, arrayOf(callbackType)) { _, method, args ->
                when (method.name) {
                    "onTracksChanged" -> {
                        val ids =
                            (args!![0] as List<*>)
                                .filterIsInstance<TvTrackInfo>()
                                .filter { it.type == TvTrackInfo.TYPE_AUDIO }
                                .map { it.id }
                        if (sub in ids && "新出力" in events) {
                            val track = ReflectionHelpers.getField<AudioTrack>(pipeline, "audioTrack")
                            val nativeTrack = Shadow.extract<DualMonoAudioTrack>(track)
                            assertTrue(nativeTrack.accept)
                            assertEquals(AudioTrack.DUAL_MONO_MODE_RR, nativeTrack.modes.last())
                        }
                        events += "一覧:${ids.joinToString(",")}"
                    }

                    "onTrackSelected" -> {
                        if (args!![0] == TvTrackInfo.TYPE_AUDIO) events += "選択:${args[1]}"
                    }
                }
                null
            }
        ReflectionHelpers.setField(session, "mSessionCallback", callback)
        ReflectionHelpers.setField(session, "mHandler", Handler(Looper.getMainLooper()))
        return events
    }

    private fun Fixture.deliverRoutePcmFormat(
        channels: Int,
        acceptDualMono: Boolean = true,
    ): AudioTrack {
        attachCodec(audio = true, dualAac = true)
        val frame = byteArrayOf(-1, -8, 76, 0, 2, 32, 4, 94, 87, 0, -56, 0, 0, 22, 64, 0, 56)
        val event = mediaEvent(frame.size.toLong())
        val block = ReflectionHelpers.callConstructor(MediaCodec.LinearBlock::class.java)
        Shadow.extract<NativeLinearBlock>(block).data = frame
        Shadow.extract<NativeMediaEvent>(event).block = block
        deliver(ReflectionHelpers.getField(pipeline, "audioFilter"), event)
        drain()
        val format = MediaFormat.createAudioFormat(MediaFormat.MIMETYPE_AUDIO_RAW, 48_000, channels)
        val mask = if (channels == 2) AudioFormat.CHANNEL_OUT_STEREO else AudioFormat.CHANNEL_OUT_MONO
        format.setInteger(MediaFormat.KEY_CHANNEL_MASK, mask)
        return executor.callControl(5_000L) {
            val decoder = ReflectionHelpers.getField<Any>(pipeline, "audioDecoder")
            DualMonoAudioTrack.acceptOnNextRouteRead.set(acceptDualMono)
            try {
                ReflectionHelpers.callInstanceMethod<Unit>(
                    decoder,
                    "onOutputFormatChanged",
                    ReflectionHelpers.ClassParameter.from(MediaFormat::class.java, format),
                )
                ReflectionHelpers.getField(pipeline, "audioTrack")
            } finally {
                DualMonoAudioTrack.acceptOnNextRouteRead.remove()
            }
        }
    }

    @Implements(AudioDeviceInfo::class)
    class RouteDevice {
        var id = 0

        @Implementation(methodName = "getId")
        fun routeId(): Int = id
    }

    @Suppress("LongMethod")
    @Test
    fun tunerResourceLossWithdrawsSelectedDualMonoWithoutStoppingTwice() {
        Fixture().use { fixture ->
            fixture.decoder(audio = true, aac = true)
            fixture.attachCodec(audio = true, dualAac = true)
            val selection = fixture.audioSelection()
            val session = fixture.audioSession(selection, selection)
            val controller = ReflectionHelpers.getField<TunerController>(session, "tunerController")
            val physical = TunerSelectionPolicy.trackIdForAudio(requireNotNull(selection.audio))
            val sub = "$physical:sub"
            val filter = fixture.avFilter(true)
            val frame = byteArrayOf(-1, -8, 76, 0, 2, 32, 4, 94, 87, 0, -56, 0, 0, 22, 64, 0, 56)
            val sample = mediaEvent(frame.size.toLong())
            val block = ReflectionHelpers.callConstructor(MediaCodec.LinearBlock::class.java)
            Shadow.extract<NativeLinearBlock>(block).data = frame
            Shadow.extract<NativeMediaEvent>(sample).block = block
            deliver(filter, sample)
            fixture.drain()

            val format =
                AudioFormat
                    .Builder()
                    .setSampleRate(48_000)
                    .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                    .setChannelMask(AudioFormat.CHANNEL_OUT_STEREO)
                    .build()
            val track =
                AudioTrack
                    .Builder()
                    .setAudioFormat(format)
                    .setBufferSizeInBytes(4_096)
                    .build()
            ReflectionHelpers.setField(fixture.pipeline, "audioTrack", track)
            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
            val output = MediaFormat.createAudioFormat(MediaFormat.MIMETYPE_AUDIO_RAW, 48_000, 2)
            output.setInteger(MediaFormat.KEY_CHANNEL_MASK, AudioFormat.CHANNEL_OUT_STEREO)
            ReflectionHelpers.callInstanceMethod<Unit>(
                decoder,
                "onOutputFormatChanged",
                ReflectionHelpers.ClassParameter.from(MediaFormat::class.java, output),
            )

            val notifications = mutableListOf<Pair<List<String>?, String?>>()
            val callbackType = Class.forName("android.media.tv.ITvInputSessionCallback")
            val callback =
                java.lang.reflect.Proxy.newProxyInstance(callbackType.classLoader, arrayOf(callbackType)) { _, method, args ->
                    when (method.name) {
                        "onTracksChanged" -> {
                            val audio = (args!![0] as List<*>).filterIsInstance<TvTrackInfo>().filter { it.type == TvTrackInfo.TYPE_AUDIO }
                            notifications += audio.map { it.id } to null
                        }

                        "onTrackSelected" -> {
                            if (args!![0] == TvTrackInfo.TYPE_AUDIO) notifications += null to (args[1] as String?)
                        }
                    }
                    null
                }
            ReflectionHelpers.setField(session, "mSessionCallback", callback)
            ReflectionHelpers.setField(session, "mHandler", Handler(Looper.getMainLooper()))
            refreshAudioTracks(session)
            assertTrue(fixture.selectAudio(session, sub))
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            assertEquals(null to sub, notifications.last())
            assertEquals(AudioTrack.DUAL_MONO_MODE_RR, Shadow.extract<DualMonoAudioTrack>(track).modes.last())
            notifications.clear()

            val sessionOwner = ReflectionHelpers.getField<LifecycleSerialExecutor>(session, "sessionExecutor")
            ReflectionHelpers.setField(session, "currentGeneration", 7L)
            sessionOwner.callControl(5_000L) {
                ReflectionHelpers.callInstanceMethod<Unit>(
                    session,
                    "handleTunerResourceLost",
                    ReflectionHelpers.ClassParameter.from(Long::class.javaPrimitiveType, 6L),
                )
            }
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            assertTrue(notifications.isEmpty())
            assertTrue(track === ReflectionHelpers.getField<Any?>(fixture.pipeline, "audioTrack"))

            val controllerOwner = ReflectionHelpers.getField<ControllerSerialExecutor>(controller, "sectionExecutor")
            controllerOwner
                .submitControl {
                    ReflectionHelpers.setField(controller, "tuneGeneration", 7L)
                    ReflectionHelpers.setField(controller, "tuneAccepted", true)
                    ReflectionHelpers.callInstanceMethod<Unit>(controller, "handleTunerResourceLostOnController")
                }.get(5, TimeUnit.SECONDS)
            val drained = CountDownLatch(1)
            sessionOwner.executeData { drained.countDown() }
            assertTrue(drained.await(5, TimeUnit.SECONDS))
            Shadows.shadowOf(Looper.getMainLooper()).idle()

            assertEquals(PlaybackStartState.Stopped, ReflectionHelpers.getField<PlaybackStartState>(session, "playbackState"))
            assertNull(ReflectionHelpers.getField<Any?>(fixture.pipeline, "audioTrack"))
            assertEquals(8L, fixture.pipeline.currentPlaybackGenerationForTest())
            assertEquals(1, Shadow.extract<NativeFilter>(filter).closes)
            val expected = listOf<Pair<List<String>?, String?>>(listOf(physical) to null, null to null)
            assertEquals(expected, notifications)
        }
    }

    @Test
    fun completeAdtsProbeUsesEachAuEvenWhenHeadersAgree() {
        val parser = NativeAribSiParser
        val dual = aacBytes("fff84c000220045e5700c8000016400038")
        val surround = aacBytes("fff84c0002e004fe7f20640001900002264000190000e0")
        val dualObservation = parser.adtsPresentation(dual)
        val surroundObservation = parser.adtsPresentation(surround)
        assertEquals(dualObservation.configuration, surroundObservation.configuration)
        val cases = listOf(Triple(dual, dualObservation, 2), Triple(surround, surroundObservation, 4))
        for ((au, observed, channels) in cases) {
            val projected = parser.configurationFromObservation(observed, inferMissingPceLayout = true)
            val probed = parser.probeAacConfiguration(au, null, inferMissingPceLayout = true)
            assertEquals(channels, projected?.channelCount)
            assertEquals(projected, probed)
        }
        val valid = aacBytes("fff84c00036004799fa0988080040000206400019000000c800070")
        val corrupt = aacBytes("fff84c00038004799fa0988080040000206400019000000c80007000")
        val verified = parser.adtsPresentation(valid)
        assertEquals(3, parser.configurationFromObservation(verified)?.channelCount)
        assertEquals(verified.configuration, parser.adtsPresentation(corrupt).configuration)
        assertTrue(
            assertFailsWith<AacConfigurationProbeException> {
                parser.probeAacConfiguration(corrupt, null, requireVerifiedPce = true)
            }.disproved,
        )
    }

    private fun verifyAacConfigurationAcrossJni(
        dual: ByteArray,
        stereo: ByteArray,
        malformed: ByteArray,
        withPce: ByteArray,
    ) {
        val parser = NativeAribSiParser
        assertNull(parser.adtsPresentation(malformed).dualMono)
        assertEquals(false, parser.adtsPresentation(stereo).dualMono)

        val configuredStereo = requireNotNull(parser.probeAacConfiguration(stereo, null))
        assertNull(parser.frontPairForDecoder(configuredStereo.audioSpecificConfig))
        val signaledAsc = "118004c80000001000"
        for ((frame, asc) in listOf(dual to null, withPce to null, dual to signaledAsc)) {
            val fact = parser.adtsPresentation(frame)
            val configured = requireNotNull(parser.probeAacConfiguration(frame, asc, inferMissingPceLayout = true))
            assertEquals(true, fact.dualMono)
            assertEquals(2, configured.channelCount)
            assertEquals(requireNotNull(fact.frontPair), parser.frontPairForDecoder(configured.audioSpecificConfig))
        }
    }

    @Implements(AudioTrack::class)
    class DualMonoAudioTrack : org.robolectric.shadows.ShadowAudioTrack() {
        val modes = mutableListOf<Int>()
        var accept = true
        var rejectMode: Int? = null
        var route: AudioDeviceInfo? = null
        var onModeChange: (() -> Unit)? = null

        companion object {
            val acceptOnNextRouteRead = ThreadLocal<Boolean>()
        }

        @Implementation(methodName = "getRoutedDevice")
        fun routedDevice(): AudioDeviceInfo? {
            // 新Trackの経路listener登録時に、最初の主副適用より先に出力先の応答を設定する。
            acceptOnNextRouteRead.get()?.let {
                accept = it
                acceptOnNextRouteRead.remove()
            }
            return route
        }

        @Implementation
        fun setDualMonoMode(mode: Int): Boolean {
            modes += mode
            onModeChange?.invoke()
            return accept && mode != rejectMode
        }
    }

    private fun Fixture.queueAacPcm(
        frame: ByteArray,
        generation: Long,
        acceptDualMono: Boolean? = null,
    ): Pair<MediaCodec, NativeMediaEvent> {
        val sample = feedAac(frame)
        val decoder = ReflectionHelpers.getField<Any>(pipeline, "audioDecoder")
        val codec = ReflectionHelpers.getField<MediaCodec>(decoder, "codec")
        postCodecCallback(codec, 1, 0, null)
        assertTrue(Shadow.extract<NativeCodec>(codec).inputQueued.await(5, TimeUnit.SECONDS))
        drain()
        applyAacPcmFormat(48_000, acceptDualMono)
        verifyAacDecodedOutput(this, codec, generation, frame.size)
        return codec to sample
    }

    private fun refreshAudioTracks(session: MaleicacidLiveSession) {
        val snapshot = ReflectionHelpers.getField<com.maleicacid.tvinput.aribsi.LivePlaybackSnapshot>(session, "latestLiveSnapshot")
        val owner = ReflectionHelpers.getField<LifecycleSerialExecutor>(session, "sessionExecutor")
        owner.callControl(5_000L) {
            ReflectionHelpers.callInstanceMethod<Unit>(
                session,
                "updateTracksFromSi",
                ReflectionHelpers.ClassParameter.from(com.maleicacid.tvinput.aribsi.AribService::class.java, snapshot.services.single()),
            )
        }
        drainRouteAudioNotifications(session)
    }

    // 旧Codecへの投入から新AudioTrackの選択確定までを同じ試行で確認する。
    @Suppress("LongMethod")
    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    @Test
    fun pidSwitchRetiresOldPcmBeforeChangingPresentation() {
        registerAacDecoder()
        val dual = aacBytes("fff84c000220045e5700c8000016400038")
        val stereo = aacBytes("fff84c8002000433b42064000190000e")
        Fixture(RuntimeEnvironment.getApplication()).use { fixture ->
            val initial =
                fixture.audioSelection().copy(
                    video = null,
                    audioDualMono = true,
                    dualMonoPresentation = PlaybackPipeline.DualMonoPresentation.SUB,
                )
            val channel = ReflectionHelpers.getField<TunerController.ResolvedChannel>(fixture.pipeline, "activeChannel")
            val start = fixture.pipeline.start(fixture.tuner, channel.copy(serviceType = 2), initial)
            assertTrue(start.startedAudio)
            val (codec, first) = fixture.queueAacPcm(dual, start.generation)
            val native = Shadow.extract<NativeCodec>(codec)
            val oldCallback = ReflectionHelpers.getField<MediaCodec.Callback>(codec, "mCallback")
            val sync = ReflectionHelpers.getField<MediaSync>(fixture.pipeline, "mediaSync")
            val track = ReflectionHelpers.getField<AudioTrack>(fixture.pipeline, "audioTrack")
            val oldModes = Shadow.extract<DualMonoAudioTrack>(track).modes
            assertEquals(listOf(AudioTrack.DUAL_MONO_MODE_RR), oldModes)
            assertEquals(0, first.releases)
            assertTrue(native.releasedIndexes.isEmpty())
            val oldOutputs = ReflectionHelpers.getField<Map<Int, Any>>(fixture.pipeline, "outstandingAudioOutputs")
            assertEquals(1, oldOutputs.size)

            val nextPid = TsPid(0x111)
            val initialStream = requireNotNull(initial.audio)
            val nextStream = initialStream.copy(elementaryPid = nextPid)
            val next = initial.copy(audio = nextStream, audioDualMono = false)
            val target = TunerSelectionPolicy.trackIdForAudio(nextStream)
            val sub = "${TunerSelectionPolicy.trackIdForAudio(initialStream)}:sub"
            val session = fixture.audioSession(initial, next, connectNotifications = true, serviceType = 2, generation = start.generation)
            val notices = observeRouteAudioNotifications(session, fixture.pipeline, sub)
            refreshAudioTracks(session)
            assertEquals("選択:$sub", notices.last())
            notices.clear()

            assertTrue(fixture.selectAudio(session, target))
            drainRouteAudioNotifications(session)
            assertTrue(fixture.pipeline.currentPlaybackGenerationForTest() > start.generation)
            assertEquals(listOf(AudioTrack.DUAL_MONO_MODE_RR), oldModes)
            assertEquals(listOf(0), native.releasedIndexes)
            assertEquals(1, native.decoderReleases)
            assertEquals(1, first.releases)
            assertTrue(oldOutputs.isEmpty())
            assertEquals(listOf("release"), Shadow.extract<PlaybackStartupCleanupTest.NativeMediaSync>(sync).events)
            assertEquals("選択:null", notices.last())
            assertTrue("選択:$target" !in notices)
            val publication = notices.indexOfLast { it.startsWith("一覧:") }
            assertTrue(publication >= 0 && target in notices[publication], notices.toString())
            oldCallback.onOutputBufferAvailable(codec, 1, MediaCodec.BufferInfo().apply { set(0, 16, 0L, 0) })
            fixture.drain()
            assertTrue(oldOutputs.isEmpty())
            assertEquals(listOf(0), native.releasedIndexes)

            fixture.feedAac(stereo)
            fixture.applyAacPcmFormat(48_000)
            drainRouteAudioNotifications(session)
            assertEquals("選択:$target", notices.last())
            assertTrue(notices.lastIndex > publication, notices.toString())
            assertTrue(ReflectionHelpers.getField<AudioTrack>(fixture.pipeline, "audioTrack") !== track)
            assertEquals(listOf(0), native.releasedIndexes)
        }
        verifyDualMonoPidRoundTrip(dual, acceptSecondMode = true)
        verifyDualMonoPidRoundTrip(dual, acceptSecondMode = false)
    }

    // 同じSessionで物理PIDの往復と論理選択の通知順を追い、出力が成立する前後を観測する。
    @Suppress("LongMethod")
    private fun verifyDualMonoPidRoundTrip(
        dual: ByteArray,
        acceptSecondMode: Boolean,
    ) {
        Fixture(RuntimeEnvironment.getApplication()).use { fixture ->
            val first = fixture.audioSelection().copy(video = null)
            val firstAudio = requireNotNull(first.audio)
            val secondAudio = firstAudio.copy(elementaryPid = TsPid(0x111))
            val second = first.copy(audio = secondAudio)
            val channel = ReflectionHelpers.getField<TunerController.ResolvedChannel>(fixture.pipeline, "activeChannel")
            val start = fixture.pipeline.start(fixture.tuner, channel.copy(serviceType = 2), first)
            assertTrue(start.startedAudio)
            val session = fixture.audioSession(first, second, connectNotifications = true, serviceType = 2, generation = start.generation)
            val a = TunerSelectionPolicy.trackIdForAudio(firstAudio)
            val b = TunerSelectionPolicy.trackIdForAudio(secondAudio)
            val notices = observeRouteAudioNotifications(session, fixture.pipeline, "$a:sub")

            fun assertPublication(
                ids: List<String>,
                selected: String?,
            ) {
                drainRouteAudioNotifications(session)
                val tracks = notices.indexOfLast { it.startsWith("一覧:") }
                val selection = notices.indexOfFirst { it.startsWith("選択:") }
                assertTrue(tracks >= 0 && selection > tracks, notices.toString())
                assertEquals("一覧:${ids.joinToString(",")}", notices[tracks])
                assertEquals(listOf("選択:$selected"), notices.filter { it.startsWith("選択:") })
                notices.clear()
            }

            fun selectPhysical(id: String): Long {
                val generation = fixture.pipeline.currentPlaybackGenerationForTest()
                assertTrue(fixture.selectAudio(session, id))
                assertPublication(listOf(a, b), null)
                assertNull(ReflectionHelpers.getField<AudioTrack?>(fixture.pipeline, "audioTrack"))
                return fixture.pipeline.currentPlaybackGenerationForTest().also { assertTrue(it > generation) }
            }

            fun track(): DualMonoAudioTrack = Shadow.extract(ReflectionHelpers.getField<AudioTrack>(fixture.pipeline, "audioTrack"))

            val aTracks = listOf("$a:main", "$a:sub", "$a:main_sub", b)
            fixture.queueAacPcm(dual, start.generation)
            assertPublication(aTracks, "$a:main")
            assertTrue(fixture.selectAudio(session, "$a:sub"))
            drainRouteAudioNotifications(session)
            assertEquals(listOf("選択:$a:sub"), notices)
            assertEquals(AudioTrack.DUAL_MONO_MODE_RR, track().modes.last())
            notices.clear()

            val bGeneration = selectPhysical(b)
            fixture.queueAacPcm(dual, bGeneration, acceptDualMono = acceptSecondMode)
            if (acceptSecondMode) {
                assertPublication(listOf(a, "$b:main", "$b:sub", "$b:main_sub"), "$b:main")
                val bTrack = track()
                assertEquals(AudioTrack.DUAL_MONO_MODE_LL, bTrack.modes.last())
                assertTrue(fixture.selectAudio(session, "$b:sub"))
                drainRouteAudioNotifications(session)
                assertEquals(listOf("選択:$b:sub"), notices)
                assertEquals(AudioTrack.DUAL_MONO_MODE_RR, bTrack.modes.last())
                notices.clear()
            } else {
                drainRouteAudioNotifications(session)
                assertEquals(listOf("選択:$b"), notices)
                assertFalse(track().accept)
                assertTrue(AudioTrack.DUAL_MONO_MODE_LL in track().modes)
                assertFalse(fixture.selectAudio(session, "$b:sub"))
                drainRouteAudioNotifications(session)
                assertEquals(listOf("選択:$b"), notices)
                return
            }

            val returnGeneration = selectPhysical(a)
            fixture.queueAacPcm(dual, returnGeneration)
            assertPublication(aTracks, "$a:main")
            assertEquals(AudioTrack.DUAL_MONO_MODE_LL, track().modes.last())
        }
    }

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    @Test
    fun failedSameModePidSwitchRetiresPcmWithoutClearingOldTrackMode() {
        for (stage in listOf("open", "configure", "start")) {
            verifySameModePidSwitchRetiresPcm(stage)
        }
    }

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    @Test
    fun sameModePidSwitchRetiresOldPcmBeforeCheckingNewLayout() {
        // 構成0の要素配置不一致と固定ステレオヘッダの不一致を検査する。
        verifySameModePidSwitchRetiresPcm(null)
        verifySameModePidSwitchRetiresPcm(null, headerMatchesPmtAsc = false)
    }

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    @Test
    fun pidSwitchRetiresDualLayoutPcmBeforeLaterEitEnablesPresentation() {
        registerAacDecoder()
        val dual = aacBytes("fff84c0002800459350000000010000020004ab8")
        Fixture(RuntimeEnvironment.getApplication()).use { fixture ->
            val selected = fixture.audioSelection()
            val oldStream = requireNotNull(selected.audio).copy(codecFacts = AribCodecFacts(audioConfigHex = "118004c80020001000"))
            val initial =
                selected.copy(
                    audio = oldStream,
                    video = null,
                    audioDualMono = false,
                    dualMonoPresentation = PlaybackPipeline.DualMonoPresentation.MAIN,
                )
            val nextPid = TsPid(0x111)
            val next = initial.copy(audio = oldStream.copy(elementaryPid = nextPid))
            val channel = ReflectionHelpers.getField<TunerController.ResolvedChannel>(fixture.pipeline, "activeChannel")
            val start = fixture.pipeline.start(fixture.tuner, channel.copy(serviceType = 2), initial)
            assertTrue(start.startedAudio)
            val (codec, sample) = fixture.queueAacPcm(dual, start.generation)
            val native = Shadow.extract<NativeCodec>(codec)
            val oldTrack = ReflectionHelpers.getField<AudioTrack>(fixture.pipeline, "audioTrack")
            val oldModes = Shadow.extract<DualMonoAudioTrack>(oldTrack).modes
            assertTrue(oldModes.isEmpty())
            assertTrue(native.releasedIndexes.isEmpty())
            assertEquals(1, ReflectionHelpers.getField<Map<Int, Any>>(fixture.pipeline, "outstandingAudioOutputs").size)

            val result = fixture.pipeline.switchAudio(fixture.tuner, next)
            assertTrue(result.switchedAudio)
            assertTrue(result.generation > start.generation)
            assertTrue(result.previousInputClosed)
            assertEquals(listOf(0), native.releasedIndexes)
            assertEquals(1, sample.releases)
            assertNull(ReflectionHelpers.getField<AudioTrack?>(fixture.pipeline, "audioTrack"))
            assertTrue(oldModes.isEmpty())
            assertNull(fixture.pipeline.audioPresentationOutput(next.serviceKey, listOfNotNull(next.audio)))
            assertTrue(oldModes.isEmpty())
        }
    }

    // 同じRRの予定でも、旧Trackの出力寿命と新PIDで確定する選択を同じ試行で確認する。
    @Suppress("LongMethod")
    private fun verifySameModePidSwitchRetiresPcm(
        failAt: String?,
        headerMatchesPmtAsc: Boolean = true,
    ) {
        registerAacDecoder()
        val dual = aacBytes("fff84c0002800459350000000010000020004ab8")
        Fixture(RuntimeEnvironment.getApplication()).use { fixture ->
            val selected = fixture.audioSelection()
            val initialStream = requireNotNull(selected.audio).copy(codecFacts = AribCodecFacts(audioConfigHex = "118004c80020001000"))
            val initial =
                selected.copy(
                    audio = initialStream,
                    video = null,
                    audioDualMono = true,
                    dualMonoPresentation = PlaybackPipeline.DualMonoPresentation.SUB,
                )
            val nextPid = TsPid(0x111)
            val nextStream = initialStream.copy(elementaryPid = nextPid)
            val next = initial.copy(audio = nextStream)
            val channel = ReflectionHelpers.getField<TunerController.ResolvedChannel>(fixture.pipeline, "activeChannel")
            val start = fixture.pipeline.start(fixture.tuner, channel.copy(serviceType = 2), initial)
            assertTrue(start.startedAudio)
            val (codec, sample) = fixture.queueAacPcm(dual, start.generation)
            val native = Shadow.extract<NativeCodec>(codec)
            val track = ReflectionHelpers.getField<AudioTrack>(fixture.pipeline, "audioTrack")
            val oldModes = Shadow.extract<DualMonoAudioTrack>(track).modes
            assertEquals(listOf(AudioTrack.DUAL_MONO_MODE_RR), oldModes)
            assertTrue(native.releasedIndexes.isEmpty())
            assertEquals(0, sample.releases)
            val oldOutputs = ReflectionHelpers.getField<Map<Int, Any>>(fixture.pipeline, "outstandingAudioOutputs")
            assertEquals(1, oldOutputs.size)

            val session = fixture.audioSession(initial, next, serviceType = 2, generation = start.generation)
            val sub = "${TunerSelectionPolicy.trackIdForAudio(initialStream)}:sub"
            val notices = observeRouteAudioNotifications(session, fixture.pipeline, sub)
            refreshAudioTracks(session)
            assertEquals("選択:$sub", notices.last())
            notices.clear()

            Shadow.extract<NativeTuner>(fixture.tuner).failNextOpenAt = failAt
            val result = fixture.pipeline.switchAudio(fixture.tuner, next, requirePresentation = true)
            assertEquals(failAt == null, result.switchedAudio)
            assertTrue(result.previousInputClosed)
            assertTrue(result.generation > start.generation)
            assertEquals("MEDIASYNC_GENERATION_RECREATED_FOR_AUDIO_SWITCH", result.diagnostics.last())
            assertEquals(listOf(AudioTrack.DUAL_MONO_MODE_RR), oldModes)
            assertEquals(listOf(0), native.releasedIndexes)
            assertEquals(1, native.decoderReleases)
            assertEquals(1, sample.releases)
            assertTrue(oldOutputs.isEmpty())
            assertNull(ReflectionHelpers.getField<AudioTrack?>(fixture.pipeline, "audioTrack"))

            refreshAudioTracks(session)
            assertEquals("選択:null", notices.last())
            val publication = notices.indexOfLast { it.startsWith("一覧:") }
            assertTrue(publication >= 0 && notices.lastIndex > publication, notices.toString())
            assertTrue(sub !in notices[publication], notices.toString())
            assertEquals(listOf("選択:null"), notices.filter { it.startsWith("選択:") })

            if (failAt == null) {
                val mismatch =
                    if (headerMatchesPmtAsc) {
                        aacBytes("fff84c0002e004fe7f20640001900002264000190000e0")
                    } else {
                        aacBytes("fff84c8002000433b42064000190000e")
                    }
                val observed = NativeAribSiParser.adtsPresentation(mismatch)
                assertEquals(false, observed.dualMono)
                fixture.feedAac(mismatch)
                if (headerMatchesPmtAsc) {
                    assertNotNull(observed.elementOrder)
                    fixture.applyAacPcmFormat(48_000)
                    val output =
                        assertNotNull(fixture.pipeline.audioPresentationOutput(next.serviceKey, listOfNotNull(next.audio)))
                    assertFalse(output.selectable)
                    assertNull(output.applied)
                    refreshAudioTracks(session)
                    assertEquals("選択:${TunerSelectionPolicy.trackIdForAudio(nextStream)}", notices.last())
                    assertTrue(notices.lastIndex > publication, notices.toString())
                    val newTrack = ReflectionHelpers.getField<AudioTrack>(fixture.pipeline, "audioTrack")
                    assertTrue(newTrack !== track)
                    assertTrue(Shadow.extract<DualMonoAudioTrack>(newTrack).modes.isEmpty())
                    assertTrue(fixture.unavailable.isEmpty())
                } else {
                    assertEquals(PlaybackPipeline.PlaybackUnavailableReason.UNSUPPORTED_AUDIO_STREAM, fixture.unavailable.single().reason)
                    assertNull(ReflectionHelpers.getField<AudioTrack?>(fixture.pipeline, "audioTrack"))
                    refreshAudioTracks(session)
                    assertEquals(listOf("選択:null"), notices.filter { it.startsWith("選択:") })
                }
                assertEquals(listOf(AudioTrack.DUAL_MONO_MODE_RR), oldModes)
                assertEquals(listOf(0), native.releasedIndexes)
            } else {
                val failure = fixture.unavailable.single()
                assertEquals(result.generation, failure.generation)
                assertEquals(PlaybackPipeline.PlaybackUnavailableReason.AUDIO_FILTER_NOT_STARTED, failure.reason)
            }
        }
    }

    @Suppress("LongMethod")
    @Test
    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    fun failedIsolatedAudioPidSwitchKeepsVideoFirstOutputPending() {
        registerAacDecoder()
        Fixture(RuntimeEnvironment.getApplication()).use { fixture ->
            val selected = fixture.audioSelection()
            val initialStream = requireNotNull(selected.audio).copy(codecFacts = AribCodecFacts(audioConfigHex = "118004c80020001000"))
            val initial =
                selected.copy(
                    audio = initialStream,
                    audioDualMono = true,
                    dualMonoPresentation = PlaybackPipeline.DualMonoPresentation.SUB,
                )
            val nextStream = initialStream.copy(elementaryPid = TsPid(0x111))
            val next = initial.copy(audio = nextStream)
            val channel = ReflectionHelpers.getField<TunerController.ResolvedChannel>(fixture.pipeline, "activeChannel")
            fixture.codecTexture = SurfaceTexture(0)
            fixture.codecSurface = Surface(fixture.codecTexture)
            fixture.pipeline.setSurface(fixture.codecSurface)
            val start = fixture.pipeline.start(fixture.tuner, channel, initial)
            assertTrue(start.startedAudio && start.firstFramePending)
            val sample = fixture.feedAac(aacBytes("fff84c0002800459350000000010000020004ab8"))
            val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
            val codec = ReflectionHelpers.getField<MediaCodec>(decoder, "codec")
            postCodecCallback(codec, 1, 0, null)
            assertTrue(Shadow.extract<NativeCodec>(codec).inputQueued.await(5, TimeUnit.SECONDS))
            fixture.drain()
            fixture.applyAacPcmFormat(48_000, acceptDualMono = true)
            val session = fixture.audioSession(initial, next, generation = start.generation)
            val sub = "${TunerSelectionPolicy.trackIdForAudio(initialStream)}:sub"
            val notices = observeRouteAudioNotifications(session, fixture.pipeline, sub)
            refreshAudioTracks(session)
            assertEquals("選択:$sub", notices.last())
            Shadow.extract<NativeTuner>(fixture.tuner).rejectNextAudioStart = true
            assertFalse(fixture.selectAudio(session, TunerSelectionPolicy.trackIdForAudio(nextStream)))
            drainRouteAudioNotifications(session)

            val waiting = ReflectionHelpers.getField<PlaybackStartState>(session, "playbackState")
            assertTrue(waiting is PlaybackStartState.WaitingFirstOutput, waiting.toString())
            assertTrue(waiting.pipelineGeneration > start.generation)
            assertNotNull(ReflectionHelpers.getField<Filter?>(fixture.pipeline, "videoFilter"))
            assertNull(ReflectionHelpers.getField<Filter?>(fixture.pipeline, "audioFilter"))
            assertEquals(1, Shadow.extract<NativeCodec>(codec).decoderReleases)
            assertEquals(1, sample.releases)
            assertEquals("選択:null", notices.last())
            ReflectionHelpers.callInstanceMethod<Unit>(
                session,
                "handleFirstFrameAvailable",
                ReflectionHelpers.ClassParameter.from(Long::class.javaPrimitiveType, waiting.pipelineGeneration),
            )
            assertTrue(ReflectionHelpers.getField<PlaybackStartState>(session, "playbackState") is PlaybackStartState.Started)
        }
    }

    @Test
    fun rejectedModeClearStopsOnceDuringAudioPidSwitch() {
        for (stage in listOf(null, "start")) {
            Fixture().use { fixture ->
                fixture.decoder(audio = true, stopOnFailure = true)
                val oldFilter = fixture.avFilter(true)
                val selection = fixture.audioSelection()
                val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "audioDecoder")
                val track = newStereoTrack()
                ReflectionHelpers.setField(fixture.pipeline, "audioTrack", track)
                ReflectionHelpers.setField(decoder, "appliedPresentation", PlaybackPipeline.DualMonoPresentation.SUB)
                val nativeTrack = Shadow.extract<DualMonoAudioTrack>(track)
                nativeTrack.accept = false

                val next = selection.copy(audio = selection.audio!!.copy(elementaryPid = TsPid(0x111)))
                Shadow.extract<NativeTuner>(fixture.tuner).failNextOpenAt = stage
                val result = fixture.pipeline.switchAudio(fixture.tuner, next)

                assertFalse(result.switchedAudio)
                val diagnostic = if (stage == null) "AUDIO_PID_MODE_FAILED" else "AUDIO_PID_SWITCH_FAILED:"
                assertTrue(result.diagnostics.single().startsWith(diagnostic))
                assertTrue(result.previousInputClosed)
                assertEquals(listOf(AudioTrack.DUAL_MONO_MODE_OFF), nativeTrack.modes)
                assertEquals(1, fixture.unavailable.size)
                assertEquals(7L, fixture.unavailable.single().generation)
                assertEquals(8L, fixture.pipeline.currentPlaybackGenerationForTest())
                assertNull(ReflectionHelpers.getField<Filter?>(fixture.pipeline, "audioFilter"))
                assertEquals(1, Shadow.extract<NativeFilter>(oldFilter).closes)
            }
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
                val track = newStereoTrack()
                ReflectionHelpers.setField(fixture.pipeline, "audioTrack", track)
                ReflectionHelpers.setField(decoder, "appliedPresentation", PlaybackPipeline.DualMonoPresentation.SUB)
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
                val notifications = observeRouteAudioNotifications(session, fixture.pipeline, "$oldTrack:sub")
                ReflectionHelpers.setField(session, "notifiedAudioTrackId", "$oldTrack:sub")
                assertFalse(fixture.selectAudio(session, newTrack), stage)
                Shadows.shadowOf(Looper.getMainLooper()).idle()
                assertEquals(listOf(AudioTrack.DUAL_MONO_MODE_OFF), Shadow.extract<DualMonoAudioTrack>(track).modes, stage)
                assertTrue(notifications.contains("選択:null"), stage)
                assertNull(ReflectionHelpers.getField<String?>(session, "preferredAudioTrackId"), stage)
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
                // 旧IDは失効済み。明示的に再選択したときだけ実Filterを再取得する。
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

    @Test
    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    fun audioRestartInvalidatesTheOldInputOnlyAfterAcceptingTheRestart() {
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
            assertFalse(result.previousInputClosed)
            assertEquals(-1L, result.generation)
            assertEquals(7L, fixture.pipeline.currentPlaybackGenerationForTest())
            assertEquals(selection, ReflectionHelpers.getField<Any>(fixture.pipeline, "activeSelection"))
            assertEquals(0, Shadow.extract<NativeFilter>(video).closes)
            assertEquals(0, Shadow.extract<NativeFilter>(audio).closes)
            assertTrue(fixture.unavailable.isEmpty())

            val session = fixture.audioSession(selection, next)
            fixture.codecTexture = SurfaceTexture(0)
            fixture.codecSurface = Surface(fixture.codecTexture)
            fixture.pipeline.setSurface(fixture.codecSurface)
            fixture.drain()
            val nativeTuner = Shadow.extract<NativeTuner>(fixture.tuner)
            nativeTuner.rejectNextAudioStart = true
            assertFalse(fixture.selectAudio(session, TunerSelectionPolicy.trackIdForAudio(nextAudio)))
            assertFalse(nativeTuner.rejectNextAudioStart)
            assertNull(ReflectionHelpers.getField<String?>(session, "preferredAudioTrackId"))
            assertNull(ReflectionHelpers.getField<Filter?>(fixture.pipeline, "audioFilter"))
            assertEquals(1, Shadow.extract<NativeFilter>(audio).closes)
            assertTrue(fixture.pipeline.currentPlaybackGenerationForTest() > 7L)
        }
    }

    @Test
    fun videoNativeInputWaitDoesNotBlockPlaybackControl() {
        Fixture().use { fixture ->
            fixture.decoder()
            val codec = fixture.attachCodec()
            fixture.withVideoInputWaiting(codec) {
                val completed = CountDownLatch(1)
                fixture.executor.executeControl { completed.countDown() }
                assertTrue(completed.await(2, TimeUnit.SECONDS), "映像native入力の待機中も制御処理が進むこと")
                val detail = fixture.executor.callControl(5_000L) { pendingInputDiagnostic(fixture) }
                assertTrue(detail.contains("submittingSamples=1"))
                assertTrue(detail.contains("submissionDone=false"))
                assertTrue(detail.contains("sampleLimitExceeded=true"))
                assertTrue(detail.contains("byteLimitExceeded=false"))
                assertTrue(detail.contains("generation=7"))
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
                // 映像出力と入力は同じnative workerを使う。2回目の描画が並んでから入力を投入する。
                deliver(fixture.avFilter(false), sample)
                postCodecCallback(codec, 1, 0, null)
                awaitHandler(callbackHandler)
                val inputSubmitted = CountDownLatch(1)
                fixture.executor.executeData { inputSubmitted.countDown() }
                assertTrue(inputSubmitted.await(5, TimeUnit.SECONDS))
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
            val sample = mappedMediaEvent()
            val nativeEvent = Shadow.extract<NativeMediaEvent>(sample)
            val entered = CountDownLatch(1)
            val resume = nativeSync.workerGate
            Shadow.extract<NativeCodec>(codec).onInputQueue = {
                entered.countDown()
                check(resume.await(15, TimeUnit.SECONDS))
                assertEquals(0, nativeEvent.releases)
                assertFalse("release" in nativeSync.events)
                assertTrue(nativeSync.playing)
            }
            try {
                if (!nativeStarted) {
                    ReflectionHelpers.getField<android.os.Handler>(fixture.pipeline, "videoRenderHandler").post {
                        entered.countDown()
                        check(resume.await(15, TimeUnit.SECONDS))
                    }
                    assertTrue(entered.await(5, TimeUnit.SECONDS))
                }
                deliver(fixture.avFilter(false), sample)
                postCodecCallback(codec, 1, 0, null)
                val callbackDelivered = CountDownLatch(1)
                ReflectionHelpers
                    .getField<android.os.Handler>(fixture.pipeline, "codecCallbackHandler")
                    .post { callbackDelivered.countDown() }
                assertTrue(callbackDelivered.await(5, TimeUnit.SECONDS))
                val inputDelivered = CountDownLatch(1)
                fixture.executor.executeData { inputDelivered.countDown() }
                assertTrue(inputDelivered.await(5, TimeUnit.SECONDS))
                fixture.executor.callControl(5_000L) {
                    val decoder = ReflectionHelpers.getField<Any>(fixture.pipeline, "videoDecoder")
                    assertTrue(ReflectionHelpers.getField<Any?>(decoder, "inputSubmission") != null)
                }
                if (nativeStarted) assertTrue(entered.await(5, TimeUnit.SECONDS))
                fixture.executor.callControl(10_000L) { fixture.pipeline.stop() }
                assertEquals(1, nativeEvent.releases)
                assertTrue("release" in nativeSync.events)
                assertEquals(if (nativeStarted) 0L else 1L, Shadow.extract<NativeCodec>(codec).inputQueued.count)
            } finally {
                resume.countDown()
            }
        }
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
                for (handler in listOf("videoRenderHandler", "codecCallbackHandler")) {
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
        val submission = ReflectionHelpers.getField<Any>(decoder, "inputSubmission")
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

    private fun Fixture.withVideoInputWaiting(
        codec: MediaCodec,
        action: () -> Unit,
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
            action()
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

    @Suppress("LongMethod")
    private fun Fixture.attachCodec(
        audio: Boolean = false,
        videoKind: PlaybackPipeline.VideoCodecKind = PlaybackPipeline.VideoCodecKind.AVC,
        dualAac: Boolean = false,
    ): MediaCodec {
        val codecName =
            when {
                dualAac -> "c2.android.aac.decoder"
                audio -> "maleicacid.test.mpeg.decoder"
                else -> "maleicacid.test.${videoKind.name.lowercase()}.decoder"
            }
        val audioMime = if (dualAac) MediaFormat.MIMETYPE_AUDIO_AAC else MediaFormat.MIMETYPE_AUDIO_MPEG
        registerTestDecoder(codecName, audio, videoKind, audioMime)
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
                .getDeclaredMethod("createBlockModelDecoder", MediaFormat::class.java, Pair::class.java, Function0::class.java)
                .apply { isAccessible = true }
        val format =
            if (audio) {
                MediaFormat.createAudioFormat(audioMime, 44_100, 2)
            } else {
                MediaFormat.createVideoFormat(videoKind.mime, 32, 32)
            }
        if (dualAac) {
            val asc =
                checkNotNull(
                    NativeAribSiParser.probeAacConfiguration(
                        byteArrayOf(-1, -8, 76, 0, 2, 32, 4, 94, 87, 0, -56, 0, 0, 22, 64, 0, 56),
                        null,
                        inferMissingPceLayout = true,
                    ),
                )
            ReflectionHelpers.setField(decoder, "configuredAacConfiguration", asc)
            format.setByteBuffer("csd-0", ByteBuffer.wrap(asc.audioSpecificConfig))
        }
        val codec = method.invoke(decoder, format, null, null) as MediaCodec
        Shadow.extract<NativeCodec>(codec).registeredName = codecName
        ReflectionHelpers.setField(decoder, "codec", codec)
        return codec
    }

    private fun registerTestDecoder(
        codecName: String,
        audio: Boolean,
        videoKind: PlaybackPipeline.VideoCodecKind,
        audioMime: String = MediaFormat.MIMETYPE_AUDIO_MPEG,
        hevcProfile: Int = MediaCodecInfo.CodecProfileLevel.HEVCProfileMain,
    ) {
        val caps =
            if (audio) {
                MediaFormat.createAudioFormat(audioMime, 44_100, 2)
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

    private inner class Fixture(
        context: Context? = null,
    ) : AutoCloseable {
        val pipeline = PlaybackPipeline("admission-test", null, sessionContext = context)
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
            connectNotifications: Boolean = false,
            serviceType: Int = 1,
            generation: Long = 7L,
        ): MaleicacidLiveSession {
            val context = RuntimeEnvironment.getApplication()
            val session = MaleicacidLiveSession(context, context, "admission-test", "audio-switch-fixture")
            audioSessions += session
            val controller = ReflectionHelpers.getField<TunerController>(session, "tunerController")
            val originalPipeline = ReflectionHelpers.getField<PlaybackPipeline>(controller, "playbackPipeline")
            if (connectNotifications) {
                pipeline.setOnAudioPresentationChanged(
                    ReflectionHelpers.getField(originalPipeline, "onAudioPresentationChanged"),
                )
                pipeline.setOnPlaybackGenerationRestartedCallback(
                    ReflectionHelpers.getField(originalPipeline, "onPlaybackGenerationRestarted"),
                )
            }
            originalPipeline.close()
            ReflectionHelpers.setField(controller, "currentTune", ReflectionHelpers.getField<Any>(pipeline, "activeChannel"))
            ReflectionHelpers.setField(controller, "tuner", tuner)
            ReflectionHelpers.setField(controller, "playbackPipeline", pipeline)
            ReflectionHelpers.setField(session, "tunerController", controller)
            ReflectionHelpers.setField(session, "currentService", selection.serviceKey)
            ReflectionHelpers.setField(session, "publishedTracks", emptySet<TvTrackInfo>())
            ReflectionHelpers.setField(session, "latestVideoMetadataByProgramKey", linkedMapOf<String, PlaybackPipeline.VideoFormatInfo>())
            ReflectionHelpers.setField(session, "dualMonoPresentation", PlaybackPipeline.DualMonoPresentation.MAIN)
            ReflectionHelpers.setField(session, "preferredAudioTrackId", TunerSelectionPolicy.trackIdForAudio(selection.audio!!))
            val service =
                com.maleicacid.tvinput.aribsi.AribService(
                    selection.serviceKey,
                    "test",
                    serviceType = serviceType,
                    pcrPid = selection.pcrPid,
                    streams = listOfNotNull(selection.video, selection.audio, next.audio),
                )
            val facts = mapOf(service.serviceKey to registrationFacts(service))
            val programs =
                com.maleicacid.tvinput.aribsi.ProgramPublishSnapshot(
                    discoveryProfile = 0,
                    ingestSequence = 0L,
                    events = emptyList(),
                    updateWindows = emptyList(),
                    semanticFactsByServiceKey = facts,
                    descriptorDiagnostics = emptyList(),
                    parserDiagnostics = emptyList(),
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
                    facts,
                    emptyList(),
                    emptyList(),
                ),
            )
            val request = PlaybackStartRequest(selection, requiresCas = false, casLinkageReady = false)
            ReflectionHelpers.setField(session, "playbackState", PlaybackStartState.Started(request, generation))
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
            aac: Boolean = false,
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
                        invoke("failPlayback", 7L, reason, detail)
                    }
                }
            }
            val decoder =
                if (audio) {
                    val kind =
                        Class
                            .forName("com.maleicacid.tvinput.tis.PlaybackPipeline\$AudioCodecKind")
                            .enumConstants
                            .single { it.toString() == if (aac) "AAC_ADTS" else "MPEG1" }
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
                        decoder != null && ReflectionHelpers.getField<Any?>(decoder, "inputSubmission") != null
                    }
                if (!inputPending) return
                val nativeDone = CountDownLatch(1)
                ReflectionHelpers
                    .getField<android.os.Handler>(pipeline, "videoRenderHandler")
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
                    Shadow.extract<NativeLinearBlock>(block).data = if (offset == 0) bytes else ByteArray(offset) + bytes
                }
        }

    private fun mediaEvent(
        length: Long,
        pts90k: Long = 0L,
        offset: Long = 0L,
    ): MediaEvent =
        MediaEvent::class.java.declaredConstructors
            .single { it.parameterCount == 15 }
            .apply { isAccessible = true }
            .newInstance(
                0,
                pts90k != 0L,
                pts90k,
                false,
                0L,
                length,
                offset,
                null,
                false,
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

    @Implements(NativeAribSiParser.Companion::class, isInAndroidSdk = false)
    class AacProbeBoundary {
        @RealObject private lateinit var parser: NativeAribSiParser.Companion

        @Implementation
        fun nativeSameAacDecoderConfiguration(
            first: ByteArray,
            second: ByteArray,
            inBandPce: Boolean,
        ): Boolean {
            if (failMixdownComparisons.getAndUpdate { (it - 1).coerceAtLeast(0) } > 0) {
                throw NativeSiException("JNI_INPUT", "AAC係数照合の障害注入")
            }
            return Shadow.directlyOn(
                parser,
                NativeAribSiParser.Companion::class.java,
                "nativeSameAacDecoderConfiguration",
                ReflectionHelpers.ClassParameter.from(ByteArray::class.java, first),
                ReflectionHelpers.ClassParameter.from(ByteArray::class.java, second),
                ReflectionHelpers.ClassParameter.from(Boolean::class.javaPrimitiveType, inBandPce),
            )
        }

        @Implementation
        fun nativeProbeAacConfiguration(
            adts: ByteArray,
            asc: ByteArray?,
            inferMissingPceLayout: Boolean,
            requireVerifiedPce: Boolean,
        ): AacConfigurationProbeDto {
            failAacConfiguration(asc, inferMissingPceLayout, requireVerifiedPce)
            return Shadow.directlyOn(
                parser,
                NativeAribSiParser.Companion::class.java,
                "nativeProbeAacConfiguration",
                ReflectionHelpers.ClassParameter.from(ByteArray::class.java, adts),
                ReflectionHelpers.ClassParameter.from(ByteArray::class.java, asc),
                ReflectionHelpers.ClassParameter.from(Boolean::class.javaPrimitiveType, inferMissingPceLayout),
                ReflectionHelpers.ClassParameter.from(Boolean::class.javaPrimitiveType, requireVerifiedPce),
            )
        }

        @Implementation
        @Suppress("LongParameterList")
        fun nativeConfigurationFromAacObservation(
            asc: ByteArray?,
            mpegId: Int,
            profile: Int,
            samplingFrequencyIndex: Int,
            channelConfiguration: Int,
            elementOrder: Int,
        ): AacConfigurationProbeDto {
            failAacConfiguration(asc, inferMissingPceLayout = true, requireVerifiedPce = false)
            return Shadow.directlyOn(
                parser,
                NativeAribSiParser.Companion::class.java,
                "nativeConfigurationFromAacObservation",
                ReflectionHelpers.ClassParameter.from(ByteArray::class.java, asc),
                ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, mpegId),
                ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, profile),
                ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, samplingFrequencyIndex),
                ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, channelConfiguration),
                ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, elementOrder),
            )
        }

        private fun failAacConfiguration(
            asc: ByteArray?,
            inferMissingPceLayout: Boolean,
            requireVerifiedPce: Boolean,
        ) {
            val failure =
                when {
                    requireVerifiedPce && failNextRecovery.getAndSet(false) -> "構成回復の障害注入"
                    asc != null && failNextSignaledConfiguration.getAndSet(false) -> "明示ASC照合の障害注入"
                    inferMissingPceLayout && failNextInferredConfiguration.getAndSet(false) -> "新ASC合成の障害注入"
                    else -> null
                }
            if (failure != null) throw NativeSiException("JNI_INPUT", failure)
        }

        @Implementation
        fun probeDualMono(frame: ByteArray): AacFramePresentationDto? {
            presentationProbes.incrementAndGet()
            if (failNext.getAndSet(false) || missingPresentationFor?.contentEquals(frame) == true) return null
            return Shadow.directlyOn(
                parser,
                NativeAribSiParser.Companion::class.java,
                "probeDualMono",
                ReflectionHelpers.ClassParameter.from(ByteArray::class.java, frame),
            )
        }

        @Implementation
        @Suppress("LongParameterList")
        fun nativeKeepsFixedAdts(
            prefix: Long,
            protectedPayloadStart: Int,
            frameLength: Int,
            mpegId: Int,
            profile: Int,
            samplingFrequencyIndex: Int,
            channelConfiguration: Int,
        ): Boolean {
            confirmedAdtsChecks.incrementAndGet()
            return Shadow.directlyOn(
                parser,
                NativeAribSiParser.Companion::class.java,
                "nativeKeepsFixedAdts",
                ReflectionHelpers.ClassParameter.from(Long::class.javaPrimitiveType, prefix),
                ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, protectedPayloadStart),
                ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, frameLength),
                ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, mpegId),
                ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, profile),
                ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, samplingFrequencyIndex),
                ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, channelConfiguration),
            )
        }

        @Implementation
        fun nativeMatchesInheritedAacConfiguration(
            frame: ByteArray,
            asc: ByteArray,
            headerOnly: Boolean,
        ): AacConfigurationMatchDto {
            if (inheritedMatchTarget?.contentEquals(frame) == true) inheritedMatchTargetCalls.incrementAndGet()
            if (failNextInheritedMatch.getAndSet(false)) throw NativeSiException("JNI_INPUT", "引継ぎASC照合の障害注入")
            return Shadow.directlyOn(
                parser,
                NativeAribSiParser.Companion::class.java,
                "nativeMatchesInheritedAacConfiguration",
                ReflectionHelpers.ClassParameter.from(ByteArray::class.java, frame),
                ReflectionHelpers.ClassParameter.from(ByteArray::class.java, asc),
                ReflectionHelpers.ClassParameter.from(Boolean::class.javaPrimitiveType, headerOnly),
            )
        }

        @Implementation
        fun nativeMatchesObservedAacConfiguration(
            samplingFrequencyIndex: Int,
            channelConfiguration: Int,
            elementOrder: Int,
            asc: ByteArray,
        ): AacConfigurationMatchDto {
            observedMatches.incrementAndGet()
            if (failNextObservedMatch.getAndSet(false)) throw NativeSiException("JNI_INPUT", "保留AAC照合の障害注入")
            return Shadow.directlyOn(
                parser,
                NativeAribSiParser.Companion::class.java,
                "nativeMatchesObservedAacConfiguration",
                ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, samplingFrequencyIndex),
                ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, channelConfiguration),
                ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, elementOrder),
                ReflectionHelpers.ClassParameter.from(ByteArray::class.java, asc),
            )
        }

        @Implementation
        fun configuredFrontPair(asc: ByteArray): AacFrontPairDto? {
            if (failNextConfiguredFrontPair.getAndSet(false)) throw NativeSiException("JNI_INPUT", "前方SCE照合の障害注入")
            return Shadow.directlyOn(
                parser,
                NativeAribSiParser.Companion::class.java,
                "configuredFrontPair",
                ReflectionHelpers.ClassParameter.from(ByteArray::class.java, asc),
            )
        }

        companion object {
            val failMixdownComparisons = AtomicInteger()
            val failNext = AtomicBoolean()
            val failNextRecovery = AtomicBoolean()

            @Volatile var missingPresentationFor: ByteArray? = null
            val presentationProbes = AtomicInteger()
            val observedMatches = AtomicInteger()
            val confirmedAdtsChecks = AtomicInteger()
            val failNextInferredConfiguration = AtomicBoolean()
            val failNextSignaledConfiguration = AtomicBoolean()
            val failNextInheritedMatch = AtomicBoolean()

            @Volatile var inheritedMatchTarget: ByteArray? = null
            val inheritedMatchTargetCalls = AtomicInteger()
            val failNextObservedMatch = AtomicBoolean()
            val failNextConfiguredFrontPair = AtomicBoolean()
        }
    }

    @Implements(Tuner::class)
    class NativeTuner {
        @RealObject private lateinit var actual: Tuner

        var failNextOpenAt: String? = null
        var duringPesOpen: ((Filter) -> Unit)? = null
        var rejectNextAudioStart = false

        @Implementation(methodName = "__constructor__")
        @Suppress("UNUSED_PARAMETER")
        private fun construct(
            context: Context,
            sessionId: String?,
            useCase: Int,
        ) {
            // Framework側のJava callback lockはShadow constructorで初期化されない。
            ReflectionHelpers.setField(actual, "mOnTuneEventLock", Any())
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
            if (rejectNextAudioStart && subtype == Filter.SUBTYPE_AUDIO) {
                rejectNextAudioStart = false
                native.startResult = Tuner.RESULT_UNKNOWN_ERROR
            }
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
        var registeredName = ""

        @Implementation
        fun getCanonicalName(): String = registeredName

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
        var maps = 0
            private set
        var data: ByteArray = byteArrayOf(0)
        var mapFailure: RuntimeException? = null

        @Implementation
        fun map(): ByteBuffer {
            maps++
            mapFailure?.let { throw it }
            return ByteBuffer.wrap(data)
        }

        @Implementation
        fun recycle() {
            recycles++
        }
    }
}
