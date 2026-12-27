// テストの入力・期待値を本体の定数と独立した具体値で記述する。
@file:Suppress("MagicNumber")

package com.maleicacid.tvinput.tis

import android.content.ContentValues
import android.media.MediaCas
import android.media.MediaCodec
import android.media.MediaSync
import android.media.tv.tuner.Tuner
import android.media.tv.tuner.filter.Filter
import android.media.tv.tuner.filter.FilterCallback
import android.media.tv.tuner.filter.FilterEvent
import android.media.tv.tuner.filter.MediaEvent
import android.os.HandlerThread
import com.maleicacid.tvinput.aribsi.AribElementaryStream
import com.maleicacid.tvinput.aribsi.AribSiEngine
import com.maleicacid.tvinput.aribsi.SectionIngestController
import com.maleicacid.tvinput.aribsi.ServicePolicyDecision
import com.maleicacid.tvinput.common.FrequencyHz
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.common.StreamSelector
import com.maleicacid.tvinput.common.TsPid
import com.maleicacid.tvinput.common.TunerKeyToken
import org.junit.After
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import org.robolectric.shadow.api.Shadow
import org.robolectric.util.ReflectionHelpers
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong
import java.util.concurrent.atomic.AtomicReference

// 実controllerの停止通知と解放再試行を同じfixtureで検証し、試験数だけを理由にfixtureを複製しない。
@Suppress("TooManyFunctions", "LargeClass")
@RunWith(RobolectricTestRunner::class)
@Config(
    sdk = [35],
    shadows = [
        FailureTuner::class,
        FailureFilter::class,
        FailureMediaEvent::class,
        FailureMediaCas::class,
        FailureCasSession::class,
        PlaybackMediaSyncReleaseTest.NativeMediaSync::class,
        FailureCodec::class,
    ],
)
class PlaybackFailureCallbacksTest {
    private companion object {
        fun closeOwner(owner: java.util.concurrent.ExecutorService) {
            try {
                Fixture.closeAll()
            } finally {
                owner.shutdownNow()
            }
        }
    }

    @Before
    fun initializeApplication() {
        RuntimeEnvironment.getApplication()
    }

    @After
    fun closeFixtures() {
        Fixture.closeAll()
    }

    @Suppress("LongMethod")
    @Test(timeout = 60_000)
    fun casFilterRejectRollbackKeepsProductionRetryMarker() {
        FailureMediaCas.Faults.reset()
        val executor = ControllerSerialExecutor("maleicacid-tis-controller-test")
        try {
            val fixture =
                executor
                    .submitControl<Fixture> { Fixture(false, false, failCleanup = false) }
                    .get(5, TimeUnit.SECONDS)
            val controller = fixture.create(TunerController::class.java)
            val cas = CasController()
            val emmPid = TsPid(0x120)

            fun set(
                name: String,
                value: Any,
            ) {
                TunerController::class.java
                    .getDeclaredField(name)
                    .apply { isAccessible = true }
                    .set(controller, value)
            }

            set("inputId", "test")
            set("sectionExecutor", executor)
            set("tuneAccepted", true)
            set("tuneGeneration", 7L)
            set("tuner", fixture.tuner)
            set("playbackPipeline", fixture.pipeline)
            controller.setCasController(cas)

            val failingFilter = fixture.create(Filter::class.java)
            Shadow.extract<FailureFilter>(failingFilter).configureFailure = 1
            FailureTuner.nextFilter = failingFilter
            FailureTuner.openFilterCalls = 0
            FailureTuner.sectionFilterCount = 16

            val metadata =
                listOf(
                    com.maleicacid.tvinput.aribsi.CaMetadata(
                        null,
                        CasController.SupportedCasSystemIds.ARIB_STD_B25,
                        null,
                        emmPid,
                        null,
                        source = com.maleicacid.tvinput.aribsi.CaMetadataSource.CAT,
                    ),
                )

            check(runCatching { controller.updateCasMetadataAndFilters(metadata, emptySet(), 7L, true) }.isFailure)
            check(FailureTuner.openFilterCalls == 1)

            check(runCatching { controller.updateCasMetadataAndFilters(metadata, emptySet(), 7L, true) }.isFailure)
            check(FailureTuner.openFilterCalls == 1)

            FailureTuner.nextFilter = null
            cas.close()
        } finally {
            closeOwner(executor)
            FailureMediaCas.Faults.reset()
        }
    }

    @Suppress("LongMethod")
    @Test(timeout = 60_000)
    fun removedFailedPmtRetriesRetainedCleanupBeforeSingleReopen() {
        val executor = ControllerSerialExecutor("maleicacid-tis-controller-test")
        try {
            val fixture =
                executor
                    .submitControl<Fixture> { Fixture(false, false, failCleanup = false) }
                    .get(5, TimeUnit.SECONDS)
            val controller = fixture.create(TunerController::class.java)
            val pid = TsPid(0x1004)
            val retainedHandle = TestSectionHandle(pid, rejectClose = true)

            fun set(
                name: String,
                value: Any,
            ) {
                TunerController::class.java
                    .getDeclaredField(name)
                    .apply { isAccessible = true }
                    .set(controller, value)
            }

            val failedPmt = linkedSetOf(pid)
            set("inputId", "test")
            set("sectionExecutor", executor)
            set("tuneAccepted", true)
            set("tuneGeneration", 7L)
            set("tuner", fixture.tuner)
            set("playbackPipeline", fixture.pipeline)
            set("failedDynamicPmtPids", failedPmt)
            set("sectionFilterHandles", linkedMapOf<TsPid, TunerController.SectionFilterHandle>(pid to retainedHandle))

            check(runCatching { controller.updatePmtFilters(emptySet(), 7L) }.isFailure)
            check(retainedHandle.closes == 1)
            check(failedPmt.isEmpty())

            retainedHandle.rejectClose = false
            val replacement = fixture.create(Filter::class.java)
            FailureTuner.nextFilter = replacement
            FailureTuner.openFilterCalls = 0
            FailureTuner.sectionFilterCount = 16

            controller.updatePmtFilters(setOf(pid), 7L)

            check(retainedHandle.closes == 2)
            check(FailureTuner.openFilterCalls == 1)
            check(failedPmt.isEmpty())

            controller.closeSectionFilters()
            FailureTuner.nextFilter = null
        } finally {
            closeOwner(executor)
        }
    }

    @Test(timeout = 60_000)
    fun invalidatedEcmAndEmmStopFiltersAndPlaybackAndNotifyOriginalGeneration() {
        checkCasInvalidation(failCleanup = false)
    }

    @Test(timeout = 60_000)
    fun casAndFilterCleanupFailuresStillStopPlaybackAndNotifyOriginalGeneration() {
        checkCasInvalidation(failCleanup = true)
    }

    // 実controllerの通知から失効・独立cleanup・再試行までを同じ受信contextで確認する。
    @Test(timeout = 60_000)
    fun casFailureAndReclaimPreserveSiWithoutReportingTunerLoss() {
        for (initializing in listOf(false, true)) checkCasConnectionFailure(initializing)
    }

    // 故障注入の資源寿命を一つの試験に保持し、例外時もfixtureの拒否フラグを解除する。
    @Suppress("LongMethod", "NestedBlockDepth")
    private fun checkCasConnectionFailure(initializing: Boolean) {
        val executor = ControllerSerialExecutor("maleicacid-tis-controller-test")
        val faults = FailureMediaCas.Faults
        faults.reset()
        val mediaCas = MediaCas(5)
        val target = Shadow.extract<FailureMediaCas>(mediaCas)
        val delegate = FrameworkMediaCasBridge({ mediaCas })
        lateinit var connectionListener: CasController.ConnectionListener
        val bridge =
            object : CasController.InitializingMediaCasBridge, CasController.MediaCasBridge by delegate {
                override val initializationBudgetMillis = 10L

                override fun elapsedRealtime() = 100L

                override fun initialize(listener: CasController.ConnectionListener) {
                    connectionListener = listener
                }

                override fun scheduleTimeout(
                    delayMillis: Long,
                    action: () -> Unit,
                ): () -> Unit = {}
            }
        val factory =
            object : CasController.MediaCasBridgeFactory {
                override fun create(caSystemId: Int) = Result.success(bridge)
            }
        try {
            CasController(mediaCasFactory = factory).use { cas ->
                val metadata = CasControllerStateTestVectors.pluginSelectionSuccessMetadata()
                cas.updateFromCaMetadata(metadata, 7L)
                if (!initializing) {
                    connectionListener.onCapacity(2)
                    check(cas.updateFromCaMetadata(metadata, 7L).diagnostics.isEmpty())
                }
                val fixture =
                    executor
                        .submitControl<Fixture> { Fixture(false, false, failCleanup = true) }
                        .get(5, TimeUnit.SECONDS)
                val controller = fixture.create(TunerController::class.java)
                val ecm = TestSectionHandle(TsPid(0x123), rejectClose = true)
                val emm = TestSectionHandle(TsPid(0x120))
                val pmt = TestSectionHandle(TsPid(0x100))
                val eit = TestSectionHandle(TsPid(0x12))
                var lostGeneration: Long? = null

                // 失敗注入中のアサーション例外をteardownの再閉鎖失敗で覆わない。
                try {
                    fun set(
                        name: String,
                        value: Any,
                    ) {
                        TunerController::class.java
                            .getDeclaredField(name)
                            .apply { isAccessible = true }
                            .set(controller, value)
                    }
                    set("inputId", "test")
                    set("sectionExecutor", executor)
                    set("tuneAccepted", true)
                    set("tuneGeneration", 7L)
                    set("playbackPipeline", fixture.pipeline)
                    set("dynamicPmtPids", linkedSetOf(pmt.pid))
                    set("dynamicEcmPids", linkedSetOf(ecm.pid))
                    set("dynamicEmmPids", linkedSetOf(emm.pid))
                    set(
                        "sectionFilterHandles",
                        linkedMapOf(ecm.pid to ecm, emm.pid to emm, pmt.pid to pmt, eit.pid to eit),
                    )
                    controller.setCasController(cas)
                    controller.setOnTunerResourceLostCallback { lostGeneration = it }
                    target.rejectClose = true
                    if (initializing) connectionListener.onCapacity(0) else connectionListener.onResourceLost()
                    executor.submitControl { cas.onEcmSection(ecm.pid, byteArrayOf(1)) }.get(5, TimeUnit.SECONDS)
                    check(lostGeneration == null)
                    check(pmt.isOpen)
                    check(pmt.closes == 0)
                    check(eit.isOpen)
                    check(eit.closes == 0)
                    check(
                        TunerController::class.java
                            .getDeclaredField("tuneAccepted")
                            .apply { isAccessible = true }
                            .getBoolean(controller),
                    )
                    check(fixture.notifications == 1)
                    check(fixture.failures.single().generation == 7L)
                    check(ecm.closes == 1 && emm.closes == 1)
                    val attempts = if (initializing) 2 else 1
                    check(target.sessionCloseAttempts == 0 && target.pluginCloseAttempts == attempts) {
                        "initializing=$initializing sessionCloses=${target.sessionCloseAttempts} " +
                            "pluginCloses=${target.pluginCloseAttempts} expectedPluginCloses=$attempts"
                    }
                    val expectedError =
                        if (initializing) {
                            CasController.ErrorCode.PLUGIN_UNAVAILABLE
                        } else {
                            CasController.ErrorCode.MEDIA_CAS_RESOURCE_LOST
                        }
                    check(cas.lastDiagnostic().errorCode == expectedError)
                    check(cas.updateFromCaMetadata(metadata, 7L).ecmPids.isEmpty())
                    if (initializing) connectionListener.onCapacity(0) else connectionListener.onResourceLost()
                    executor.submitControl { cas.onEcmSection(ecm.pid, byteArrayOf(1)) }.get(5, TimeUnit.SECONDS)
                    check(fixture.notifications == 1 && target.pluginCloseAttempts == attempts)
                    target.rejectClose = false
                    cas.clearForResourceLoss()
                    ecm.rejectClose = false
                    controller.closeSectionFilters()
                    fixture.rejectRelease = false
                    executor.submitControl { fixture.pipeline.stop() }.get(5, TimeUnit.SECONDS)
                    check(target.pluginCloseAttempts == attempts + 1 && target.sessionCloseAttempts == 0)
                    check(ecm.closes == 2)
                } finally {
                    target.rejectClose = false
                    ecm.rejectClose = false
                    fixture.rejectRelease = false
                }
            }
        } finally {
            closeOwner(executor)
            faults.reset()
        }
    }

    // 同じ配送から所有解放・再生通知までの因果関係を一続きに確認する。
    @Suppress("LongMethod", "CyclomaticComplexMethod")
    private fun checkCasInvalidation(failCleanup: Boolean) {
        for (operation in listOf(FailureMediaCas.Operation.ECM, FailureMediaCas.Operation.EMM)) {
            val executor = ControllerSerialExecutor("maleicacid-tis-controller-test")
            try {
                executor
                    .submit {
                        val faults = FailureMediaCas.Faults
                        faults.reset()
                        CasController().use { cas ->
                            val metadata =
                                CasControllerStateTestVectors.pluginSelectionSuccessMetadata().map {
                                    if (it.emmPid != null) it.copy(emmPid = TsPid(0x120)) else it
                                }
                            cas.updateFromCaMetadata(metadata)
                            val fixture = Fixture(false, false, failCleanup)
                            val controller = fixture.create(TunerController::class.java)
                            val pmt = TestSectionHandle(TsPid(0x100))
                            val ecm = TestSectionHandle(TsPid(0x123), failCleanup)
                            val emm = TestSectionHandle(TsPid(0x120))
                            val pmtPids = linkedSetOf(pmt.pid)
                            val ecmPids = linkedSetOf(ecm.pid)
                            val emmPids = linkedSetOf(emm.pid)

                            fun set(
                                name: String,
                                value: Any,
                            ) {
                                TunerController::class.java
                                    .getDeclaredField(name)
                                    .apply { isAccessible = true }
                                    .set(controller, value)
                            }
                            set("inputId", "test")
                            set("sectionExecutor", executor)
                            set("tuneAccepted", true)
                            set("tuneGeneration", 7L)
                            set("casController", cas)
                            set("playbackPipeline", fixture.pipeline)
                            set("dynamicPmtPids", pmtPids)
                            set("dynamicEcmPids", ecmPids)
                            set("dynamicEmmPids", emmPids)
                            set("sectionFilterHandles", linkedMapOf(pmt.pid to pmt, ecm.pid to ecm, emm.pid to emm))
                            set("casWarningGeneration", -1L)
                            faults.invalidateAt = operation
                            faults.pluginFailure = failCleanup
                            val pid = if (operation == FailureMediaCas.Operation.ECM) ecm.pid else emm.pid
                            val result = runCatching { controller.onSection(pid, byteArrayOf(1)) }
                            check(result.isFailure == failCleanup)
                            if (failCleanup) check(requireNotNull(result.exceptionOrNull()).suppressed.size == 2)
                            check(faults.pluginCloses == 1 && faults.sessionCloses == 0)
                            check(ecm.closes == 1 && emm.closes == 1 && pmt.closes == 0)
                            check(pmtPids == setOf(pmt.pid) && emmPids.isEmpty())
                            check(ecmPids.isEmpty() == !failCleanup)
                            check(fixture.pipeline.currentPlaybackGenerationForTest() == 8L)
                            check(fixture.notifications == 1)
                            check(fixture.state == PlaybackStartState.Failed(fixture.signature, 7L))
                            val failure = fixture.failures.single()
                            check(failure.generation == 7L)
                            check(failure.reason == PlaybackPipeline.PlaybackUnavailableReason.CAS_NO_KEY)
                            check(cas.lastDiagnostic().errorCode == CasController.ErrorCode.MEDIA_CAS_INVALIDATED)
                            val calls = faults.calls.toList()
                            controller.onSection(pid, byteArrayOf(1))
                            check(faults.calls == calls && fixture.notifications == 1)
                            faults.pluginFailure = false
                            cas.clearForResourceLoss()
                            ecm.rejectClose = false
                            controller.closeSectionFilters()
                            fixture.rejectRelease = false
                            fixture.pipeline.stop()
                            check(!fixture.cleanup.hasPending)
                            check(cas.updateFromCaMetadata(metadata).diagnostics.isEmpty() && faults.creates == 2)
                        }
                    }.get(10, TimeUnit.SECONDS)
            } finally {
                closeOwner(executor)
                FailureMediaCas.Faults.reset()
            }
        }
    }

    private class TestSectionHandle(
        override val pid: TsPid,
        var rejectClose: Boolean = false,
    ) : TunerController.SectionFilterHandle {
        override var isOpen = true
        var closes = 0

        override fun close() {
            closes++
            isOpen = false
            check(!rejectClose) { "CAS filter閉鎖の失敗" }
        }
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    // 候補の処理と入れ子の資源寿命を同じ手順内で確認できる構造を保つ。
    @Suppress("MaxLineLength", "NestedBlockDepth")
    @Test(timeout = 60_000)
    fun avAndCaptionFilterFactoriesRetainFailedConfigurationAndStartCleanup() {
        for (kind in listOf("video", "audio", "subtitle", "superimpose")) {
            for (phase in listOf("configure", "start")) {
                for (failure in listOf(1, 2)) {
                    val fixture = Fixture(false, false, failCleanup = false)
                    val filter = fixture.create(Filter::class.java)

                    fun set(
                        name: String,
                        value: Any,
                    ) {
                        FailureFilter::class.java.getField(name).set(Shadow.extract<FailureFilter>(filter), value)
                    }

                    fun count(name: String) = FailureFilter::class.java.getField(name).getInt(Shadow.extract<FailureFilter>(filter))
                    FailureTuner.nextFilter = filter
                    set("${phase}Failure", failure)
                    set("rejectClose", true)
                    val result =
                        if (kind == "video" || kind == "audio") {
                            fixture.invoke(
                                "createAndStartAvFilter",
                                fixture.tuner,
                                requireNotNull(if (kind == "audio") fixture.selection.audio else fixture.selection.video),
                                kind == "audio",
                            )
                        } else {
                            val stream =
                                AribElementaryStream(
                                    TsPid(0x103),
                                    0x06,
                                    null,
                                    null,
                                    null,
                                    isCaption = kind == "subtitle",
                                    isSuperimpose = kind == "superimpose",
                                )
                            fixture.invoke("createAndStartCaptionPesFilter", fixture.tuner, stream, kind == "superimpose")
                        }
                    check(result !is Filter)
                    check(count("configurations") == 1 && count("starts") == if (phase == "start") 1 else 0)
                    check(count("closes") == 1 && fixture.cleanup.hasPending)
                    check(
                        PlaybackPipeline::class.java
                            .getDeclaredField("${kind}Filter")
                            .apply { isAccessible = true }
                            .get(fixture.pipeline) ==
                            null,
                    )
                    set("rejectClose", false)
                    fixture.pipeline.stop()
                    check(count("closes") == 2 && !fixture.cleanup.hasPending)
                    FailureTuner.nextFilter = null
                }
            }
        }
    }

    @Test(timeout = 60_000)
    fun mediaSyncAudioFailureRetainsResourcesAndNotifiesOriginalSession() {
        for (waiting in listOf(false, true)) {
            for (audioOnly in listOf(false, true)) {
                val fixture = Fixture(waiting, audioOnly)
                val sync = MediaSync()
                fixture.set("mediaSync", sync)
                fixture.invoke("handleMediaSyncError", sync, 7L, MediaSync.MEDIASYNC_ERROR_AUDIOTRACK_FAIL, 0)
                fixture.checkTerminalCleanupFailure()
            }
        }
    }

    @Test(timeout = 60_000)
    fun audioFailureAndRouteOrFormatRestartShareTerminalCleanupHandling() {
        for (waiting in listOf(false, true)) {
            for (reason in listOf(
                PlaybackPipeline.PlaybackUnavailableReason.AUDIO_UNAVAILABLE,
                PlaybackPipeline.PlaybackUnavailableReason.UNSUPPORTED_AUDIO_STREAM,
            )) {
                val fixture = Fixture(waiting, false)
                fixture.invoke("handleAudioFailure", reason, "音声出力・設定・期限の失敗", false)
                fixture.checkTerminalCleanupFailure()
            }
            val fixture = Fixture(waiting, false)
            fixture.invoke("restartCurrentPlaybackGeneration", 7L)
            fixture.checkTerminalCleanupFailure()
        }
    }

    @Test(timeout = 60_000)
    fun requestedStartAndAudioSwitchReturnCleanupFailureToTheirCaller() {
        for (switchAudio in listOf(false, true)) {
            // Surfaceを必要としないaudio-only経路で、音声切替のcleanup失敗伝達を検査する。
            val fixture = Fixture(false, audioOnly = switchAudio)
            val generation: Long
            val diagnostics: List<String>
            if (switchAudio) {
                val result = fixture.pipeline.switchAudio(fixture.tuner, fixture.selection)
                check(!result.switchedAudio && !result.firstFramePending)
                generation = result.generation
                diagnostics = result.diagnostics
            } else {
                val result = fixture.pipeline.start(fixture.tuner, fixture.channel, fixture.selection)
                check(!result.startedVideo && !result.startedAudio && !result.firstFramePending)
                generation = result.generation
                diagnostics = result.diagnostics
            }
            // 開始例外後の回収でも世代を失効させるため、固定増分ではなく返却された現世代を照合する。
            check(generation > 7L && generation == fixture.pipeline.currentPlaybackGenerationForTest())
            // 開始失敗とcatch内再停止の失敗が、別々の診断として呼出元へ返る。
            check(diagnostics.count { it.contains("失敗注入対象フィルター") } == 2) {
                "音声切替=$switchAudio 診断=$diagnostics"
            }
            check(fixture.failures.isEmpty() && fixture.notifications == 0)
            val next =
                PlaybackStartTransitions.afterRestartResult(
                    fixture.state,
                    fixture.signature,
                    generation,
                    firstOutputPending = false,
                    started = false,
                )
            MaleicacidLiveSession.commitPlaybackStartResult(next, { fixture.state = it }) {
                check(fixture.state == PlaybackStartState.Failed(fixture.signature, generation))
                fixture.notifications++
            }
            check(fixture.notifications == 1)
            fixture.checkRetainedThenReleased(expectedFailedAttempts = 3)
        }
    }

    @Test(timeout = 60_000)
    fun realCasLinkageReevaluatesLiveAndReachesGenericPlaybackStart() {
        FailureMediaCas.Faults.reset()
        val executor = ControllerSerialExecutor("maleicacid-tis-controller-test")
        val factory =
            object : CasController.MediaCasBridgeFactory {
                override fun create(caSystemId: Int) =
                    Result.success(
                        FrameworkMediaCasBridge({ MediaCas(caSystemId) }, true),
                    )
            }
        try {
            CasController(mediaCasFactory = factory).use { cas ->
                val fixture = executor.submitControl<Fixture> { Fixture(false, false, false) }.get(5, TimeUnit.SECONDS)
                val controller = fixture.create(TunerController::class.java)

                fun set(
                    name: String,
                    value: Any,
                ) {
                    TunerController::class.java
                        .getDeclaredField(name)
                        .apply { isAccessible = true }
                        .set(controller, value)
                }
                set("inputId", "test")
                set("sectionExecutor", executor)
                set("tuneAccepted", true)
                set("tuneGeneration", 7L)
                set("currentTune", fixture.channel)
                set("tuner", fixture.tuner)
                set("playbackPipeline", fixture.pipeline)
                controller.setCasController(cas)
                val decisions = mutableListOf<Boolean>()
                val policy = ServicePolicyDecision(fixture.channel.serviceKey, true, true, true, emptyList())
                controller.setOnSectionIngestedCallback { _, _, _ ->
                    val ready = cas.isServiceDescramblingReady(fixture.channel.serviceKey, 7L)
                    decisions += policy.livePlaybackEligible(ready)
                }
                val metadata =
                    listOf(
                        com.maleicacid.tvinput.aribsi.CaMetadata(
                            fixture.channel.serviceKey,
                            5,
                            TsPid(0x123),
                            null,
                            TsPid(0x101),
                        ),
                    )
                val descrambler =
                    object : CasController.TunerDescramblerBridge {
                        override fun setKeyToken(keyToken: TunerKeyToken) = Result.success(Unit)

                        override fun addPid(elementaryPid: TsPid) = Result.success(Unit)

                        override fun removePid(elementaryPid: TsPid) = Result.success(Unit)

                        override fun close() = Unit
                    }
                cas.updateFromCaMetadata(metadata, 7L) { descrambler }
                check(controller.startPlayback(fixture.selection, requiresCas = true, generation = 7L) == null)
                check(fixture.pipeline.currentPlaybackGenerationForTest() == 7L)
                cas.onEcmSection(TsPid(0x123), byteArrayOf(1))
                executor.submitControl {}.get(5, TimeUnit.SECONDS)
                check(decisions == listOf(true))
                val result = controller.startPlayback(fixture.selection, requiresCas = true, generation = 7L)
                check(result != null && result.generation > 7L)
                check(fixture.failures.single().reason == PlaybackPipeline.PlaybackUnavailableReason.SURFACE_NOT_SET)
                // CAS gate通過後は既存pipelineがSurface不足を判定する。再生成功の捏造はしない。
                check(!result.startedVideo && !result.firstFramePending)
                check(controller.startPlayback(fixture.selection, requiresCas = true, generation = 6L) == null)
                cas.clearForResourceLoss()
                check(controller.startPlayback(fixture.selection, requiresCas = true, generation = 7L) == null)
            }
        } finally {
            closeOwner(executor)
        }
    }

    @Test(timeout = 60_000)
    fun audioFailureStopsBeforeNotifyingOriginalGeneration() {
        for (audioOnly in listOf(false, true)) {
            val fixture = Fixture(false, audioOnly, failCleanup = false)
            fixture.invoke(
                "handleAudioFailure",
                PlaybackPipeline.PlaybackUnavailableReason.AUDIO_UNAVAILABLE,
                "音声出力失敗",
                audioOnly,
            )
            check(fixture.notifications == 1 && fixture.state is PlaybackStartState.Failed)
            check(fixture.restarts.isEmpty())
            check(fixture.failures.single().generation == 7L)
            val expected =
                if (audioOnly) {
                    PlaybackPipeline.PlaybackUnavailableReason.AUDIO_UNAVAILABLE
                } else {
                    PlaybackPipeline.PlaybackUnavailableReason.AUDIO_FALLBACK_REQUIRED
                }
            check(fixture.failures.single().reason == expected)
            check(fixture.pipeline.currentPlaybackGenerationForTest() == 8L)
        }
    }

    @Test(timeout = 60_000)
    fun staleMediaSyncAndRestartCallbacksDoNotTouchCurrentGeneration() {
        val fixture = Fixture(false, false)
        val sync = MediaSync()
        fixture.set("mediaSync", sync)
        fixture.invoke("handleMediaSyncError", sync, 6L, MediaSync.MEDIASYNC_ERROR_AUDIOTRACK_FAIL, 0)
        fixture.invoke("handleMediaSyncError", MediaSync(), 7L, MediaSync.MEDIASYNC_ERROR_AUDIOTRACK_FAIL, 0)
        fixture.invoke("restartCurrentPlaybackGeneration", 6L)
        check(fixture.notifications == 0 && fixture.failures.isEmpty() && fixture.restarts.isEmpty())
        check(fixture.pipeline.currentPlaybackGenerationForTest() == 7L && fixture.releaseAttempts == 1)
        fixture.rejectRelease = false
        fixture.cleanup.retry()
        fixture.cleanup.requireComplete()
    }

    @Test(timeout = 60_000)
    fun repeatedSiBeyondFormerCollectionLimitKeepsPlaybackControllerGeneration() {
        LiveSiFixture().use { live ->
            live.ingestInitialTables()
            live.ingestPmt()
            val generation = live.playback.pipeline.currentPlaybackGenerationForTest()
            repeat(9_000) { live.ingest(0, "00b00d0011c100000001e1004521f9b6") }
            val snapshot = live.engine.livePlaybackSnapshot()
            val decision = live.decision()
            check(decision.state == com.maleicacid.tvinput.aribsi.ServicePolicyState.READY)
            val result =
                live.controller.updateCasMetadataAndFilters(
                    snapshot.caMetadata,
                    snapshot.pmtPidsFor(live.key),
                    7L,
                    decision.casDecisionReady,
                )
            check(result != null)
            check(live.playback.pipeline.currentPlaybackGenerationForTest() == generation)
            check(live.dynamicPids("dynamicPmtPids") == setOf(TsPid(0x100)))
        }
    }

    // 実JNIのPAT/SDTから本番session refreshとcontrollerのFilter開始までを通す。
    @Test(timeout = 60_000)
    fun pendingLiveSiBootstrapsPmtFilterAndBecomesReadyAfterPmtReception() {
        LiveSiFixture().use { live ->
            live.ingestInitialTables()
            check(live.decision().state == com.maleicacid.tvinput.aribsi.ServicePolicyState.PENDING)
            live.refresh()
            check(Shadow.extract<FailureFilter>(live.filter).starts == 1)
            live.refresh()
            check(Shadow.extract<FailureFilter>(live.filter).starts == 1)
            live.ingestPmt()
            val ready = live.decision()
            check(ready.state == com.maleicacid.tvinput.aribsi.ServicePolicyState.READY && ready.casDecisionReady)
            check(live.pendingNotifications.isEmpty())
        }
    }

    // 同じ実JNI失効からCAS・再生停止・通知までを一つの回帰で観測する。
    @Suppress("LongMethod")
    @Test(timeout = 60_000)
    fun conflictingPmtStopsEstablishedPlaybackAndRetiresCasMetadata() {
        for (playing in listOf(true, false)) {
            LiveSiFixture().use { live ->
                live.ingestInitialTables()
                live.refresh()
                live.ingestPmt()
                check(live.decision().state == com.maleicacid.tvinput.aribsi.ServicePolicyState.READY)
                live.set(live.session, "latestLiveSnapshot", live.engine.livePlaybackSnapshot())
                val signature =
                    AvPlaybackSignature(live.key, TsPid(0x101), TsPid(0x101), 0x1b, TsPid(0x102), 0x0f, true, false)
                val previousState = if (playing) PlaybackStartState.Started(signature, 7L) else PlaybackStartState.Idle
                live.set(live.session, "playbackState", previousState)
                val emm = TsPid(0x123)
                val metadata =
                    listOf(
                        com.maleicacid.tvinput.aribsi.CaMetadata(
                            null,
                            5,
                            null,
                            emm,
                            null,
                            source = com.maleicacid.tvinput.aribsi.CaMetadataSource.CAT,
                        ),
                    )
                val emmFilter = live.playback.create(Filter::class.java)
                FailureTuner.nextFilter = emmFilter
                val result = live.controller.updateCasMetadataAndFilters(metadata, setOf(TsPid(0x100)), 7L, true)
                check(result?.emmPids == setOf(emm))
                check(FailureMediaCas.Faults.creates == 1 && FailureMediaCas.Faults.pluginCloses == 0)
                // 同一version・同一番号のPCR PIDだけが矛盾するCRC付きPMT。
                live.ingest(0x100, "02b0170001c10000e102f0001be101f0000fe102f000a3052165")
                check(live.decision().state == com.maleicacid.tvinput.aribsi.ServicePolicyState.PENDING)
                live.refresh()
                check(live.state() == if (playing) PlaybackStartState.Stopped else PlaybackStartState.Idle)
                check(live.playback.pipeline.currentPlaybackGenerationForTest() == 8L) {
                    "再生中=$playing 実際の世代=${live.playback.pipeline.currentPlaybackGenerationForTest()}"
                }
                check(FailureMediaCas.Faults.pluginCloses == 1) {
                    "再生中=$playing プラグイン閉鎖回数=${FailureMediaCas.Faults.pluginCloses}"
                }
                check(live.dynamicPids("dynamicEcmPids").isEmpty() && live.dynamicPids("dynamicEmmPids").isEmpty())
                check(live.dynamicPids("dynamicPmtPids") == setOf(TsPid(0x100)))
                check(Shadow.extract<FailureFilter>(emmFilter).closes == 1)
                check(Shadow.extract<FailureFilter>(live.filter).closes == 0)
                check(live.pendingNotifications.size == if (playing) 1 else 0)
                live.ingestPmt()
                check(live.decision().state == com.maleicacid.tvinput.aribsi.ServicePolicyState.PENDING)
                check(live.state() == if (playing) PlaybackStartState.Stopped else PlaybackStartState.Idle)
            }
        }
    }

    @Test(timeout = 60_000)
    fun sharedSectionPidSurvivesCasRoleChangesUntilLastOwnerLeaves() {
        LiveSiFixture().use { live ->
            live.ingestInitialTables()
            live.refresh()
            val pmt = TsPid(0x100)
            val shared = TsPid(0x123)
            val sharedFilter = live.playback.create(Filter::class.java)
            val shadow = Shadow.extract<FailureFilter>(sharedFilter)
            val cat =
                com.maleicacid.tvinput.aribsi
                    .CaMetadata(null, 5, null, shared, null)
            val program =
                com.maleicacid.tvinput.aribsi
                    .CaMetadata(live.key, 5, shared, null, TsPid(0x101))
            // ECMの実open拒否ではCAS更新を拒否し、同じ要求だけで再取得しない。
            FailureTuner.nextFilter = null
            FailureTuner.openFilterCalls = 0
            repeat(2) {
                val rejected =
                    runCatching { live.controller.updateCasMetadataAndFilters(listOf(program), setOf(pmt), 7L, true) }
                check(rejected.isFailure)
                check(live.dynamicPids("failedDynamicEcmPids") == setOf(shared))
                check(live.dynamicPids("dynamicEcmPids").isEmpty())
                check(FailureTuner.openFilterCalls == 1)
            }
            // EMMとして取得できたFilterをECMにも登録し、以降のECM単独要求でも保持する。
            FailureTuner.nextFilter = sharedFilter
            val roleChanges =
                listOf(
                    listOf(cat, program),
                    listOf(program),
                    listOf(cat),
                    listOf(cat, program),
                    listOf(cat),
                    listOf(program),
                )
            for (metadata in roleChanges) {
                val result = checkNotNull(live.controller.updateCasMetadataAndFilters(metadata, setOf(pmt), 7L, true))
                check(result.diagnostics.isEmpty())
                check(live.dynamicPids("dynamicPmtPids") == setOf(pmt))
                check(live.dynamicPids("dynamicEcmPids") == result.ecmPids)
                check(live.dynamicPids("dynamicEmmPids") == result.emmPids)
                check(shadow.starts == 1 && shadow.closes == 0)
                check(FailureTuner.openFilterCalls == 2)
                check(live.dynamicPids("failedDynamicEcmPids").isEmpty())
                FailureMediaCas.Faults.calls.clear()
                // ECM処理後のkey取得は別契約。ここでは実CAS配送先の切替を観測する。
                FailureMediaCas.Faults.argumentFailureAt = FailureMediaCas.Operation.ECM
                live.controller.onSection(shared, byteArrayOf(1), 7L)
                val calls = FailureMediaCas.Faults.calls
                check(calls.count { it == FailureMediaCas.Operation.ECM } == if (program in metadata) 1 else 0)
                check(calls.count { it == FailureMediaCas.Operation.EMM } == if (cat in metadata) 1 else 0)
                FailureMediaCas.Faults.argumentFailureAt = null
            }
            // ECMからPMTへ移っても最後の用途が消えるまでは同じFilter。
            live.controller.updatePmtFilters(setOf(pmt, shared), 7L)
            check(live.dynamicPids("dynamicPmtPids") == setOf(pmt, shared))
            check(shadow.starts == 1 && shadow.closes == 0)
            live.controller.updatePmtFilters(setOf(pmt), 7L)
            check(shadow.closes == 1)
            check(Shadow.extract<FailureFilter>(live.filter).closes == 0)
        }
    }

    @Test(timeout = 60_000)
    fun obsoleteCasFilterReturnsBeforeReplacementAcrossRoles() {
        LiveSiFixture().use { live ->
            live.ingestInitialTables()
            live.refresh()
            val pmt = TsPid(0x100)
            val shared = TsPid(0x120)
            val obsolete = TsPid(0x130)
            val replacement = TsPid(0x140)
            val sharedFilter = live.playback.create(Filter::class.java)
            val obsoleteFilter = live.playback.create(Filter::class.java)
            val replacementFilter = live.playback.create(Filter::class.java)
            val candidates = ArrayDeque(listOf(sharedFilter, obsoleteFilter, replacementFilter))
            val filters =
                listOf(live.filter, sharedFilter, obsoleteFilter, replacementFilter).map {
                    Shadow.extract<FailureFilter>(it)
                }

            fun program(pid: TsPid) =
                com.maleicacid.tvinput.aribsi
                    .CaMetadata(live.key, 5, pid, null, TsPid(0x101))

            fun cat(pid: TsPid) =
                com.maleicacid.tvinput.aribsi
                    .CaMetadata(null, 5, null, pid, null)
            FailureTuner.openFilterCalls = 0
            FailureTuner.openFilterOverride = {
                // PMTを含め実際に開始中のfilterが3本に達したら、次のopenを拒否する。
                if (filters.count { it.starts > 0 && it.closes == 0 } >= 3) null else candidates.removeFirstOrNull()
            }
            try {
                val initial =
                    checkNotNull(
                        live.controller.updateCasMetadataAndFilters(
                            listOf(program(shared), cat(obsolete)),
                            setOf(pmt),
                            7L,
                            true,
                        ),
                    )
                check(initial.ecmPids == setOf(shared) && initial.emmPids == setOf(obsolete))
                check(filters.count { it.starts > 0 && it.closes == 0 } == 3)
                val requested = listOf(program(replacement), cat(shared))
                repeat(2) {
                    val result =
                        checkNotNull(live.controller.updateCasMetadataAndFilters(requested, setOf(pmt), 7L, true))
                    check(result.ecmPids == setOf(replacement) && result.emmPids == setOf(shared))
                    check(live.dynamicPids("dynamicEcmPids") == setOf(replacement))
                    check(live.dynamicPids("dynamicEmmPids") == setOf(shared))
                    check(live.dynamicPids("failedDynamicEcmPids").isEmpty())
                }
                check(FailureTuner.openFilterCalls == 3 && candidates.isEmpty())
                check(filters[1].starts == 1 && filters[1].closes == 0)
                check(filters[2].closes == 1 && filters[3].starts == 1)
                live.controller.updateCasMetadataAndFilters(emptyList(), setOf(pmt), 7L, true)
                check(filters[1].closes == 1 && filters[3].closes == 1)
            } finally {
                FailureTuner.openFilterOverride = null
            }
        }
    }

    @Test(timeout = 60_000)
    fun failedObsoleteCasStopReturnsMigratingPidBeforeUnrelatedRequest() {
        checkFailedObsoleteCasStop(ecmToEmm = true)
        checkFailedObsoleteCasStop(ecmToEmm = false)
    }

    private fun checkFailedObsoleteCasStop(ecmToEmm: Boolean) {
        LiveSiFixture().use { live ->
            live.ingestInitialTables()
            live.refresh()
            val pmt = TsPid(0x100)
            val shared = TsPid(0x120)
            val obsolete = TsPid(0x130)
            val replacement = TsPid(0x140)
            val candidates = List(4) { live.playback.create(Filter::class.java) }
            val filters = candidates.map { Shadow.extract<FailureFilter>(it) }
            val available = ArrayDeque(candidates)

            fun program(pid: TsPid) =
                com.maleicacid.tvinput.aribsi
                    .CaMetadata(live.key, 5, pid, null, TsPid(0x101))

            fun cat(pid: TsPid) =
                com.maleicacid.tvinput.aribsi
                    .CaMetadata(null, 5, null, pid, null)
            // ECM先行openなので、逆方向ではobsoleteが先に取得される。
            val sharedShadow = filters[if (ecmToEmm) 0 else 1]
            val obsoleteShadow = filters[if (ecmToEmm) 1 else 0]
            FailureTuner.openFilterOverride = {
                if (filters.count { it.starts > 0 && it.closes == 0 } >= 2) null else available.removeFirstOrNull()
            }
            try {
                val initial =
                    if (ecmToEmm) {
                        listOf(program(shared), cat(obsolete))
                    } else {
                        listOf(program(obsolete), cat(shared))
                    }
                live.controller.updateCasMetadataAndFilters(initial, setOf(pmt), 7L, true)
                check(sharedShadow.starts == 1 && obsoleteShadow.starts == 1)
                obsoleteShadow.stopFailure = 1
                val requested =
                    if (ecmToEmm) {
                        listOf(program(replacement), cat(shared))
                    } else {
                        listOf(program(shared), cat(replacement))
                    }
                val rejected =
                    runCatching { live.controller.updateCasMetadataAndFilters(requested, setOf(pmt), 7L, true) }
                check(rejected.isFailure)
                check(sharedShadow.closes == 1 && obsoleteShadow.closes == 1)
                check(live.dynamicPids("dynamicPmtPids") == setOf(pmt))
                check(live.dynamicPids("dynamicEcmPids").isEmpty() && live.dynamicPids("dynamicEmmPids").isEmpty())
                check(Shadow.extract<FailureFilter>(live.filter).closes == 0)
                val unrelated = listOf(program(TsPid(0x150)), cat(TsPid(0x160)))
                repeat(2) {
                    val result =
                        checkNotNull(live.controller.updateCasMetadataAndFilters(unrelated, setOf(pmt), 7L, true))
                    check(result.ecmPids == setOf(TsPid(0x150)) && result.emmPids == setOf(TsPid(0x160)))
                    check(live.dynamicPids("dynamicEcmPids") == result.ecmPids)
                    check(live.dynamicPids("dynamicEmmPids") == result.emmPids)
                }
                check(available.isEmpty())
                live.controller.updateCasMetadataAndFilters(emptyList(), setOf(pmt), 7L, true)
                check(filters.all { it.closes == 1 })
            } finally {
                FailureTuner.openFilterOverride = null
            }
        }
    }

    @Test(timeout = 60_000)
    fun migratingCasCloseFailuresDoNotSuppressFirstNewOpen() {
        checkMigratingCasCloseFailures(ecmToEmm = true)
        checkMigratingCasCloseFailures(ecmToEmm = false)
    }

    private fun checkMigratingCasCloseFailures(ecmToEmm: Boolean) {
        LiveSiFixture().use { live ->
            live.ingestInitialTables()
            live.refresh()
            val pmt = TsPid(0x100)
            val shared = TsPid(0x120)
            val obsolete = TsPid(0x130)
            val replacement = TsPid(0x140)
            val candidates = List(5) { live.playback.create(Filter::class.java) }
            val filters = candidates.map { Shadow.extract<FailureFilter>(it) }
            val available = ArrayDeque(candidates)

            fun program(pid: TsPid) =
                com.maleicacid.tvinput.aribsi
                    .CaMetadata(live.key, 5, pid, null, TsPid(0x101))

            fun cat(pid: TsPid) =
                com.maleicacid.tvinput.aribsi
                    .CaMetadata(null, 5, null, pid, null)
            val (sharedShadow, obsoleteShadow) = if (ecmToEmm) filters[0] to filters[1] else filters[1] to filters[0]
            val (expectedEcm, expectedEmm) = if (ecmToEmm) replacement to shared else shared to replacement
            FailureTuner.openFilterOverride = {
                if (filters.count { it.starts > 0 && !it.closed } >= 2) null else available.removeFirstOrNull()
            }
            try {
                val initial =
                    if (ecmToEmm) {
                        listOf(program(shared), cat(obsolete))
                    } else {
                        listOf(program(obsolete), cat(shared))
                    }
                live.controller.updateCasMetadataAndFilters(initial, setOf(pmt), 7L, true)
                obsoleteShadow.stopFailure = 1
                sharedShadow.closeFailuresRemaining = 2
                val requested = listOf(program(expectedEcm), cat(expectedEmm))

                fun update() = live.controller.updateCasMetadataAndFilters(requested, setOf(pmt), 7L, true)
                check(runCatching { update() }.isFailure)
                check(sharedShadow.closes == 1 && !sharedShadow.closed && obsoleteShadow.closed)
                check(runCatching { update() }.isFailure)
                check(sharedShadow.closes == 3 && sharedShadow.closed)
                check(live.dynamicPids("dynamicPmtPids") == setOf(pmt))
                check(live.dynamicPids("dynamicEcmPids").isEmpty() && live.dynamicPids("dynamicEmmPids").isEmpty())
                check(Shadow.extract<FailureFilter>(live.filter).closes == 0)
                repeat(2) {
                    val result = checkNotNull(update())
                    check(result.ecmPids == setOf(expectedEcm))
                    check(result.emmPids == setOf(expectedEmm))
                    check(live.dynamicPids("dynamicEcmPids") == result.ecmPids)
                    check(live.dynamicPids("dynamicEmmPids") == result.emmPids)
                }
                check(available.isEmpty())
                live.controller.updateCasMetadataAndFilters(emptyList(), setOf(pmt), 7L, true)
                check(filters.all { it.closed })
            } finally {
                FailureTuner.openFilterOverride = null
            }
        }
    }

    @Test(timeout = 60_000)
    fun failedNewPmtCleanupRetainsOwnershipAfterRequestRemoval() {
        LiveSiFixture().use { live ->
            live.ingestInitialTables()
            live.refresh()
            val pmt = TsPid(0x100)
            val oldPid = TsPid(0x120)
            val newPid = TsPid(0x130)
            val candidates = List(3) { live.playback.create(Filter::class.java) }
            val (old, failed, replacement) = candidates.map { Shadow.extract<FailureFilter>(it) }
            val available = ArrayDeque(candidates)
            val allocated = mutableListOf<FailureFilter>()
            FailureTuner.openFilterOverride = {
                if (allocated.any { !it.closed }) {
                    null
                } else {
                    available.removeFirstOrNull()?.also { allocated += Shadow.extract<FailureFilter>(it) }
                }
            }
            try {
                live.controller.updatePmtFilters(setOf(pmt, oldPid), 7L)
                check(old.starts == 1)
                old.closeFailuresRemaining = 1
                check(runCatching { live.controller.updatePmtFilters(setOf(pmt, newPid), 7L) }.isFailure)
                check(old.closes == 1 && !old.closed)
                failed.configureFailure = 1
                failed.closeFailuresRemaining = 2
                check(runCatching { live.controller.updatePmtFilters(setOf(pmt, oldPid), 7L) }.isFailure)
                check(old.closed && failed.configurations == 1 && !failed.closed)
                check(runCatching { live.controller.updatePmtFilters(setOf(pmt, newPid), 7L) }.isFailure)
                check(failed.closes == 2 && !failed.closed)
                check(live.dynamicPids("failedDynamicPmtPids").isEmpty())
                repeat(2) {
                    live.controller.updatePmtFilters(setOf(pmt, newPid), 7L)
                    check(live.dynamicPids("dynamicPmtPids") == setOf(pmt, newPid))
                }
                check(failed.closes == 3 && failed.closed && replacement.starts == 1 && available.isEmpty())
                check(Shadow.extract<FailureFilter>(live.filter).closes == 0)
                live.controller.updatePmtFilters(setOf(pmt), 7L)
                check(replacement.closed)
            } finally {
                FailureTuner.openFilterOverride = null
            }
        }
    }

    @Test(timeout = 60_000)
    fun newSharedCasHandleCleanupFailureDoesNotSuppressOtherRole() {
        LiveSiFixture().use { live ->
            live.ingestInitialTables()
            live.refresh()
            val pmt = TsPid(0x100)
            val shared = TsPid(0x120)
            val replacement = TsPid(0x140)
            val candidates = List(3) { live.playback.create(Filter::class.java) }
            val (failed, nextEcm, nextEmm) = candidates.map { Shadow.extract<FailureFilter>(it) }
            val available = ArrayDeque(candidates)
            val allocated = mutableListOf<FailureFilter>()
            FailureTuner.openFilterOverride = {
                if (allocated.count { !it.closed } >= 2) {
                    null
                } else {
                    available.removeFirstOrNull()?.also { allocated += Shadow.extract<FailureFilter>(it) }
                }
            }

            fun program(pid: TsPid) =
                com.maleicacid.tvinput.aribsi
                    .CaMetadata(live.key, 5, pid, null, TsPid(0x101))

            fun cat(pid: TsPid) =
                com.maleicacid.tvinput.aribsi
                    .CaMetadata(null, 5, null, pid, null)
            try {
                failed.configureFailure = 1
                failed.closeFailuresRemaining = 2
                val sharedRequest = listOf(program(shared), cat(shared))
                check(
                    runCatching {
                        live.controller.updateCasMetadataAndFilters(sharedRequest, setOf(pmt), 7L, true)
                    }.isFailure,
                )
                check(failed.closes == 3 && failed.closed && allocated.size == 1)
                check(live.dynamicPids("failedDynamicEcmPids") == setOf(shared))
                check(live.dynamicPids("failedDynamicEmmPids").isEmpty())
                val requested = listOf(program(replacement), cat(shared))
                repeat(2) {
                    val result =
                        checkNotNull(live.controller.updateCasMetadataAndFilters(requested, setOf(pmt), 7L, true))
                    check(result.ecmPids == setOf(replacement) && result.emmPids == setOf(shared))
                    check(live.dynamicPids("dynamicEcmPids") == result.ecmPids)
                    check(live.dynamicPids("dynamicEmmPids") == result.emmPids)
                }
                check(nextEcm.starts == 1 && nextEmm.starts == 1 && available.isEmpty())
                check(Shadow.extract<FailureFilter>(live.filter).closes == 0)
                live.controller.updateCasMetadataAndFilters(emptyList(), setOf(pmt), 7L, true)
                check(nextEcm.closed && nextEmm.closed)
            } finally {
                FailureTuner.openFilterOverride = null
            }
        }
    }

    // 既存の初回SI試験と失効試験で同じ実JNI・controller fixtureを共用する。
    // Android通知は正規生成したSessionの保留listで観測し、字幕ownerは正常に閉じる。
    private class LiveSiFixture : AutoCloseable {
        private val executor = ControllerSerialExecutor("live SI失効試験")
        val playback = executor.submitControl { Fixture(false, false, failCleanup = false) }.get(5, TimeUnit.SECONDS)
        val controller = playback.create(TunerController::class.java)
        val session = playback.create(MaleicacidLiveSession::class.java)
        val engine =
            com.maleicacid.tvinput.aribsi
                .AribSiEngine(android.content.ContextWrapper(null))
        val key = ServiceKey(0x11, 0x11, 1)
        val filter = playback.create(Filter::class.java)
        val pendingNotifications = mutableListOf<Runnable>()
        private val cas = CasController()

        init {
            FailureMediaCas.Faults.reset()
            set(controller, "inputId", "test")
            set(controller, "sectionExecutor", executor)
            set(controller, "tuneAccepted", true)
            set(controller, "tuneGeneration", 7L)
            set(controller, "tuner", playback.tuner)
            set(controller, "playbackPipeline", playback.pipeline)
            controller.setCasController(cas)
            set(session, "currentService", key)
            set(session, "currentGeneration", 7L)
            set(session, "playbackState", PlaybackStartState.Idle)
            set(session, "tunerController", controller)
            set(session, "aribSiEngine", engine)
            for (name in listOf("captionController", "superimposeController")) {
                ReflectionHelpers.getField<AribCaptionController>(session, name).close()
            }
            val sessionType = android.media.tv.TvInputService.Session::class.java
            sessionType
                .getDeclaredField("mPendingActions")
                .apply { isAccessible = true }
                .set(session, pendingNotifications)
            FailureTuner.nextFilter = filter
            FailureTuner.sectionFilterCount = 16
            engine.setDiscoveryProfile(com.maleicacid.tvinput.aribsi.SiDiscoveryProfile.ISDB_T)
        }

        fun ingestInitialTables() {
            ingest(0, "00b00d0011c100000001e1004521f9b6")
            ingest(0x11, "42f0180011c100000011000001fc80074805010002543154467096")
            ingest(0x10, "40b01c0011c10000f004fe020300f00b00110011f005410300010112f079a1")
        }

        fun ingestPmt() = ingest(0x100, "02b0170001c10000e101f0001be101f0000fe102f0009e28c6dd")

        fun ingest(
            pid: Int,
            hex: String,
        ) {
            val bytes = hex.chunked(2).map { it.toInt(16).toByte() }.toByteArray()
            check(engine.ingestSection(TsPid(pid), bytes).status == com.maleicacid.tvinput.aribsi.SiStatus.OK)
        }

        fun decision() =
            com.maleicacid.tvinput.aribsi.ServicePolicyEvaluator
                .evaluateLive(engine.livePlaybackSnapshot(), key)

        fun refresh() {
            MaleicacidLiveSession::class.java
                .getDeclaredMethod("refreshDynamicSiAndCasFilters")
                .apply { isAccessible = true }
                .invoke(session)
        }

        fun state() =
            MaleicacidLiveSession::class.java
                .getDeclaredField("playbackState")
                .apply { isAccessible = true }
                .get(session)

        fun dynamicPids(name: String) =
            TunerController::class.java
                .getDeclaredField(name)
                .apply { isAccessible = true }
                .get(controller) as Set<*>

        fun set(
            target: Any,
            name: String,
            value: Any,
        ) {
            target.javaClass
                .getDeclaredField(name)
                .apply { isAccessible = true }
                .set(target, value)
        }

        override fun close() {
            try {
                controller.closeSectionFilter(TsPid(0x100))
                executor.submitControl { cas.close() }.get(5, TimeUnit.SECONDS)
            } finally {
                FailureTuner.nextFilter = null
                engine.close()
                closeOwner(executor)
                PlaybackPipeline::class.java
                    .getDeclaredField("executor")
                    .apply { isAccessible = true }
                    .get(playback.pipeline)
                    .let { (it as? java.util.concurrent.ExecutorService)?.shutdownNow() }
                FailureMediaCas.Faults.reset()
            }
        }
    }

    // 恒等写像ではなく、本番候補loop・実tune拒否・typed scan終端を通す。
    @Suppress("LongMethod")
    @Test(timeout = 60_000)
    fun synchronousTuneFailureStopsRemainingInitialScanCandidates() {
        val executor = ControllerSerialExecutor("scan同期選局拒否試験")
        val fixture = executor.submitControl { Fixture(false, false, failCleanup = false) }.get(5, TimeUnit.SECONDS)
        val controller = fixture.create(TunerController::class.java)
        val scan = fixture.create(ChannelScanController::class.java)
        val engine =
            com.maleicacid.tvinput.aribsi
                .AribSiEngine(android.content.ContextWrapper(null))

        fun set(
            target: Any,
            name: String,
            value: Any,
        ) {
            target.javaClass
                .getDeclaredField(name)
                .apply { isAccessible = true }
                .set(target, value)
        }
        set(controller, "sectionExecutor", executor)
        set(controller, "inputId", "input.test")
        set(controller, "playbackPipeline", fixture.pipeline)
        // Tuner境界は利用不可を同期返却する。実tuneForScan経路を差し替えない。
        set(scan, "engine", engine)
        set(scan, "ingestController", SectionIngestController(engine))
        set(scan, "tunerController", controller)
        set(scan, "cancelled", AtomicBoolean(false))
        set(scan, "scanGenerationFence", ChannelScanController.ScanGenerationFence())
        set(
            scan,
            "tvProviderWriter",
            TvProviderWriter(
                "input.test",
                object : TvProviderWriter.ChannelStore {
                    // 標準整形後に残る型付きstore契約の宣言だけ行長を許容する。
                    @Suppress("MaxLineLength")
                    override fun indexExistingChannelIds(
                        keys: Set<ServiceKey>,
                        satelliteServices: MutableSet<ServiceKey>?,
                    ): Result<Map<ServiceKey, Long>> = Result.success(emptyMap())

                    override fun insertChannel(values: ContentValues): Result<Long?> = Result.success(null)

                    override fun updateChannel(
                        channelId: Long,
                        values: ContentValues,
                    ): Result<Int> = Result.success(0)
                },
                testOnly = true,
            ),
        )
        val candidates = JapanIsdbScanPlan.defaultInitialScan().take(3)
        try {
            val result = scan.startInitialScan(candidates)
            val terminal = result.terminal.outcome
            check(terminal == ChannelScanController.ScanTerminalOutcome.TUNE_REJECTED) { result.toString() }
            check(result.scanned == 1 && result.successfulCandidates == 0 && result.published == 0)
            check(result.diagnostics.single().candidate == candidates.first())
        } finally {
            engine.close()
            closeOwner(executor)
        }
    }

    // 同一ownerの初期化・実資源停止・失敗保持を一続きの反例で検査する。
    @Suppress("LongMethod")
    @Test(timeout = 60_000)
    fun acceptedTuneFailureFencesOldPlaybackAndRetainsCleanupDespiteNotificationFailure() {
        val controllerExecutor = ControllerSerialExecutor("accepted-tune-controller-test")
        val sessionExecutor = LifecycleSerialExecutor("accepted-tune-session-test")
        val fixture = controllerExecutor.submitControl<Fixture> { Fixture(false, false) }.get(5, TimeUnit.SECONDS)
        try {
            val controller = fixture.create(TunerController::class.java)
            val session = fixture.create(MaleicacidLiveSession::class.java)

            fun set(
                target: Any,
                name: String,
                value: Any,
            ) {
                target.javaClass
                    .getDeclaredField(name)
                    .apply { isAccessible = true }
                    .set(target, value)
            }
            set(controller, "sectionExecutor", controllerExecutor)
            set(controller, "playbackPipeline", fixture.pipeline)
            set(controller, "tuneAccepted", true)
            set(controller, "currentTune", fixture.channel)
            val released = ReflectionHelpers.getField<AtomicBoolean>(session, "releaseOnce")
            set(session, "sessionExecutor", sessionExecutor)
            set(session, "tunerController", controller)
            set(session, "playbackState", fixture.state)
            // Framework通知失敗を注入し、別のplayback解放失敗とともに保持されることを検査する。
            android.media.tv.TvInputService.Session::class.java
                .getDeclaredField("mPendingActions")
                .apply {
                    isAccessible = true
                }.set(
                    session,
                    object : ArrayList<Runnable>() {
                        override fun add(element: Runnable): Boolean = error("注入したフレームワーク通知失敗")
                    },
                )
            val engine =
                com.maleicacid.tvinput.aribsi
                    .AribSiEngine(android.content.ContextWrapper(null))
            val parser =
                engine.javaClass
                    .getDeclaredField("nativeParser")
                    .apply { isAccessible = true }
                    .get(engine) as com.maleicacid.tvinput.aribsi.NativeAribSiParser
            parser.close()
            set(parser, "handle", Long.MAX_VALUE)
            set(session, "aribSiEngine", engine)
            val primary = checkNotNull(runCatching { engine.reset() }.exceptionOrNull())
            check(primary is com.maleicacid.tvinput.aribsi.NativeParserCleanupException)
            val handler =
                MaleicacidLiveSession::class.java
                    .getDeclaredMethod(
                        "handleAcceptedTuneFailure",
                        android.net.Uri::class.java,
                        Throwable::class.java,
                    ).apply { isAccessible = true }
            sessionExecutor.callControl(5_000L) {
                handler.invoke(session, android.net.Uri.parse("content://android.media.tv/channel/2"), primary)
            }
            check(released.get())
            check(
                !controller.javaClass
                    .getDeclaredField("tuneAccepted")
                    .apply { isAccessible = true }
                    .getBoolean(controller),
            )
            check(fixture.pipeline.currentPlaybackGenerationForTest() != 7L)
            check(fixture.cleanup.hasPending)
            check(primary.suppressed.size >= 2)
            val pending =
                MaleicacidLiveSession::class.java
                    .getDeclaredField("releaseCleanup")
                    .apply { isAccessible = true }
                    .get(session) as ResourceCleanup
            check(pending.hasPending)
            check(!sessionExecutor.isShutdown)
            check(!session.onTune(android.net.Uri.parse("content://android.media.tv/channel/3")))
            set(parser, "handle", 0L)
            android.media.tv.TvInputService.Session::class.java
                .getDeclaredField("mPendingActions")
                .apply {
                    isAccessible = true
                }.set(session, arrayListOf<Runnable>())
        } finally {
            fixture.rejectRelease = false
            runCatching { fixture.pipeline.release() }
            check(!fixture.cleanup.hasPending)
            closeOwner(controllerExecutor)
            closeOwner(sessionExecutor)
        }
    }

    @Test(timeout = 60_000)
    fun releaseRetainsOwnerWhenDiscardedInputReleaseFailsThenCompletesOnRetry() {
        val fixture = Fixture(false, false, false)
        val executor = LifecycleSerialExecutor("未実行event解放試験")
        fixture.set("executor", executor)
        val started = java.util.concurrent.CountDownLatch(1)
        val unblock = java.util.concurrent.CountDownLatch(1)
        val firstDone = java.util.concurrent.CountDownLatch(1)
        val retryDone = java.util.concurrent.CountDownLatch(1)
        var attempts = 0
        val activePipelines =
            ChannelScanManager::class.java
                .getDeclaredField("activePlaybackPipelines")
                .apply { isAccessible = true }
                .get(ChannelScanManager) as java.util.concurrent.atomic.AtomicInteger
        val baseline = activePipelines.get()
        val registration =
            PlaybackPipeline::class.java
                .getDeclaredField("resourceActivityReported")
                .apply { isAccessible = true }
        ChannelScanManager.registerPlaybackPipeline()
        fixture.set("resourceActivityReported", true)
        try {
            executor.executeControl {
                started.countDown()
                unblock.await()
            }
            check(started.await(5, TimeUnit.SECONDS))
            executor.executeCallback(
                isReleased = { false },
                onFailure = { throw it },
                onDiscard = {
                    fixture.cleanup.release("未実行MediaEvent") {
                        attempts++
                        check(attempts > 1) { "MediaEvent解放失敗" }
                    }
                },
            ) { error("release後に未実行入力を処理しました") }
            executor.executeControl {
                runCatching { fixture.pipeline.release() }
                firstDone.countDown()
            }
            unblock.countDown()
            check(firstDone.await(5, TimeUnit.SECONDS))
            check(attempts == 1 && fixture.cleanup.hasPending && !executor.isShutdown)
            check(activePipelines.get() == baseline + 1 && registration.getBoolean(fixture.pipeline))
            executor.executeControl {
                runCatching { fixture.pipeline.release() }
                retryDone.countDown()
            }
            check(retryDone.await(5, TimeUnit.SECONDS))
            check(attempts == 2 && !fixture.cleanup.hasPending && executor.isShutdown)
            check(activePipelines.get() == baseline && !registration.getBoolean(fixture.pipeline))
        } finally {
            if (registration.getBoolean(fixture.pipeline)) ChannelScanManager.unregisterPlaybackPipeline(null)
            unblock.countDown()
            closeOwner(executor)
        }
    }

    @Test(timeout = 60_000)
    fun mediaArrayFailureReleasesOnlyUnprocessedInputsAndRetainsReleaseFailure() {
        val fixture = Fixture(false, false, false)
        val executor = LifecycleSerialExecutor("複数MediaEvent失敗試験")
        fixture.set("executor", executor)
        val filter = fixture.create(Filter::class.java)
        val events = Array(6) { fixture.create(MediaEvent::class.java) }
        Shadow.extract<FailureMediaEvent>(events[1]).rejectRead = true
        events
            .drop(
                2,
            ).forEach { Shadow.extract<FailureMediaEvent>(it).rejectRelease = true }
        FailureTuner.nextFilter = filter
        try {
            executor.callControl(5_000L) {
                fixture.invoke("createAndStartAvFilter", fixture.tuner, fixture.selection.audio!!, true)
            }
            fixture.set("audioFilter", filter)
            Shadow.extract<FailureFilter>(filter).rejectClose = true
            val failed = java.util.concurrent.CountDownLatch(1)
            fixture.set("onVideoUnavailable", { _: PlaybackPipeline.PlaybackUnavailable -> failed.countDown() })
            check(Shadow.extract<FailureFilter>(filter).deliver(Array<FilterEvent>(events.size) { events[it] }) == true)
            check(failed.await(5, TimeUnit.SECONDS))
            executor.callControl(5_000L, cleanup = true) {
                check(events.take(2).all { Shadow.extract<FailureMediaEvent>(it).releases == 1 })
                check(events.drop(2).all { Shadow.extract<FailureMediaEvent>(it).releases >= 1 })
                check(fixture.cleanup.hasPending)
                val pending = ResourceCleanup::class.java.getDeclaredField("pending").apply { isAccessible = true }
                val retained = (pending.get(fixture.cleanup) as List<*>).size
                check(retained == 5)
                repeat(100) {
                    val delivered =
                        Shadow.extract<FailureFilter>(filter).deliver(Array<FilterEvent>(events.size) { events[it] })
                    check(!delivered)
                }
                check((pending.get(fixture.cleanup) as List<*>).size == retained)
                events
                    .drop(
                        2,
                    ).forEach {
                        Shadow.extract<FailureMediaEvent>(it).rejectRelease = false
                    }
                Shadow.extract<FailureFilter>(filter).rejectClose = false
                fixture.cleanup.retry()
                fixture.cleanup.requireComplete()
                check(
                    Shadow.extract<FailureMediaEvent>(events[0]).releases == 1 &&
                        Shadow.extract<FailureMediaEvent>(events[1]).releases == 1,
                )
                check(!fixture.cleanup.hasPending)
            }
        } finally {
            FailureTuner.nextFilter = null
            closeOwner(executor)
        }
    }

    // 実consume入口が旧sync/世代をmap変更より先に拒否することを検査する。
    @Suppress("LongMethod")
    @Test(timeout = 60_000)
    fun delayedAudioConsumeCannotReleaseReassignedOutputAndIdsDoNotWrapWithinSync() {
        val fixture = Fixture(false, false, failCleanup = false)
        val oldSync = fixture.create(MediaSync::class.java)
        val currentSync = fixture.create(MediaSync::class.java)
        fixture.set("mediaSync", currentSync)
        fixture.set("nextAudioBufferId", Int.MAX_VALUE - 1)
        check(fixture.invoke("allocateAudioBufferId") == Int.MAX_VALUE)
        check(runCatching { fixture.invoke("allocateAudioBufferId") }.isFailure)
        // 新syncではID空間を再開できる。旧sync callbackは現在の同じIDへ到達しない。
        fixture.set("nextAudioBufferId", 0)
        val id = fixture.invoke("allocateAudioBufferId") as Int
        check(id == 1)
        val outputType = PlaybackPipeline::class.java.declaredClasses.single { it.simpleName == "AudioOutput" }
        // 正規生成した出力に返却拒否を注入し、遅着callbackが触れたかを直接数える。
        val codec = MediaCodec.createByCodecName("failure.codec")
        val native = Shadow.extract<FailureCodec>(codec)
        native.rejectOutputRelease = true
        val output =
            outputType.declaredConstructors.single().apply { isAccessible = true }.newInstance(
                codec,
                AtomicReference<MediaCodec.CodecException?>(),
                0,
                ReflectionHelpers.callConstructor(MediaCodec.OutputFrame::class.java),
                ReflectionHelpers.callConstructor(MediaCodec.LinearBlock::class.java),
                java.nio.ByteBuffer.allocate(1),
                1,
                0L,
            )
        val outstanding = linkedMapOf(id to output)
        fixture.set("outstandingAudioOutputs", outstanding)
        fixture.invoke("onAudioBufferConsumedOnPlaybackExecutor", oldSync, 6L, id)
        fixture.invoke("onAudioBufferConsumedOnPlaybackExecutor", currentSync, 6L, id)
        check(outstanding[id] === output && native.outputReleaseAttempts == 0)
        fixture.invoke("onAudioBufferConsumedOnPlaybackExecutor", currentSync, 7L, id)
        // 現callbackだけが返却を試み、拒否後のPCM参照は親Codecの解放まで保持する。
        check(outstanding[id] === output && native.outputReleaseAttempts == 1)
        fixture.cleanup.retry()
        fixture.cleanup.requireComplete()
        check(native.outputReleaseAttempts == 1)
        codec.release()
    }

    // 本番callback/readから実JNIまで、正常集合・有限飽和・retune失効を同じfixtureで検査する。
    @Suppress("LongMethod")
    @Test(timeout = 60_000)
    fun sectionCallbackBurstCompletesSiAndReportsFiniteAdmissionLoss() {
        val executor = ControllerSerialExecutor("section burst試験", maxPendingDataTasks = 16)
        val fixture = executor.submitControl { Fixture(false, false, failCleanup = false) }.get(5, TimeUnit.SECONDS)
        val controller = fixture.create(TunerController::class.java)
        val engine =
            com.maleicacid.tvinput.aribsi
                .AribSiEngine(android.content.ContextWrapper(null))
        val ingest =
            com.maleicacid.tvinput.aribsi
                .SectionIngestController(engine)
        var releaseOwner = java.util.concurrent.CountDownLatch(1)

        fun set(
            name: String,
            value: Any,
        ) {
            TunerController::class.java
                .getDeclaredField(name)
                .apply { isAccessible = true }
                .set(controller, value)
        }

        fun holdOwner(): java.util.concurrent.CountDownLatch {
            val started = java.util.concurrent.CountDownLatch(1)
            releaseOwner = java.util.concurrent.CountDownLatch(1)
            executor.executeControl {
                started.countDown()
                check(releaseOwner.await(5, TimeUnit.SECONDS))
            }
            check(started.await(5, TimeUnit.SECONDS))
            return releaseOwner
        }
        val eventConstructor =
            android.media.tv.tuner.filter.SectionEvent::class.java
                .getDeclaredConstructor(
                    Int::class.javaPrimitiveType,
                    Int::class.javaPrimitiveType,
                    Int::class.javaPrimitiveType,
                    Long::class.javaPrimitiveType,
                ).apply { isAccessible = true }

        fun deliver(
            filter: Filter,
            hex: Array<String>,
        ) {
            val payloads = hex.map { h -> h.chunked(2).map { it.toInt(16).toByte() }.toByteArray() }
            Shadow.extract<FailureFilter>(filter).sectionPayloads = payloads.toTypedArray()
            Shadow.extract<FailureFilter>(filter).reads = 0
            val events = payloads.map { bytes -> eventConstructor.newInstance(0, 0, 0, bytes.size.toLong()) }
            val before = System.nanoTime()
            check(
                FailureFilter::class.java
                    .getMethod("deliver", Array<android.media.tv.tuner.filter.FilterEvent>::class.java)
                    .invoke(Shadow.extract<FailureFilter>(filter), events.toTypedArray()) == true,
            )
            check(TimeUnit.NANOSECONDS.toMillis(System.nanoTime() - before) < 1_000L)
        }
        val pat0 = "00b00d0011c100000001e1004521f9b6"
        val pat1 = "00b00d0011c100000001e1004521f9b6"
        val filters = linkedMapOf<Int, Filter>()
        try {
            set("inputId", "test")
            set("sectionExecutor", executor)
            set("tuneAccepted", true)
            set("tuneGeneration", 7L)
            set("tuner", fixture.tuner)
            set("sectionIngestController", ingest)
            set("dynamicPmtPids", linkedSetOf(TsPid(0x100)))
            FailureTuner.sectionFilterCount = 16
            for (pid in listOf(0, 0x10, 0x11, 0x100)) {
                val filter = fixture.create(Filter::class.java)
                FailureTuner.nextFilter = filter
                check(controller.openSectionFilter(TsPid(pid), 7L).isOpen)
                filters[pid] = filter
            }
            val received = java.util.concurrent.CountDownLatch(5)
            controller.setOnSectionIngestedCallback { _, _, _ -> received.countDown() }
            val owner = holdOwner()
            deliver(filters.getValue(0), arrayOf(pat0, pat1))
            deliver(filters.getValue(0x10), arrayOf("40b01c0011c10000f004fe020300f00b00110011f005410300010112f079a1"))
            deliver(filters.getValue(0x11), arrayOf("42f0180011c100000011000001fc80074805010002543154467096"))
            deliver(filters.getValue(0x100), arrayOf("02b0170001c10000e101f0001be101f0000fe102f0009e28c6dd"))
            check(ingest.inputDeliveryLossCount == 0)
            owner.countDown()
            check(received.await(5, TimeUnit.SECONDS))
            check(ingest.diagnostics().sumOf { it.acceptedCount } == 5)
            check(engine.pmtPidsForSectionFilters() == setOf(TsPid(0x100)))
            check(
                com.maleicacid.tvinput.aribsi.ServicePolicyEvaluator
                    .evaluateLive(engine.livePlaybackSnapshot(), ServiceKey(0x11, 0x11, 1))
                    .registrationReady,
            )
            val saturated = java.util.concurrent.CountDownLatch(16)
            controller.setOnSectionIngestedCallback { _, _, _ -> saturated.countDown() }
            val stalled = holdOwner()
            deliver(filters.getValue(0), Array(17) { pat0 })
            stalled.countDown()
            controller.currentGeneration()
            check(ingest.inputDeliveryLossCount == 1 && ingest.diagnosticSummary().contains("inputDeliveryLoss=1"))
            check(saturated.await(5, TimeUnit.SECONDS))
            val beforeStale = ingest.diagnostics().sumOf { it.acceptedCount }
            val staleOwner = holdOwner()
            deliver(filters.getValue(0), arrayOf(pat1))
            val retune = executor.submitControl { set("tuneGeneration", 8L) }
            staleOwner.countDown()
            retune.get(5, TimeUnit.SECONDS)
            val dataFinished = java.util.concurrent.CountDownLatch(1)
            executor.executeData { dataFinished.countDown() }
            check(dataFinished.await(5, TimeUnit.SECONDS))
            check(ingest.diagnostics().sumOf { it.acceptedCount } == beforeStale)
        } finally {
            releaseOwner.countDown()
            filters.keys.forEach { controller.closeSectionFilter(TsPid(it)) }
            FailureTuner.nextFilter = null
            engine.close()
            closeOwner(executor)
        }
    }

    private class Fixture(
        waiting: Boolean,
        audioOnly: Boolean,
        failCleanup: Boolean = true,
    ) {
        private val resources = mutableListOf<AutoCloseable>()
        private val filters = mutableListOf<Filter>()
        private val events = mutableListOf<MediaEvent>()
        private val threads = mutableListOf<HandlerThread>()
        val pipeline = PlaybackPipeline("test", "failure-test")
        val cleanup = ReflectionHelpers.getField<ResourceCleanup>(pipeline, "resourceCleanup")
        val tuner = Tuner(RuntimeEnvironment.getApplication(), null, 0)
        private val key = ServiceKey(4, 0x4010, 101)
        val channel =
            TunerController.ResolvedChannel(
                null,
                "test",
                key,
                if (audioOnly) 2 else 1,
                "test",
                "1",
                "ISDB_T",
                FrequencyHz(473_000_000L),
                StreamSelector.NONE,
                null,
                null,
            )
        private val video = AribElementaryStream(TsPid(0x101), 0x1b, null, null, null)
        private val audio = AribElementaryStream(TsPid(0x102), 0x0f, null, null, null, codec = "AAC")
        val selection = TunerController.AvStreamSelection(key, TsPid(0x100), if (audioOnly) null else video, audio)
        val signature =
            AvPlaybackSignature(
                key,
                TsPid(0x100),
                selection.video?.elementaryPid,
                selection.video?.streamType,
                audio.elementaryPid,
                audio.streamType,
                true,
                false,
            )
        var state: PlaybackStartState =
            if (waiting) {
                PlaybackStartState.WaitingFirstOutput(signature, 7L)
            } else {
                PlaybackStartState.Started(signature, 7L)
            }
        val failures = mutableListOf<PlaybackPipeline.PlaybackUnavailable>()
        val restarts = mutableListOf<PlaybackPipeline.PlaybackGenerationRestart>()
        var notifications = 0
        var releaseAttempts = 0
        var rejectRelease = failCleanup
        private var resourceOwned = failCleanup

        init {
            activeFixtures += this
            val initialOwner = ReflectionHelpers.getField<LifecycleSerialExecutor>(pipeline, "executor")
            resources += AutoCloseable { initialOwner.shutdownNow() }
            threads += ReflectionHelpers.getField<HandlerThread>(pipeline, "codecCallbackThread")
            threads += ReflectionHelpers.getField<HandlerThread>(pipeline, "videoInputThread")
            threads += ReflectionHelpers.getField<HandlerThread>(pipeline, "videoRenderThread")
            set("playbackGeneration", 7L)
            set("videoAvailableNotified", AtomicBoolean(!waiting))
            set("activeTuner", tuner)
            set("activeChannel", channel)
            set("activeSelection", selection)
            set("audioPathExpected", true)
            set("onVideoUnavailable", { failure: PlaybackPipeline.PlaybackUnavailable ->
                failures += failure
                if (PlaybackStartTransitions.acceptsUnavailable(state, failure.generation)) {
                    state = PlaybackStartTransitions.failCurrentGeneration(state, failure.generation)
                    notifications++
                }
            })
            set("onPlaybackGenerationRestarted", { restart: PlaybackPipeline.PlaybackGenerationRestart ->
                restarts += restart
                MaleicacidLiveSession.acceptPlaybackGenerationRestart(state, restart, { state = it }) {
                    check(state is PlaybackStartState.Failed)
                    notifications++
                }
            })
            if (failCleanup) {
                cleanup.release("失敗注入対象フィルター") {
                    releaseAttempts++
                    if (rejectRelease) error("フィルター閉鎖拒否")
                    resourceOwned = false
                }
            }
        }

        fun checkTerminalCleanupFailure() {
            val failure = failures.single()
            check(failure.reason == PlaybackPipeline.PlaybackUnavailableReason.PLAYBACK_RECOVERY_FAILED)
            check(failure.generation == 7L && failure.detail.contains("失敗注入対象フィルター"))
            check(pipeline.currentPlaybackGenerationForTest() == 8L)
            check(notifications == 1 && state == PlaybackStartState.Failed(signature, 7L))
            check(restarts.isEmpty())
            checkRetainedThenReleased()
        }

        fun checkRetainedThenReleased(expectedFailedAttempts: Int = 2) {
            check(cleanup.hasPending && resourceOwned && releaseAttempts == expectedFailedAttempts) {
                "解放保留=${cleanup.hasPending} 資源所有=$resourceOwned " +
                    "試行回数=$releaseAttempts 期待失敗回数=$expectedFailedAttempts"
            }
            check(field("activeTuner").get(pipeline) == null && field("activeChannel").get(pipeline) == null)
            rejectRelease = false
            pipeline.stop()
            check(!cleanup.hasPending && !resourceOwned && releaseAttempts == expectedFailedAttempts + 1)
        }

        fun set(
            name: String,
            value: Any?,
        ) {
            field(name).set(pipeline, value)
        }

        // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
        @Suppress("MaxLineLength")
        private fun field(name: String) = PlaybackPipeline::class.java.getDeclaredField(name).apply { isAccessible = true }

        // 具体的な所有型ごとの正規生成と解放を同じfixtureに保持する。
        @Suppress("CyclomaticComplexMethod", "LongMethod")
        fun <T> create(type: Class<T>): T {
            val context = RuntimeEnvironment.getApplication()
            val value: Any =
                when (type) {
                    TunerController::class.java -> {
                        TunerController(context, "failure-test").also {
                            resources += it
                            resources += ReflectionHelpers.getField<PlaybackPipeline>(it, "playbackPipeline")
                            val owner = ReflectionHelpers.getField<ControllerSerialExecutor>(it, "sectionExecutor")
                            resources += AutoCloseable { owner.shutdownNow() }
                        }
                    }

                    MaleicacidLiveSession::class.java -> {
                        MaleicacidLiveSession(context, context, "failure-test", "failure-test").also {
                            resources += AutoCloseable { it.onRelease() }
                            resources += ReflectionHelpers.getField<TunerController>(it, "tunerController")
                            val engine =
                                ReflectionHelpers.getField<AribSiEngine>(it, "aribSiEngine")
                            resources += engine
                            val owner = ReflectionHelpers.getField<LifecycleSerialExecutor>(it, "sessionExecutor")
                            resources += AutoCloseable { owner.shutdownNow() }
                        }
                    }

                    ChannelScanController::class.java -> {
                        val engine =
                            com.maleicacid.tvinput.aribsi
                                .AribSiEngine(context)
                        resources += engine
                        ChannelScanController(context, "failure-test", engine, ScanPurpose.SETUP_SCAN).also {
                            resources += it
                            resources += ReflectionHelpers.getField<TunerController>(it, "tunerController")
                        }
                    }

                    AribCaptionController::class.java -> {
                        AribCaptionController(CaptionOverlayView(context), { null }).also {
                            resources += it
                        }
                    }

                    Filter::class.java -> {
                        ReflectionHelpers.callConstructor(
                            Filter::class.java,
                            ReflectionHelpers.ClassParameter.from(Long::class.javaPrimitiveType, 1L),
                        )
                    }

                    MediaSync::class.java -> {
                        MediaSync().also { resources += AutoCloseable { it.release() } }
                    }

                    MediaEvent::class.java -> {
                        MediaEvent::class.java.declaredConstructors
                            .single { it.parameterCount == 15 }
                            .apply { isAccessible = true }
                            .newInstance(
                                0,
                                false,
                                0L,
                                false,
                                0L,
                                1L,
                                -1L,
                                null,
                                false,
                                0L,
                                0,
                                false,
                                0,
                                null,
                                emptyList<Any>(),
                            )
                    }

                    else -> {
                        error("未対応の試験構成型: ${type.name}")
                    }
                }
            if (value is Filter) filters += value
            if (value is MediaEvent) events += value
            return type.cast(value)
        }

        fun close() {
            rejectRelease = false
            FailureMediaCas.Faults.reset()
            filters.forEach { Shadow.extract<FailureFilter>(it).rejectClose = false }
            events.forEach { Shadow.extract<FailureMediaEvent>(it).rejectRelease = false }
            val failures = mutableListOf<Throwable>()
            (listOf<AutoCloseable>(pipeline) + resources).forEach { resource ->
                runCatching { resource.close() }.exceptionOrNull()?.let(failures::add)
            }
            threads.forEach { it.quitSafely() }
            threads.forEach { it.join(5_000) }
            check(threads.none { it.isAlive }) { "試験用コールバックスレッドが終了していません" }
            check(failures.isEmpty()) { failures.joinToString { it.stackTraceToString() } }
        }

        companion object {
            private val activeFixtures = java.util.concurrent.CopyOnWriteArrayList<Fixture>()

            fun closeAll() {
                val failures = mutableListOf<Throwable>()
                activeFixtures.asReversed().forEach { fixture ->
                    runCatching { fixture.close() }.exceptionOrNull()?.let(failures::add)
                }
                activeFixtures.clear()
                check(failures.isEmpty()) { failures.joinToString { it.stackTraceToString() } }
            }
        }

        // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
        @Suppress("MaxLineLength")
        fun invoke(
            name: String,
            vararg args: Any,
        ): Any? {
            val method = PlaybackPipeline::class.java.declaredMethods.single { it.name == name || it.name.startsWith("$name-") }
            method.isAccessible = true
            return method.invoke(pipeline, *args)
        }
    }
}
