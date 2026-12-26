// queueの保持を具体的な容量超過入力で検査する。
@file:Suppress("MagicNumber")

package com.maleicacid.tvinput.tis

import android.os.Looper
import com.maleicacid.tvinput.aribsi.NativeAribCaptionRenderer
import org.junit.After
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import java.util.PriorityQueue

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class CaptionPresentationCapacityTest {
    @Test
    fun audioOnlyCaptionUsesOverlayAsViewportWithoutInventingVideoGeometry() {
        val controller = createController({ null }) { }

        fun set(
            name: String,
            value: Any,
        ) {
            AribCaptionController::class.java
                .getDeclaredField(name)
                .apply { isAccessible = true }
                .set(controller, value)
        }

        val viewportField =
            AribCaptionController::class.java.getDeclaredField("viewport").apply { isAccessible = true }
        val update =
            AribCaptionController::class.java.getDeclaredMethod("updateViewport").apply { isAccessible = true }
        set("playbackGeneration", 7L)
        set("overlayWidth", 1280)
        set("overlayHeight", 720)
        update.invoke(controller)
        check(viewportField.get(controller) == AribCaptionController.CaptionViewport(1280, 720, 0, 0, 1280, 720))

        set("videoPathExpected", true)
        update.invoke(controller)
        check(viewportField.get(controller) == null)
    }

    @Test
    fun captionPresentationEpochExhaustionRemainsStableAcrossRepeatedAttempts() {
        val controller = createController({ null }) { }
        val counter =
            AribCaptionController::class.java
                .getDeclaredField("presentationEpoch")
                .apply { isAccessible = true }
                .get(controller) as java.util.concurrent.atomic.AtomicLong
        counter.set(-1L)
        val next =
            AribCaptionController::class.java
                .getDeclaredMethod("nextPresentationEpoch")
                .apply { isAccessible = true }
        repeat(2) {
            check(runCatching { next.invoke(controller) }.exceptionOrNull()?.cause is IllegalStateException)
        }
    }

    @Test
    fun terminalFenceRejectsQueuedFrameBeforeMainThreadClearsOverlay() {
        val overlay = CaptionOverlayView(RuntimeEnvironment.getApplication())
        val controller = AribCaptionController(overlay, { null }).also(createdControllers::add)
        val main = shadowOf(Looper.getMainLooper())
        val viewport = AribCaptionController.CaptionViewport(1, 1, 0, 0, 1, 1)
        val image = NativeAribCaptionRenderer.RenderedCaptionImage(0, 0, 1, 1, 4, ByteArray(4))
        val frame = NativeAribCaptionRenderer.RenderedCaptionFrame(0L, null, listOf(image))
        val layers = CaptionOverlayView::class.java.getDeclaredField("layers").apply { isAccessible = true }

        fun displayedLayer() = (layers.get(overlay) as Map<*, *>)["caption"]

        check(overlay.showCaptionFrame("caption", listOf(image), 0, 0))
        val displayed = checkNotNull(displayedLayer())
        main.idle()
        val postFrame =
            AribCaptionController::class.java
                .getDeclaredMethod("postFrame", frame.javaClass, viewport.javaClass)
                .apply { isAccessible = true }
        postFrame.invoke(controller, frame, viewport)
        controller.close()
        // mainがまだ動いていなくてもcloseは完了し、旧epochの描画権は既にない。
        check(displayedLayer() === displayed)
        main.runOneTask()
        check(displayedLayer() === displayed)
        main.idle()
        check(displayedLayer() == null)
    }

    private val createdControllers = mutableListOf<AribCaptionController>()

    @After
    fun tearDown() {
        createdControllers.forEach { it.close() }
        createdControllers.clear()
    }

    // 本番コンストラクタが生成したPriorityQueueをそのまま検証する。
    @Suppress("UNCHECKED_CAST")
    private fun boundaries(controller: AribCaptionController): PriorityQueue<Any> =
        AribCaptionController::class.java
            .getDeclaredField("boundaries")
            .apply { isAccessible = true }
            .get(controller) as PriorityQueue<Any>

    private fun createController(
        mediaClock: () -> PlaybackPipeline.MediaClockSnapshot?,
        onDiagnostic: (AribCaptionController.CaptionDiagnostic) -> Unit,
    ): AribCaptionController =
        AribCaptionController(
            overlayView = CaptionOverlayView(RuntimeEnvironment.getApplication()),
            mediaClock = mediaClock,
            onDiagnostic = onDiagnostic,
        ).also(createdControllers::add)

    @Test
    fun oversizedSamePtsReplacementPreservesAcceptedDisplayAndClear() {
        assertRejectedReplacementPreservesQueue(boundaryCount = 2, incomingBytes = 8_388_609)
    }

    @Test
    fun samePtsReplacementAboveBoundaryLimitPreservesEveryAcceptedBoundary() {
        assertRejectedReplacementPreservesQueue(boundaryCount = PRESENTATION_BOUNDARY_LIMIT, incomingBytes = 4)
    }

    // 時計確定前の容量反例と従属Clearの除去を同じ本番queueで検査する。
    @Suppress("LongMethod")
    @Test
    fun clockAcquisitionDiscardsDistantFramesAndTheirClearBoundaries() {
        val viewport = AribCaptionController.CaptionViewport(1, 1, 0, 0, 1, 1)
        val image = NativeAribCaptionRenderer.RenderedCaptionImage(0, 0, 1, 1, 4, ByteArray(4))
        val frame = NativeAribCaptionRenderer.RenderedCaptionFrame(120_000L, null, listOf(image))
        val diagnostics = mutableListOf<AribCaptionController.CaptionDiagnostic.Reason>()
        var clock: PlaybackPipeline.MediaClockSnapshot? = null
        val controller = createController({ clock }) { diagnostics += it.reason }
        val queue = boundaries(controller)

        val enqueue =
            AribCaptionController::class.java
                .getDeclaredMethod("enqueueFrame", frame.javaClass, viewport.javaClass)
                .apply { isAccessible = true }
        val arm = AribCaptionController::class.java.getDeclaredMethod("armNextBoundary").apply { isAccessible = true }
        repeat(PRESENTATION_BOUNDARY_LIMIT) { index ->
            enqueue.invoke(controller, frame.copy(ptsMillis = 120_000L + index), viewport)
        }
        check(queue.size == PRESENTATION_BOUNDARY_LIMIT && diagnostics.isEmpty())
        clock = PlaybackPipeline.MediaClockSnapshot(0L, System.nanoTime(), 0.0f)
        arm.invoke(controller)
        check(queue.isEmpty())
        check(diagnostics.size == PRESENTATION_BOUNDARY_LIMIT)
        check(diagnostics.all { it == AribCaptionController.CaptionDiagnostic.Reason.PRESENTATION_HORIZON_EXCEEDED })
        diagnostics.clear()
        enqueue.invoke(controller, frame.copy(ptsMillis = 1_000L), viewport)
        check(queue.size == 1 && diagnostics.isEmpty())
        queue.clear()
        clock = null
        enqueue.invoke(controller, frame.copy(ptsMillis = 59_000L, durationMillis = 2_000L), viewport)
        enqueue.invoke(controller, frame.copy(ptsMillis = 59_001L, durationMillis = 999L), viewport)
        check(queue.size == 4)
        clock = PlaybackPipeline.MediaClockSnapshot(0L, System.nanoTime(), 0.0f)
        arm.invoke(controller)
        check(queue.size == 2)
        check(diagnostics == listOf(AribCaptionController.CaptionDiagnostic.Reason.PRESENTATION_HORIZON_EXCEEDED))
        val retainedTimes =
            queue
                .map { boundary ->
                    boundary.javaClass
                        .getDeclaredField("mediaTimeMillis")
                        .apply { isAccessible = true }
                        .getLong(boundary)
                }.toSet()
        check(retainedTimes == setOf(59_001L, 60_000L))
    }

    // 同じqueueの拒否・受理・従属境界を一続きに検査し、別fixtureへ状態を移さない。
    @Suppress("LongMethod", "CyclomaticComplexMethod")
    private fun assertRejectedReplacementPreservesQueue(
        boundaryCount: Int,
        incomingBytes: Int,
    ) {
        val viewport = AribCaptionController.CaptionViewport(1, 1, 0, 0, 1, 1)
        val image = NativeAribCaptionRenderer.RenderedCaptionImage(0, 0, 1, 1, 4, ByteArray(4))
        val frame =
            NativeAribCaptionRenderer.RenderedCaptionFrame(100L, if (boundaryCount == 2) 100L else null, listOf(image))
        val display =
            Class
                .forName("com.maleicacid.tvinput.tis.AribCaptionController" + "$" + "Boundary" + "$" + "Display")
                .declaredConstructors
                .single()
                .apply { isAccessible = true }
                .newInstance(100L, 1L, frame, viewport)
        val clearConstructor =
            Class
                .forName("com.maleicacid.tvinput.tis.AribCaptionController" + "$" + "Boundary" + "$" + "Clear")
                .declaredConstructors
                .single()
                .apply { isAccessible = true }
        val diagnostics = mutableListOf<AribCaptionController.CaptionDiagnostic.Reason>()
        val controller = createController({ null }) { diagnostics += it.reason }
        val queue = boundaries(controller)
        queue += display
        val firstClearToken = if (boundaryCount == 2) 1L else 2L
        repeat(boundaryCount - 1) { queue += clearConstructor.newInstance(200L + it, firstClearToken + it) }
        val original = queue.toSet()

        AribCaptionController::class.java
            .getDeclaredField("nextFrameToken")
            .apply { isAccessible = true }
            .setLong(controller, boundaryCount.toLong())
        val incoming =
            frame.copy(durationMillis = 100L, images = listOf(image.copy(rgba8888 = ByteArray(incomingBytes))))
        AribCaptionController::class.java
            .getDeclaredMethod("enqueueFrame", frame.javaClass, viewport.javaClass)
            .apply { isAccessible = true }
            .invoke(controller, incoming, viewport)
        check(queue.size == boundaryCount && queue.toSet() == original)
        check(diagnostics == listOf(AribCaptionController.CaptionDiagnostic.Reason.PRESENTATION_QUEUE_OVERFLOW))
        diagnostics.clear()
        val retainedClearBoundaries =
            original
                .filter { boundary ->
                    boundary != display &&
                        boundary.javaClass
                            .getDeclaredField("frameToken")
                            .apply { isAccessible = true }
                            .getLong(boundary) != 1L
                }.toSet()
        // 現行budgetの最小反例を使う。budget自体の最適性や新しい閾値は定義しない。
        repeat(PRESENTATION_BOUNDARY_LIMIT + 1) { iteration ->
            val accepted =
                frame.copy(
                    durationMillis = null,
                    images = listOf(image.copy(rgba8888 = ByteArray(4) { iteration.toByte() })),
                )
            AribCaptionController::class.java
                .getDeclaredMethod("enqueueFrame", frame.javaClass, viewport.javaClass)
                .apply { isAccessible = true }
                .invoke(controller, accepted, viewport)
            val displays = queue.filter { it.javaClass == display.javaClass }
            check(queue.size == retainedClearBoundaries.size + 1 && displays.size == 1)
            check(queue.containsAll(retainedClearBoundaries))
            val queuedFrame =
                display.javaClass
                    .getDeclaredField("frame")
                    .apply { isAccessible = true }
                    .get(displays.single()) as NativeAribCaptionRenderer.RenderedCaptionFrame
            check(queuedFrame === accepted)
            check(queuedFrame.images.sumOf { it.rgba8888.size } == 4)
        }
        queue.clear()
        repeat(PRESENTATION_BOUNDARY_LIMIT + 1) { iteration ->
            val accepted = frame.copy(durationMillis = 100L, images = listOf(image.copy(rgba8888 = ByteArray(4))))
            AribCaptionController::class.java
                .getDeclaredMethod("enqueueFrame", frame.javaClass, viewport.javaClass)
                .apply { isAccessible = true }
                .invoke(controller, accepted, viewport)
            val currentDisplay = queue.single { it.javaClass == display.javaClass }
            val currentClear = queue.single { it.javaClass == clearConstructor.declaringClass }
            check(queue.size == 2)
            val displayToken =
                currentDisplay.javaClass
                    .getDeclaredField("frameToken")
                    .apply { isAccessible = true }
                    .getLong(currentDisplay)
            val clearToken =
                currentClear.javaClass
                    .getDeclaredField("frameToken")
                    .apply { isAccessible = true }
                    .getLong(currentClear)
            check(displayToken == clearToken && displayToken > boundaryCount + iteration)
            val queuedFrame =
                currentDisplay.javaClass
                    .getDeclaredField("frame")
                    .apply { isAccessible = true }
                    .get(currentDisplay)
                    as NativeAribCaptionRenderer.RenderedCaptionFrame
            check(queuedFrame === accepted && queuedFrame.images.sumOf { it.rgba8888.size } == 4)
        }
        check(diagnostics.isEmpty())
    }

    companion object {
        private const val PRESENTATION_BOUNDARY_LIMIT = 64
    }
}
