package com.maleicacid.tvinput.tis

import android.graphics.SurfaceTexture
import android.media.MediaCodec
import android.media.MediaSync
import android.media.PlaybackParams
import android.os.Handler
import android.os.HandlerThread
import android.util.Log
import android.view.Surface
import com.maleicacid.tvinput.aribsi.AribCodecFacts
import com.maleicacid.tvinput.common.LogTags
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.Implementation
import org.robolectric.annotation.Implements
import org.robolectric.shadow.api.Shadow
import org.robolectric.shadows.ShadowLog
import org.robolectric.shadows.ShadowMediaCodec
import org.robolectric.util.ReflectionHelpers
import java.util.Collections
import java.util.IdentityHashMap
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicReference
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertFalse
import kotlin.test.assertTrue

@RunWith(RobolectricTestRunner::class)
@Config(
    sdk = [35],
    shadows = [PlaybackMediaSyncReleaseTest.NativeMediaSync::class, PlaybackMediaSyncReleaseTest.NativeCodec::class],
)
class PlaybackMediaSyncReleaseTest {
    private val sessionId = "mediasync-release-test"

    @Before
    fun reset() {
        ShadowLog.clear()
        NativeMediaSync.owners.clear()
        NativeCodec.sync = null
    }

    @Test
    fun stoppedMediaSyncDisconnectsBeforeReleaseAndSurfaceCanBeReused() {
        withAttachedSync { pipeline, native, surface ->
            pipeline.stop()
            assertEquals(listOf("connect", "flush", "disconnect", "release"), native.events)
            assertFalse(NativeMediaSync.owners.containsKey(surface))

            val nextSync = MediaSync()
            nextSync.setSurface(surface)
            assertTrue(NativeMediaSync.owners.containsKey(surface))
            nextSync.setSurface(null)
            nextSync.release()
        }
    }

    @Test
    fun failedSurfaceDisconnectRetainsReleaseObligationUntilRetry() {
        withAttachedSync { pipeline, native, surface ->
            native.failNextDisconnect = true
            native.failNextRelease = true
            assertFailsWith<IllegalStateException> { pipeline.stop() }
            assertEquals(listOf("connect", "flush"), native.events)
            assertTrue(NativeMediaSync.owners.containsKey(surface))
            assertTrue(ReflectionHelpers.getField<ResourceCleanup>(pipeline, "resourceCleanup").hasPending)

            val attemptedSync = MediaSync()
            assertFailsWith<IllegalArgumentException> { attemptedSync.setSurface(surface) }
            attemptedSync.release()

            pipeline.stop()
            assertEquals(listOf("connect", "flush", "disconnect", "release"), native.events)
            assertFalse(NativeMediaSync.owners.containsKey(surface))
            assertFalse(ReflectionHelpers.getField<ResourceCleanup>(pipeline, "resourceCleanup").hasPending)
        }
    }

    @Test
    fun mediaSyncIsReleasedBeforeDecoderStop() {
        withAttachedSync { pipeline, native, surface ->
            attachVideoDecoder(pipeline, native, surface)
            pipeline.stop()
            val expected = listOf("connect", "flush", "disconnect", "release", "codec-stop", "codec-release")
            assertEquals(expected, native.events)
            assertFalse(NativeMediaSync.owners.containsKey(surface))
        }
    }

    @Test
    fun flushFailureStillReleasesSyncBeforeReturningDecoderResources() {
        withAttachedSync { pipeline, native, surface ->
            attachVideoDecoder(pipeline, native, surface)
            native.failNextFlush = true
            pipeline.stop()
            assertEquals(listOf("connect", "disconnect", "release", "codec-stop", "codec-release"), native.events)
            assertFalse(NativeMediaSync.owners.containsKey(surface))
            assertFalse(ReflectionHelpers.getField<ResourceCleanup>(pipeline, "resourceCleanup").hasPending)
        }
    }

    @Test
    fun failedFlushAndReleaseKeepDecoderUntilRetrySucceeds() {
        withAttachedSync { pipeline, native, surface ->
            val decoder = attachVideoDecoder(pipeline, native, surface)
            repeat(2) {
                native.failNextFlush = true
                native.failNextRelease = true
                assertFailsWith<IllegalStateException> { pipeline.stop() }
                assertFalse("codec-stop" in native.events)
                assertFalse("codec-release" in native.events)
                assertTrue(decoder === ReflectionHelpers.getField<Any>(pipeline, "videoDecoder"))
            }
            pipeline.stop()
            assertEquals(1, native.events.count { it == "codec-release" })
            assertTrue(native.events.indexOf("release") < native.events.indexOf("codec-stop"))
            assertFalse(ReflectionHelpers.getField<ResourceCleanup>(pipeline, "resourceCleanup").hasPending)
        }
    }

    @Test
    fun casPendingStopDoesNotAdvanceGenerationWhenPlaybackAlreadyStopped() {
        withAttachedSync { pipeline, native, _ ->
            val before = pipeline.currentPlaybackGenerationForTest()
            assertTrue(pipeline.stopIfActive())
            val after = pipeline.currentPlaybackGenerationForTest()
            assertTrue(after > before)
            assertFalse(pipeline.stopIfActive())
            assertEquals(after, pipeline.currentPlaybackGenerationForTest())
            assertEquals(1, native.events.count { it == "flush" })
        }
    }

    @Test
    fun queuedAudioRunsBeforeNewPlaybackCallbacksWhileLifecycleKeepsPriority() {
        withAttachedSync { pipeline, _, _ ->
            val executor = ReflectionHelpers.getField<LifecycleSerialExecutor>(pipeline, "executor")
            val entered = CountDownLatch(1)
            val unblock = CountDownLatch(1)
            val finished = CountDownLatch(2)
            val order = Collections.synchronizedList(mutableListOf<String>())

            fun submitPlaybackCallback(action: () -> Unit) {
                ReflectionHelpers.callInstanceMethod<Unit>(
                    pipeline,
                    "enqueuePlaybackAction",
                    ReflectionHelpers.ClassParameter.from(Function0::class.java, action),
                )
            }

            try {
                executor.executeControl {
                    entered.countDown()
                    check(unblock.await(5, TimeUnit.SECONDS))
                }
                assertTrue(entered.await(5, TimeUnit.SECONDS))
                executor.executeCallback(isReleased = { false }, onFailure = { throw it }) {
                    order += "audio"
                    finished.countDown()
                }
                submitPlaybackCallback {
                    order += "playback-1"
                    submitPlaybackCallback {
                        order += "playback-2"
                        finished.countDown()
                    }
                }
                executor.executeControl { order += "stop" }
                executor.executeCleanupControl { order += "release" }
                unblock.countDown()
                assertTrue(finished.await(5, TimeUnit.SECONDS))
                assertEquals(listOf("release", "stop", "audio", "playback-1", "playback-2"), order)
            } finally {
                unblock.countDown()
            }
        }
    }

    @Test
    fun pausedVideoOutputDoesNotBlockStop() {
        withAttachedSync { pipeline, native, surface ->
            val decoder = attachVideoDecoder(pipeline, native, surface)
            val executor = ReflectionHelpers.getField<LifecycleSerialExecutor>(pipeline, "executor")
            executor.executeControl { videoOutput(decoder) }
            try {
                // 停止自身がflushへ到達できることを検査する。模擬native境界はpause中なら待機する。
                executor.callControl(1_000L) { pipeline.stop() }
                assertEquals(1L, native.renderEntered.count)
                assertTrue("codec-release" in native.events)
            } finally {
                native.resumeRender.countDown()
            }
        }
    }

    @Test
    fun activeVideoRenderWaitDoesNotOccupyPlaybackControlOwner() {
        ShadowLog.setLoggable(LogTags.TIS, Log.DEBUG)
        withAttachedSync { pipeline, native, surface ->
            val decoder = attachVideoDecoder(pipeline, native, surface)
            val executor = ReflectionHelpers.getField<LifecycleSerialExecutor>(pipeline, "executor")
            ReflectionHelpers.setField(pipeline, "mediaSyncStarted", true)
            native.playing = true
            native.blockActiveRender = true
            executor.executeControl { videoOutput(decoder) }
            assertTrue(native.renderEntered.await(2, TimeUnit.SECONDS))
            try {
                // releaseOutputBufferのnative待機と同時でも、単一playback ownerはcontrolを進める。
                assertEquals(1L, executor.callControl(1_000L) { pipeline.currentPlaybackGenerationForTest() })
                assertEquals(1L, native.resumeRender.count)
                val summary =
                    executor.callControl(1_000L) {
                        ReflectionHelpers.callInstanceMethod<String>(pipeline, "decoderFlowSummary")
                    }
                assertTrue(summary.contains("mediaSyncStarted=true"))
                assertTrue(summary.contains("renderSubmissions=1"))
                assertTrue(summary.contains("nativeRenderPending=1"))
                assertTrue(summary.contains("firstRenderStage=WORKER_RUNNING"))
                assertTrue(summary.contains("pendingVideoOutputs=0"))
                assertVideoReturns()
            } finally {
                native.resumeRender.countDown()
            }
            drainVideoReturns(pipeline, executor)
            assertVideoReturns(0)
        }
    }

    @Test
    fun activeVideoRenderWaitCanBeWokenBeforeStopReachesOwner() {
        ShadowLog.setLoggable(LogTags.TIS, Log.DEBUG)
        withAttachedSync { pipeline, native, surface ->
            val decoder = attachVideoDecoder(pipeline, native, surface)
            val executor = ReflectionHelpers.getField<LifecycleSerialExecutor>(pipeline, "executor")
            ReflectionHelpers.setField(pipeline, "mediaSyncStarted", true)
            native.playing = true
            native.blockActiveRender = true
            executor.executeControl { videoOutput(decoder) }
            assertTrue(native.renderEntered.await(2, TimeUnit.SECONDS))
            try {
                pipeline.stop()
                assertEquals(0L, native.resumeRender.count)
                assertTrue(native.events.indexOf("render") < native.events.indexOf("codec-stop"))
                assertTrue(native.events.indexOf("release") < native.events.indexOf("codec-stop"))
                assertVideoReturns(0)
                drainVideoReturns(pipeline, executor)
                assertVideoReturns(0)
            } finally {
                native.resumeRender.countDown()
            }
        }
    }

    @Test
    fun activeVideoRenderWaitCanBeWokenBeforeReleaseReachesOwner() {
        ShadowLog.setLoggable(LogTags.TIS, Log.DEBUG)
        withAttachedSync { pipeline, native, surface ->
            val decoder = attachVideoDecoder(pipeline, native, surface)
            val executor = ReflectionHelpers.getField<LifecycleSerialExecutor>(pipeline, "executor")
            ReflectionHelpers.setField(pipeline, "mediaSyncStarted", true)
            native.playing = true
            native.blockActiveRender = true
            executor.executeControl { videoOutput(decoder) }
            assertTrue(native.renderEntered.await(2, TimeUnit.SECONDS))
            try {
                pipeline.release()
                assertEquals(0L, native.resumeRender.count)
                assertTrue(native.events.indexOf("release") < native.events.indexOf("codec-stop"))
                assertVideoReturns(0)
                for (field in listOf("videoInputThread", "videoRenderThread")) {
                    val worker = ReflectionHelpers.getField<HandlerThread>(pipeline, field)
                    worker.join(2_000L)
                    assertFalse(worker.isAlive)
                }
                assertVideoReturns(0)
            } finally {
                native.resumeRender.countDown()
            }
        }
    }

    @Test
    fun pausedVideoOutputIsRenderedOnlyAfterStartupGateOpens() {
        withAttachedSync { pipeline, native, surface ->
            val decoder = attachVideoDecoder(pipeline, native, surface)
            val executor = ReflectionHelpers.getField<LifecycleSerialExecutor>(pipeline, "executor")
            executor.executeControl { videoOutput(decoder) }
            try {
                executor.callControl(1_000L) {
                    assertEquals(1L, native.renderEntered.count)
                    ReflectionHelpers.setField(pipeline, "videoPathExpected", true)
                    ReflectionHelpers.setField(pipeline, "videoInputQueued", true)
                    ReflectionHelpers.callInstanceMethod<Unit>(pipeline, "maybeStartMediaSync")
                }
                assertTrue(native.renderCompleted.await(2, TimeUnit.SECONDS))
                assertTrue(native.events.indexOf("play") < native.events.indexOf("render"))
            } finally {
                native.resumeRender.countDown()
            }
        }
    }

    @Test
    fun stopOnOwnerDoesNotRenderQueuedOutputsAfterFlush() {
        ShadowLog.setLoggable(LogTags.TIS, Log.DEBUG)
        withAttachedSync { pipeline, native, surface ->
            val decoder = attachVideoDecoder(pipeline, native, surface)
            val executor = ReflectionHelpers.getField<LifecycleSerialExecutor>(pipeline, "executor")
            native.singleWaiterFlush = true
            native.playing = true
            ReflectionHelpers.setField(pipeline, "mediaSyncStarted", true)
            try {
                executor.callControl(1_000L) { videoOutput(decoder, 0) }
                assertTrue(native.renderEntered.await(2, TimeUnit.SECONDS))
                // 40系と同じく、実行中1件とworkerに未実行の2件を残してowner内から停止する。
                executor.callControl(10_000L) {
                    videoOutput(decoder, 1)
                    videoOutput(decoder, 2)
                    pipeline.stop()
                    // 遅着の通知を処理する前に、描画しない返却も含めて回収済みである。
                    assertVideoReturns(0, 1, 2)
                }
                assertTrue("codec-release" in native.events)
                assertEquals(0, native.events.count { it == "render-after-pause" })
                assertEquals(1, native.events.count { it == "render" })
                assertEquals(2, native.events.count { it == "discard" })
                drainVideoReturns(pipeline, executor)
                assertVideoReturns(0, 1, 2)
            } finally {
                native.finishRenderFixture()
            }
        }
    }

    @Test
    fun stopBeforeNativeWorkerStartsDoesNotSubmitToPausedSync() {
        withAttachedSync { pipeline, native, surface ->
            val decoder = attachVideoDecoder(pipeline, native, surface)
            val executor = ReflectionHelpers.getField<LifecycleSerialExecutor>(pipeline, "executor")
            val worker = ReflectionHelpers.getField<Handler>(pipeline, "videoRenderHandler")
            val workerHeld = CountDownLatch(1)
            native.singleWaiterFlush = true
            native.playing = true
            ReflectionHelpers.setField(pipeline, "mediaSyncStarted", true)
            assertTrue(
                worker.post {
                    workerHeld.countDown()
                    check(native.workerGate.await(15, TimeUnit.SECONDS))
                },
            )
            try {
                assertTrue(workerHeld.await(2, TimeUnit.SECONDS))
                executor.callControl(10_000L) {
                    videoOutput(decoder, 0)
                    // flushが先に完了してから、予約されたnative呼出しを開始させる。
                    pipeline.stop()
                }
                assertTrue("codec-release" in native.events)
                assertEquals(0, native.events.count { it == "render-after-pause" })
                assertEquals(0, native.events.count { it == "render" })
                assertEquals(1, native.events.count { it == "discard" })
            } finally {
                native.finishRenderFixture()
            }
        }
    }

    @Test
    fun stopKeepsSyncPlayingUntilAlreadyStartedNativeCallReturns() {
        withAttachedSync { pipeline, native, surface ->
            val decoder = attachVideoDecoder(pipeline, native, surface)
            val executor = ReflectionHelpers.getField<LifecycleSerialExecutor>(pipeline, "executor")
            native.playing = true
            native.deferRenderUntilFlush = true
            ReflectionHelpers.setField(pipeline, "mediaSyncStarted", true)
            try {
                executor.callControl(1_000L) { videoOutput(decoder) }
                assertTrue(native.renderCallEntered.await(2, TimeUnit.SECONDS))
                executor.callControl(10_000L) { pipeline.stop() }
                assertEquals(0, native.events.count { it == "render-after-pause" })
                assertEquals(1, native.events.count { it == "render" })
                assertTrue(native.events.indexOf("render") < native.events.indexOf("release"))
            } finally {
                native.finishRenderFixture()
            }
        }
    }

    private fun drainVideoReturns(
        pipeline: PlaybackPipeline,
        executor: LifecycleSerialExecutor,
    ) {
        val worker = ReflectionHelpers.getField<Handler>(pipeline, "videoRenderHandler")
        val workerDrained = CountDownLatch(1)
        assertTrue(worker.post { workerDrained.countDown() })
        assertTrue(workerDrained.await(2, TimeUnit.SECONDS))

        // 制御キューを使うと返却の通知を追い越すため、同じ順序付き通知キューで待つ。
        val ownerDrained = CountDownLatch(1)
        executor.executeOrderedCallback(isReleased = { false }, onFailure = { throw it }) { ownerDrained.countDown() }
        assertTrue(ownerDrained.await(2, TimeUnit.SECONDS))
    }

    private fun assertVideoReturns(vararg indexes: Int) {
        val logs =
            ShadowLog.getLogsForTag(LogTags.TIS).filter {
                it.msg.startsWith("PLAYBACK_VIDEO_RETURN sessionId=$sessionId ")
            }
        assertEquals(indexes.size, logs.size, logs.toString())
        indexes.zip(logs).forEach { (index, log) ->
            assertTrue(log.msg.contains(" generation=1 index=$index ptsUs=90000 "), log.msg)
        }
    }

    private fun attachVideoDecoder(
        pipeline: PlaybackPipeline,
        native: NativeMediaSync,
        surface: Surface,
    ): Any {
        val type = Class.forName("com.maleicacid.tvinput.tis.PlaybackPipeline\$VideoDecoderPipeline")
        val constructor = type.declaredConstructors.single().apply { isAccessible = true }
        val sink: (PlaybackPipeline.PlaybackUnavailableReason, String) -> Unit = { _, _ -> }
        val decoder =
            constructor.newInstance(
                pipeline,
                PlaybackPipeline.VideoCodecKind.MPEG2,
                AribCodecFacts(),
                surface,
                1L,
                sink,
            )
        val codec = MediaCodec.createByCodecName("c2.android.mpeg2.decoder")
        ReflectionHelpers.setField(decoder, "codec", codec)
        ReflectionHelpers.setField(pipeline, "videoDecoder", decoder)
        NativeCodec.sync = native
        ReflectionHelpers.setField(pipeline, "playbackGeneration", 1L)
        return decoder
    }

    private fun videoOutput(
        decoder: Any,
        index: Int = 0,
    ) {
        val codec = ReflectionHelpers.getField<MediaCodec>(decoder, "codec")
        ReflectionHelpers.callInstanceMethod<Unit>(
            decoder,
            "onOutput",
            ReflectionHelpers.ClassParameter.from(MediaCodec::class.java, codec),
            ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, index),
            ReflectionHelpers.ClassParameter.from(
                MediaCodec.BufferInfo::class.java,
                MediaCodec.BufferInfo().apply { set(0, 1, 90_000L, 0) },
            ),
        )
    }

    @Implements(MediaCodec::class)
    class NativeCodec : ShadowMediaCodec() {
        companion object {
            var sync: NativeMediaSync? = null
        }

        @Implementation
        protected override fun releaseOutputBuffer(
            index: Int,
            renderTimestampNs: Long,
        ) {
            val owner = requireNotNull(sync)
            if (owner.deferRenderUntilFlush) {
                // 停止判定を通過済みだが、実際のSurface投入がflushより後になる競合を固定する。
                owner.renderCallEntered.countDown()
                check(owner.workerGate.await(15, TimeUnit.SECONDS))
                if (!owner.playing) owner.events += "render-after-pause"
            }
            if (owner.singleWaiterFlush) {
                owner.awaitSingleFlush()
            }
            owner.renderEntered.countDown()
            if (!owner.singleWaiterFlush && (!owner.playing || owner.blockActiveRender)) {
                check(owner.resumeRender.await(5, TimeUnit.SECONDS))
            }
            owner.events += "render"
            owner.renderCompleted.countDown()
        }

        @Implementation
        protected override fun releaseOutputBuffer(
            index: Int,
            render: Boolean,
        ) {
            check(!render)
            requireNotNull(sync).events += "discard"
        }

        @Implementation(methodName = "stop")
        fun stopDecoder() {
            val owner = requireNotNull(sync)
            check("release" in owner.events) { "MediaSync still holds decoder output" }
            owner.events += "codec-stop"
        }

        @Implementation(methodName = "release")
        fun releaseDecoder() {
            requireNotNull(sync).events += "codec-release"
        }
    }

    private fun withAttachedSync(action: (PlaybackPipeline, NativeMediaSync, Surface) -> Unit) {
        val texture = SurfaceTexture(0)
        val output = Surface(texture)
        val pipeline = PlaybackPipeline(sessionId, sessionId)
        val sync = MediaSync()
        val native = Shadow.extract<NativeMediaSync>(sync)
        try {
            sync.setSurface(output)
            ReflectionHelpers.setField(pipeline, "mediaSync", sync)
            action(pipeline, native, output)
        } finally {
            native.finishRenderFixture()
            native.failNextDisconnect = false
            runCatching { pipeline.release() }
            NativeMediaSync.owners.clear()
            output.release()
            texture.release()
        }
    }

    @Suppress("UNUSED_PARAMETER")
    @Implements(MediaSync::class)
    class NativeMediaSync {
        companion object {
            val owners = IdentityHashMap<Surface, NativeMediaSync>()
        }

        val events: MutableList<String> = Collections.synchronizedList(mutableListOf())
        val renderEntered = CountDownLatch(1)
        val renderCompleted = CountDownLatch(1)
        val resumeRender = CountDownLatch(1)

        @Volatile
        var playing = false
        var singleWaiterFlush = false
        var deferRenderUntilFlush = false
        val renderCallEntered = CountDownLatch(1)
        val workerGate = CountDownLatch(1)
        private val finishFixture = AtomicBoolean(false)
        private val currentWaiter = AtomicReference<CountDownLatch?>()

        fun awaitSingleFlush() {
            val waiter = CountDownLatch(1)
            currentWaiter.set(waiter)
            if (!playing) events += "render-after-pause"
            renderEntered.countDown()
            // AOSP MediaSync::flushは現在のwaiterを起こすだけで、後着frameの通行許可ではない。
            // 15秒はfixture漏れの検出期限。製品の5秒待機より先に模擬nativeを成功させない。
            try {
                if (!finishFixture.get()) check(waiter.await(15, TimeUnit.SECONDS))
            } finally {
                currentWaiter.compareAndSet(waiter, null)
            }
        }

        fun finishRenderFixture() {
            finishFixture.set(true)
            currentWaiter.get()?.countDown()
            workerGate.countDown()
            resumeRender.countDown()
        }

        var blockActiveRender = false
        var failNextDisconnect = false
        var failNextRelease = false
        var failNextFlush = false
        private var connectedSurface: Surface? = null

        @Implementation(methodName = "__constructor__")
        private fun construct() = Unit

        @Implementation
        fun setSurface(surface: Surface?) {
            if (surface == null) {
                if (failNextDisconnect) {
                    failNextDisconnect = false
                    error("MediaSync surface disconnect failed")
                }
                connectedSurface?.let(owners::remove)
                connectedSurface = null
                events += "disconnect"
                return
            }
            require(owners[surface] == null) { "surface is already connected: -22" }
            connectedSurface = surface
            owners[surface] = this
            events += "connect"
        }

        @Implementation
        fun setPlaybackParams(params: PlaybackParams) {
            playing = params.speed != 0.0f
            if (playing) events += "play"
        }

        @Implementation
        fun setCallback(
            callback: MediaSync.Callback?,
            handler: Handler?,
        ) = Unit

        @Implementation
        fun setOnErrorListener(
            listener: MediaSync.OnErrorListener?,
            handler: Handler?,
        ) = Unit

        @Implementation
        fun flush() {
            if (singleWaiterFlush) currentWaiter.get()?.countDown()
            workerGate.countDown()
            resumeRender.countDown()
            if (failNextFlush) {
                failNextFlush = false
                error("MediaSync flush failed")
            }
            events += "flush"
        }

        @Implementation
        fun release() {
            if (failNextRelease) {
                failNextRelease = false
                error("MediaSync release failed")
            }
            connectedSurface?.let(owners::remove)
            connectedSurface = null
            events += "release"
        }
    }
}
