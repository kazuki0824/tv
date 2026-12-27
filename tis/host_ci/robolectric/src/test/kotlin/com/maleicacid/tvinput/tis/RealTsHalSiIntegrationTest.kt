// テストの入力・期待値と試験専用の入出力形式を具体値で照合する。
@file:Suppress("MagicNumber")

package com.maleicacid.tvinput.tis

import android.content.ContentProvider
import android.content.ContentUris
import android.content.ContentValues
import android.content.Context
import android.content.ContextWrapper
import android.content.pm.ProviderInfo
import android.database.MatrixCursor
import android.graphics.SurfaceTexture
import android.media.tv.ITvInputManager
import android.media.tv.TvContentRating
import android.media.tv.TvContract
import android.media.tv.TvInputManager
import android.media.tv.TvTrackInfo
import android.media.tv.tuner.Tuner
import android.media.tv.tuner.filter.Filter
import android.media.tv.tuner.frontend.OnTuneEventListener
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.view.Surface
import androidx.test.core.app.ApplicationProvider
import com.maleicacid.tvinput.aribsi.AribComponentProjectionPolicy
import com.maleicacid.tvinput.aribsi.AribEvent
import com.maleicacid.tvinput.aribsi.AribParentalRating
import com.maleicacid.tvinput.aribsi.AribProgramSource
import com.maleicacid.tvinput.aribsi.AribRatingMapper
import com.maleicacid.tvinput.aribsi.AribService
import com.maleicacid.tvinput.aribsi.AribSiEngine
import com.maleicacid.tvinput.aribsi.BroadcastSystem
import com.maleicacid.tvinput.aribsi.CaDescriptorScope
import com.maleicacid.tvinput.aribsi.EitInstanceState
import com.maleicacid.tvinput.aribsi.LivePlaybackSnapshot
import com.maleicacid.tvinput.aribsi.NativeAribCaptionFactParser
import com.maleicacid.tvinput.aribsi.NativeSiException
import com.maleicacid.tvinput.aribsi.ProgramPublishSnapshot
import com.maleicacid.tvinput.aribsi.ProviderDataBridge
import com.maleicacid.tvinput.aribsi.SectionIngestController
import com.maleicacid.tvinput.aribsi.ServiceListBuilder
import com.maleicacid.tvinput.aribsi.ServicePolicyEvaluator
import com.maleicacid.tvinput.aribsi.SiDiscoveryProfile
import com.maleicacid.tvinput.aribsi.SiStatus
import com.maleicacid.tvinput.aribsi.generated.CurrentPatPmtPid
import com.maleicacid.tvinput.common.LogTags
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.common.TsPid
import com.maleicacid.tvinput.db.ProgramRecord
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows
import org.robolectric.annotation.Config
import org.robolectric.annotation.Implementation
import org.robolectric.annotation.Implements
import org.robolectric.annotation.RealObject
import org.robolectric.shadow.api.Shadow
import org.robolectric.shadows.ShadowContentResolver
import org.robolectric.shadows.ShadowLog
import org.robolectric.shadows.ShadowSystemClock
import org.robolectric.util.ReflectionHelpers
import java.io.File
import java.lang.reflect.Proxy
import java.nio.ByteBuffer
import java.time.Duration
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.FutureTask
import java.util.concurrent.Semaphore
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong
import java.util.concurrent.atomic.AtomicReference

@RunWith(RobolectricTestRunner::class)
@Config(
    sdk = [35],
    instrumentedPackages = ["com.maleicacid.tvinput.aribsi.SectionIngestController"],
    shadows = [
        TunerFrontendLeaseTransitionTest.NativeTuner::class,
        TunerFrontendLeaseTransitionTest.NativeTrm::class,
        TunerFrontendLeaseTransitionTest.NativeFilter::class,
        RealTsHalSiIntegrationTest.PatLookupBoundary::class,
    ],
)
// 同じ録画のHAL入力・SI・Provider検証でFilterと入出力形式を共有する。
@Suppress("LargeClass")
class RealTsHalSiIntegrationTest {
    // Rust JNIの未対応PID/table通知値。製品の公開定数を試験のために復活させない。
    private val ignoredUnsupportedPidOrTable = 1

    @Config(shadows = [PlaybackStartupCleanupTest.NativeMediaSync::class])
    @Test(timeout = 60000)
    fun realTsProducesServiceAndProgramFacts() {
        val directory = File(checkNotNull(System.getProperty("realTs.fixtureDirectory")))
        val expected = JSONObject(File(directory, "expected.json").readText())
        val input = File(directory, expected.getString("fixture"))
        assertEquals(expected.getLong("size_bytes"), input.length())
        assertEquals(expected.getString("sha256"), sha256(input.readBytes()))
        val partialPf = expected.getJSONObject("partial_reception_pf_reference")
        val references = objects(expected.getJSONArray("section_reference")) + partialPf
        val scheduleReference = JSONObject().put("pid", TsPid.EIT.value).put("table_id", 0x50).put("section_count", 38)
        val (schedule, sections) =
            runHal(input, expected, references + scheduleReference).partition {
                it.pid == TsPid.EIT.value && it.bytes.first().toInt() == 0x50
            }
        verifySections(sections, references)
        verifyLiveStartupBeforeSdt(sections, expected, SiDiscoveryProfile.ISDB_T)
        verifyLiveStartupBeforeSdt(sections, expected, SiDiscoveryProfile.BS)
        verifySessionStartsBeforeSdt(sections, expected)
        verifyLiveProgramPublication(sections, schedule, expected)
    }

    // 実TSのPAT・NIT actual・PMTだけを投入し、SDTを待つ公開と再生開始の条件を分ける。
    private fun verifyLiveStartupBeforeSdt(
        sections: List<RealTsSection>,
        expected: JSONObject,
        profile: Int,
    ) {
        val onid = expected.getInt("original_network_id")
        val tsid = expected.getInt("transport_stream_id")
        val sid = expected.getInt("selected_service_id")
        val key = ServiceKey(onid, tsid, sid)
        val context = ApplicationProvider.getApplicationContext<Context>()
        AribSiEngine(context).use { engine ->
            engine.setDiscoveryProfile(profile)
            val ingest = SectionIngestController(engine)
            sections.filter { it.pid == 0 || (it.pid == 16 && it.bytes.first().toInt() == 0x40) }.forEach {
                val bytes =
                    if (it.pid == TsPid.NIT.value && profile == SiDiscoveryProfile.BS) asBsNit(it.bytes) else it.bytes
                assertEquals(SiStatus.OK, ingest.onSection(TsPid(it.pid), bytes).status)
            }
            val waiting = engine.publicationSnapshotReader().invoke()
            assertEquals(false, waiting.semanticFactsByServiceKey[key]?.onlySdtActualMissing)
            assertFalse(ServicePolicyEvaluator.evaluateLive(waiting, key).liveInputReady)
            val pmtPid = checkNotNull(waiting.pmtPids[key])
            val pmt = sections.first { it.pid == pmtPid.value }
            assertEquals(SiStatus.OK, ingest.onSection(pmtPid, pmt.bytes).status)
            val ready = engine.publicationSnapshotReader().invoke()
            val early = ServicePolicyEvaluator.evaluateLive(ready, key)
            assertTrue(early.reasons.toString(), early.liveInputReady)
            assertTrue(early.casDecisionReady)
            assertFalse(early.registrationReady)
            assertFalse(ServicePolicyEvaluator.evaluateLive(ready, ServiceKey(onid + 1, tsid, sid)).liveInputReady)
            assertFalse(ServicePolicyEvaluator.evaluateLive(ready, ServiceKey(onid, tsid + 1, sid)).liveInputReady)
            val current = checkNotNull(ready.semanticFactsByServiceKey[key])
            assertTrue(current.onlySdtActualMissing)
            val protected = ready.copy(semanticFactsByServiceKey = mapOf(key to current.copy(requiresCas = true)))
            val protectedDecision = ServicePolicyEvaluator.evaluateLive(protected, key)
            assertFalse(protectedDecision.livePlaybackEligible(casLinkageReady = false))
            assertEquals(SiStatus.OK, ingest.onSection(pmtPid, withShortCaDescriptor(pmt.bytes)).status)
            assertFalse(ServicePolicyEvaluator.evaluateLive(engine.liveControlSnapshot(key), key).casDecisionReady)
            if (profile == SiDiscoveryProfile.BS) {
                val nit = sections.first { it.pid == TsPid.NIT.value && it.bytes.first().toInt() == 0x40 }.bytes
                verifyEarlyStartupUsesCurrentNit(ingest, engine, key, nit)
            }
        }
    }

    private fun verifyEarlyStartupUsesCurrentNit(
        ingest: SectionIngestController,
        engine: AribSiEngine,
        key: ServiceKey,
        previous: ByteArray,
    ) {
        val other = satelliteNitService(previous, key, table = 0x41, serviceId = key.serviceId, type = 0x0c)
        assertEquals(SiStatus.OK, ingest.onSection(TsPid.NIT, other).status)
        assertTrue(ServicePolicyEvaluator.evaluateLive(engine.liveControlSnapshot(key), key).liveInputReady)
        val replacement = satelliteNitService(previous, key, table = 0x40, serviceId = key.serviceId + 2, type = 1)
        assertEquals(SiStatus.OK, ingest.onSection(TsPid.NIT, replacement).status)
        val missing = engine.publicationSnapshotReader().invoke()
        assertFalse(ServicePolicyEvaluator.evaluateLive(missing, key).liveInputReady)
        assertNull(missing.semanticFactsByServiceKey[key]?.serviceType)
        assertFalse(missing.semanticFactsByServiceKey[key]?.onlySdtActualMissing == true)
        assertEquals(SiStatus.OK, ingest.onSection(TsPid.NIT, other).status)
        assertFalse(ServicePolicyEvaluator.evaluateLive(engine.liveControlSnapshot(key), key).liveInputReady)
    }

    private fun satelliteNitService(
        previous: ByteArray,
        key: ServiceKey,
        table: Int,
        serviceId: Int,
        type: Int,
    ): ByteArray {
        val networkLow = if (table == 0x41) (previous[4] + 1).toByte() else previous[4]
        val version = (((previous[5] + 2) and 0x3e) or 0xc1).toByte()
        val tsid = key.transportStreamId
        val onid = key.originalNetworkId
        val section =
            byteArrayOf(
                table.toByte(),
                0xf0.toByte(),
                0x1c,
                previous[3],
                networkLow,
                version,
                0,
                0,
                0xf0.toByte(),
                4,
                0xfe.toByte(),
                2,
                2,
                1,
                0xf0.toByte(),
                11,
                (tsid ushr 8).toByte(),
                tsid.toByte(),
                (onid ushr 8).toByte(),
                onid.toByte(),
                0xf0.toByte(),
                5,
                0x41,
                3,
                (serviceId ushr 8).toByte(),
                serviceId.toByte(),
                type.toByte(),
            ) + ByteArray(4)
        writeSectionCrc(section)
        return section
    }

    // 同じ録画から先行PIDだけを作り、新世代でのPAT・PMT受理と実Filterの寿命を通す。
    @Suppress("LongMethod")
    @Test(timeout = 60000)
    fun sameTransportWarmsPmtOnlyAfterFreshPat() {
        val directory = File(checkNotNull(System.getProperty("realTs.fixtureDirectory")))
        val expected = JSONObject(File(directory, "expected.json").readText())
        val wanted = setOf(0, 16, 17, 257, 258)
        val references = objects(expected.getJSONArray("section_reference")).filter { it.getInt("pid") in wanted }
        val sections = runHal(File(directory, expected.getString("fixture")), expected, references)
        val service = ServiceKey(32739, 32739, 1048)
        val pmtPid = TsPid(257)
        val pat = sections.first { it.pid == 0 }
        val pmt = sections.first { it.pid == pmtPid.value }
        val nextPid = TsPid(258)
        val nextPmt = sections.first { it.pid == nextPid.value }
        val context = ApplicationProvider.getApplicationContext<Context>()
        val provider = LiveProgramProvider(service, includeOtherTransportDetail = true)
        provider.attachInfo(context, ProviderInfo().apply { authority = TvContract.AUTHORITY })
        ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
        AribSiEngine(context).use { engine ->
            val tuner = TunerFrontendLeaseTransitionTest.controller()
            val ingest = SectionIngestController(engine)
            tuner.setSectionIngestController(ingest)
            tuner.setOnTuneEventCallback { _, _ -> }
            TunerFrontendLeaseTransitionTest.NativeTuner.successfulTunes = true
            val owner = ReflectionHelpers.getField<ControllerSerialExecutor>(tuner, "sectionExecutor")

            fun tune(id: Long = 7L): Long =
                tuner
                    .tuneForLive(TvContract.buildChannelUri(id)) {
                        engine.reset()
                        ingest.resetForTune()
                    }.also { check(it.success) { it.message } }
                    .generation

            fun assertNoPmt() {
                assertFalse(pmtPid in filters(tuner))
                assertNull(ingest.registrationForCompletePmt(pmtPid, service.serviceId, pmt.bytes))
            }

            fun seed(generation: Long) {
                replay(tuner, owner, sections.filter { it.pid != pmtPid.value && it.pid != nextPid.value })
                tuner.updatePmtFilters(engine.publicationSnapshotReader().invoke().pmtPidsFor(service), generation)
                replay(tuner, owner, listOf(pmt))
                checkNotNull(ingest.registrationForCompletePmt(pmtPid, service.serviceId, pmt.bytes))
                dispatchTuneEvent(tuner, owner, OnTuneEventListener.SIGNAL_LOCKED)
            }
            try {
                verifyWarmPmtAdmission(tuner, owner, pat, pmtPid) { tune() }
                seed(tune())
                val old = filters(tuner).getValue(pmtPid).single()
                val oldHandle = handles(tuner).getValue(pmtPid)
                val current = tune()
                assertNoPmt()
                replay(tuner, owner, listOf(pat))
                val warm = filters(tuner).getValue(pmtPid).single()
                assertFalse(old === warm)
                deliverStale(tuner, old, oldHandle, pmt)
                awaitIdle(owner)
                assertNull(ingest.registrationForCompletePmt(pmtPid, service.serviceId, pmt.bytes))
                replay(tuner, owner, listOf(pmt))
                checkNotNull(ingest.registrationForCompletePmt(pmtPid, service.serviceId, pmt.bytes))
                assertFalse(
                    engine.serviceRegistrationSnapshot().tableRequirements.any {
                        it.component in setOf("NIT", "SDT") && it.complete
                    },
                )
                seed(current)
                assertTrue(warm === filters(tuner).getValue(pmtPid).single())

                tune()
                replay(tuner, owner, listOf(patWithDifferentService(pat, service.serviceId)))
                assertNoPmt()
                val newerPat = patAtNextVersion(pat)
                val (first, second) = splitPat(newerPat, service.serviceId)
                replay(tuner, owner, listOf(first))
                assertNoPmt()
                replay(tuner, owner, listOf(second))
                assertNoPmt()
                replay(tuner, owner, listOf(newerPat))
                val warmAfterUpdate = filters(tuner).getValue(pmtPid).single()
                replay(tuner, owner, listOf(pat))
                assertTrue(warmAfterUpdate === filters(tuner)[pmtPid]?.singleOrNull())

                val returned = Shadow.extract<TunerFrontendLeaseTransitionTest.NativeFilter>(warmAfterUpdate)
                returned.rejectStop = true
                val missing = patWithDifferentService(patAtNextVersion(newerPat), service.serviceId)
                val (splitFirst, splitLast) = splitPat(missing, 0x1234)
                val invalidSyntax =
                    missing.copy(
                        bytes =
                            missing.bytes.copyOf().apply {
                                this[1] = (this[1].toInt() and 0x7f).toByte()
                                writeSectionCrc(this)
                            },
                    )
                replay(tuner, owner, listOf(splitFirst, splitLast, invalidSyntax))
                assertTrue(warmAfterUpdate === filters(tuner)[pmtPid]?.singleOrNull())
                assertEquals(0, returned.closes)
                val patEvents = AtomicLong()
                tuner.setOnSectionIngestedCallback { pid, _, _ -> if (pid == TsPid.PAT) patEvents.incrementAndGet() }
                replay(tuner, owner, listOf(missing))
                assertNoPmt()
                assertEquals(1L, patEvents.get())
                assertEquals(1, returned.closes)
                assertFalse(pmtPid in handles(tuner))
                val restored = patAtNextVersion(patAtNextVersion(newerPat))
                replay(tuner, owner, listOf(restored))

                val unreturned =
                    Shadow.extract<TunerFrontendLeaseTransitionTest.NativeFilter>(
                        filters(tuner).getValue(pmtPid).single(),
                    )
                unreturned.rejectClose = true
                try {
                    dispatchTuneEvent(tuner, owner, OnTuneEventListener.SIGNAL_LOST_LOCK)
                    assertNoPmt()
                    assertTrue(pmtPid in handles(tuner))
                    assertFalse(handles(tuner).getValue(pmtPid).isOpen)
                    assertEquals(1, unreturned.closes)
                } finally {
                    unreturned.rejectClose = false
                }
                dispatchTuneEvent(tuner, owner, OnTuneEventListener.SIGNAL_LOCKED)
                replay(tuner, owner, listOf(restored))
                assertNoPmt()
                tune()
                assertEquals(2, unreturned.closes)
                replay(tuner, owner, listOf(pat))
                assertNoPmt()

                seed(tune())
                tune(9L)
                replay(tuner, owner, listOf(pat))
                assertNoPmt()

                seed(tune())
                val switched = tune(8L)
                assertFalse(nextPid in filters(tuner))
                replay(tuner, owner, listOf(pat))
                assertNoPmt()
                val next = filters(tuner).getValue(nextPid).single()
                replay(tuner, owner, listOf(nextPmt))
                checkNotNull(ingest.registrationForCompletePmt(nextPid, 1049, nextPmt.bytes))

                val stopped = Shadow.extract<TunerFrontendLeaseTransitionTest.NativeFilter>(next)
                stopped.rejectStop = true
                tuner.updatePmtFilters(setOf(pmtPid), switched)
                assertEquals(1, stopped.closes)
                assertFalse(nextPid in handles(tuner))
                assertTrue(pmtPid in filters(tuner))

                dispatchTuneEvent(tuner, owner, OnTuneEventListener.SIGNAL_LOCKED)
                tune(8L)
                replay(tuner, owner, listOf(pat))
                val signalStop =
                    Shadow.extract<TunerFrontendLeaseTransitionTest.NativeFilter>(
                        filters(tuner).getValue(nextPid).single(),
                    )
                signalStop.rejectStop = true
                val lostEvents = AtomicLong()
                tuner.setOnTuneEventCallback { _, event ->
                    if (event == OnTuneEventListener.SIGNAL_LOST_LOCK) lostEvents.incrementAndGet()
                }
                dispatchTuneEvent(tuner, owner, OnTuneEventListener.SIGNAL_LOST_LOCK)
                assertEquals(1L, lostEvents.get())
                assertEquals(1, signalStop.closes)
                assertFalse(nextPid in handles(tuner))
                for (reason in listOf("JNI_INPUT", "JNI_OUTPUT")) {
                    seed(tune())
                    tune()
                    replay(tuner, owner, listOf(pat))
                    val replacement = patAtNextVersion(pat)
                    verifyWarmPmtLookupFailure(tuner, owner, replacement, pmtPid, reason)
                }
            } finally {
                tuner.release()
            }
            assertTrue(filters(tuner).isEmpty())
        }
    }

    private fun verifyWarmPmtAdmission(
        tuner: TunerController,
        owner: ControllerSerialExecutor,
        pat: RealTsSection,
        pid: TsPid,
        tune: () -> Long,
    ) {
        tune()
        tune()
        val sdk = checkNotNull(TunerFrontendLeaseTransitionTest.NativeTuner.current)
        replay(tuner, owner, listOf(pat))
        assertFalse(pid in handles(tuner))

        for (reportedLimitReached in listOf(true, false)) {
            dispatchTuneEvent(tuner, owner, OnTuneEventListener.SIGNAL_LOCKED)
            val generation = tune()
            val eit = filters(tuner).getValue(TsPid.EIT).single()
            val attempts = AtomicInteger()
            try {
                if (reportedLimitReached) sdk.sectionFilterCount = 7
                sdk.sectionFilterCapacityReached = {
                    attempts.incrementAndGet()
                    true
                }
                replay(tuner, owner, List(3) { pat })
                assertFalse(pid in handles(tuner))
                assertTrue(eit === filters(tuner)[TsPid.EIT]?.singleOrNull())
                // 公開能力は空き枠ではなく、実open拒否でのみ先行取得を見送る。
                assertEquals(1, attempts.get())
            } finally {
                sdk.sectionFilterCount = 8
                sdk.sectionFilterCapacityReached = { false }
            }
            tuner.updatePmtFilters(setOf(pid), generation)
            assertTrue(pid in filters(tuner))
            assertTrue(eit === filters(tuner)[TsPid.EIT]?.singleOrNull())
        }
    }

    private fun verifyWarmPmtLookupFailure(
        tuner: TunerController,
        owner: ControllerSerialExecutor,
        replacement: RealTsSection,
        pid: TsPid,
        reason: String,
    ) {
        val generation = tuner.currentGeneration()
        val old = Shadow.extract<TunerFrontendLeaseTransitionTest.NativeFilter>(filters(tuner).getValue(pid).single())
        val notifications = AtomicLong()
        tuner.setOnSectionIngestedCallback { source, _, _ -> if (source == TsPid.PAT) notifications.incrementAndGet() }
        PatLookupBoundary.failureReason.set(reason)
        try {
            replay(tuner, owner, listOf(replacement))
            assertNull(PatLookupBoundary.failureReason.get())
            assertEquals(1L, notifications.get())
            assertEquals(1, old.closes)
            assertFalse(pid in handles(tuner))
            // 正常な対象なしの対照とは異なり、対象SIDは有効な現行PATに含まれている。
            // 照会障害後は当該世代の先行取得を断念する。PAT再送の通知と通常取得を妨げない。
            replay(tuner, owner, listOf(replacement))
            assertEquals(2L, notifications.get())
            assertFalse(pid in filters(tuner))
            tuner.updatePmtFilters(setOf(pid), generation)
            assertTrue(pid in filters(tuner))
        } finally {
            PatLookupBoundary.failureReason.set(null)
        }
    }

    @Implements(SectionIngestController::class, isInAndroidSdk = false)
    class PatLookupBoundary {
        @RealObject private lateinit var ingest: SectionIngestController

        @Implementation
        fun pmtPidFromCurrentPat(
            key: ServiceKey,
            section: ByteArray,
        ): CurrentPatPmtPid {
            failureReason.getAndSet(null)?.let { throw NativeSiException(it, "先行PMT照会の障害注入") }
            return Shadow.directlyOn(
                ingest,
                SectionIngestController::class.java,
                "pmtPidFromCurrentPat",
                ReflectionHelpers.ClassParameter.from(ServiceKey::class.java, key),
                ReflectionHelpers.ClassParameter.from(ByteArray::class.java, section),
            )
        }

        companion object {
            val failureReason = AtomicReference<String?>()
        }
    }

    private fun dispatchTuneEvent(
        tuner: TunerController,
        owner: ControllerSerialExecutor,
        event: Int,
    ) {
        val uncaught = AtomicReference<Throwable>()
        val (thread, previousHandler) =
            owner
                .submitControl {
                    val worker = Thread.currentThread()
                    val handler = worker.uncaughtExceptionHandler
                    worker.uncaughtExceptionHandler =
                        Thread.UncaughtExceptionHandler { _, failure -> uncaught.set(failure) }
                    worker to handler
                }.get(5, TimeUnit.SECONDS)
        try {
            // 実SDKのJNI入口で、FutureTaskに包まれない製品listenerを実行する。
            ReflectionHelpers.callInstanceMethod<Unit>(
                ReflectionHelpers.getField<Tuner>(tuner, "tuner"),
                "onFrontendEvent",
                ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, event),
            )
            val remainingWorker = owner.submitControl { Thread.currentThread() }.get(5, TimeUnit.SECONDS)
            assertTrue("tune eventで所有threadが異常終了: ${uncaught.get()}", thread === remainingWorker)
        } finally {
            thread.uncaughtExceptionHandler = previousHandler
        }
    }

    private fun patWithDifferentService(
        pat: RealTsSection,
        serviceId: Int,
    ): RealTsSection {
        val bytes = pat.bytes.copyOf()
        val offset = patServiceOffset(bytes, serviceId)
        // 元のPIDを別SIDへ移す。PID集合は変化しない。
        ByteBuffer.wrap(bytes).putShort(offset, 0x1234.toShort())
        writeSectionCrc(bytes)
        return pat.copy(bytes = bytes)
    }

    private fun patAtNextVersion(pat: RealTsSection): RealTsSection {
        val bytes = pat.bytes.copyOf()
        val old = bytes[5].toInt()
        bytes[5] = ((old and 0xc1) or ((old + 2) and 0x3e)).toByte()
        writeSectionCrc(bytes)
        return pat.copy(bytes = bytes)
    }

    private fun splitPat(
        pat: RealTsSection,
        serviceId: Int,
    ): Pair<RealTsSection, RealTsSection> {
        val bytes = pat.bytes
        val offset = patServiceOffset(bytes, serviceId)

        fun section(
            number: Int,
            entries: ByteArray,
        ): RealTsSection {
            val result = bytes.copyOfRange(0, 8) + entries + ByteArray(4)
            ByteBuffer.wrap(result).putShort(1, (((bytes[1].toInt() and 0xf0) shl 8) or (result.size - 3)).toShort())
            result[6] = number.toByte()
            result[7] = 1
            writeSectionCrc(result)
            return pat.copy(bytes = result)
        }
        return section(0, bytes.copyOfRange(8, offset) + bytes.copyOfRange(offset + 4, bytes.size - 4)) to
            section(1, bytes.copyOfRange(offset, offset + 4))
    }

    private fun patServiceOffset(
        bytes: ByteArray,
        serviceId: Int,
    ): Int =
        (8 until bytes.size - 4 step 4).single {
            (ByteBuffer.wrap(bytes).getShort(it).toInt() and 0xffff) == serviceId
        }

    // 通常setupで初回SDTを失った候補が、録画の次のSDTで登録まで進むことを検査する。
    @Suppress("LongMethod", "NestedBlockDepth")
    @Test(timeout = 60000)
    fun initialScanRegistersTheSameCandidateAfterSdtRetransmission() {
        val directory = File(checkNotNull(System.getProperty("realTs.fixtureDirectory")))
        val expected = JSONObject(File(directory, "expected.json").readText())
        val input = File(directory, expected.getString("fixture"))
        assertEquals(expected.getString("sha256"), sha256(input.readBytes()))
        val references = objects(expected.getJSONArray("section_reference"))
        val sections = runHal(input, expected, references)
        verifySections(sections, references)
        val pat = sections.first { it.pid == 0 }
        val sdt = sections.filter { it.pid == 17 }
        val context = ApplicationProvider.getApplicationContext<Context>()
        val provider = SetupScanProvider()
        provider.attachInfo(context, ProviderInfo().apply { authority = TvContract.AUTHORITY })
        ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
        val cancelled = AtomicBoolean()
        TunerFrontendLeaseTransitionTest.NativeTuner.successfulTunes = true
        AribSiEngine(context).use { engine ->
            ChannelScanController(context, "real-ts-setup", engine, ScanPurpose.SETUP_SCAN, cancelled).use { scan ->
                val tuner = ReflectionHelpers.getField<TunerController>(scan, "tunerController")
                val owner = ReflectionHelpers.getField<ControllerSerialExecutor>(tuner, "sectionExecutor")
                val ingest = ReflectionHelpers.getField<SectionIngestController>(scan, "ingestController")
                val fence =
                    ReflectionHelpers.getField<ChannelScanController.ScanGenerationFence>(scan, "scanGenerationFence")
                val active = ReflectionHelpers.getField<AtomicLong>(fence, "activeGeneration")
                val candidate = TunerFrontendLeaseTransitionTest.terrestrial()
                val result = FutureTask { scan.startInitialScan(listOf(candidate)) }
                val scanThread = Thread(result, "real-ts-setup")
                ShadowLog.clear()
                scanThread.start()
                try {
                    val waitUntil = System.nanoTime() + TimeUnit.SECONDS.toNanos(5)
                    while (active.get() < 0L && !result.isDone && System.nanoTime() < waitUntil) Thread.sleep(1)
                    val generation = active.get()
                    assertTrue("通常候補の収集が開始されていません", generation >= 0L)
                    val firstArrival = SystemClock.elapsedRealtime()
                    rejectFirstSdt(tuner, owner, pat, sdt.first())
                    awaitIdle(owner)
                    assertEquals(1, ingest.inputDeliveryLossCount)
                    // setup登録に必要なPAT・NIT・PMTだけを配送する。EIT scheduleは通常setupでは購読しない。
                    val registrationTables = sections.filter { it.pid == 0 || it.pid == 16 || it.bytes[0].toInt() == 2 }
                    replay(tuner, owner, registrationTables.distinctBy { it.pid })
                    val setupRequirements =
                        SiCollectionRequirements(
                            ChannelScanController.PublishMode.SETUP_SCAN,
                            SiDiscoveryProfile.ISDB_T,
                        )
                    assertTrue(!setupRequirements.evaluate(engine.serviceRegistrationSnapshot()).complete)
                    assertEquals(generation, active.get())

                    // 固定TSの最初・次のSDT（packet 21894/44132）間のPCR補間をmsへ丸める。
                    val remainingUntilRetransmission = 1_942L - (SystemClock.elapsedRealtime() - firstArrival)
                    assertTrue(remainingUntilRetransmission >= 0L)
                    ShadowSystemClock.advanceBy(Duration.ofMillis(remainingUntilRetransmission))
                    deliver(tuner, sdt[1])
                    awaitIdle(owner)
                    assertEquals(1, ingest.inputDeliveryLossCount)
                    assertTrue(setupRequirements.evaluate(engine.serviceRegistrationSnapshot()).complete)
                    val completed = awaitSetupScanCompletion(result, firstArrival + 11_000L)
                    assertEquals(ChannelScanController.ScanTerminalOutcome.COMPLETED, completed.terminal.outcome)
                    assertEquals(1, completed.scanned)
                    assertEquals(1, completed.successfulCandidates)
                    assertTrue(provider.serviceIds.contains(1048))
                    val collection =
                        ShadowLog.getLogsForTag(LogTags.TIS).single { it.msg.startsWith("scan 候補の SI 収集結果 ") }.msg
                    assertTrue(collection, "generation=$generation " in collection)
                    assertTrue(collection, "candidateInputDeliveryLoss=1 " in collection)
                    val elapsed = checkNotNull(Regex("elapsedMs=(\\d+)").find(collection)).groupValues[1].toLong()
                    assertTrue(collection, elapsed in 2_000L until 12_000L)
                } finally {
                    cancelled.set(true)
                    scanThread.join(5_000)
                    check(!scanThread.isAlive)
                }
            }
        }
    }

    private fun awaitSetupScanCompletion(
        result: FutureTask<ChannelScanController.ScanResult>,
        clockLimit: Long,
    ): ChannelScanController.ScanResult {
        // 収集側が再送を最初に観測した後の安定待ちも、試験時計で進める。
        while (!result.isDone && SystemClock.elapsedRealtime() < clockLimit) {
            Thread.sleep(200L)
            ShadowSystemClock.advanceBy(Duration.ofMillis(200L))
        }
        return result.get(5, TimeUnit.SECONDS)
    }

    private fun rejectFirstSdt(
        tuner: TunerController,
        owner: ControllerSerialExecutor,
        pat: RealTsSection,
        sdt: RealTsSection,
    ) {
        val entered = CountDownLatch(1)
        val resume = CountDownLatch(1)
        owner.executeControl {
            entered.countDown()
            // 配送側がfinallyで解除するまではSectionを消費しない。
            resume.await()
        }
        try {
            check(entered.await(5, TimeUnit.SECONDS))
            val before = owner.dataCapacityRejectionCount()
            repeat(16) { deliver(tuner, pat) }
            deliver(tuner, sdt)
            assertEquals(1L, owner.dataCapacityRejectionCount() - before)
        } finally {
            resume.countDown()
        }
    }

    private class SetupScanProvider : ContentProvider() {
        val serviceIds = mutableSetOf<Int>()

        override fun onCreate() = true

        override fun query(
            uri: Uri,
            projection: Array<out String>?,
            selection: String?,
            selectionArgs: Array<out String>?,
            sortOrder: String?,
        ): MatrixCursor = MatrixCursor(checkNotNull(projection))

        override fun getType(uri: Uri): String? = null

        override fun insert(
            uri: Uri,
            values: ContentValues?,
        ): Uri {
            assertEquals(TvContract.Channels.CONTENT_URI, uri)
            check(serviceIds.add(checkNotNull(values?.getAsInteger(TvContract.Channels.COLUMN_SERVICE_ID))))
            return TvContract.buildChannelUri(serviceIds.size.toLong())
        }

        override fun update(
            uri: Uri,
            values: ContentValues?,
            selection: String?,
            selectionArgs: Array<out String>?,
        ) = 1

        override fun delete(
            uri: Uri,
            selection: String?,
            selectionArgs: Array<out String>?,
        ) = 1
    }

    // 実TS取得を既存試験と共用し、製品Sessionの公開入口からProvider境界まで検査する。
    @Suppress("LongMethod")
    private fun verifyLiveProgramPublication(
        sections: List<RealTsSection>,
        schedule: List<RealTsSection>,
        expected: JSONObject,
    ) {
        val key =
            ServiceKey(
                expected.getInt("original_network_id"),
                expected.getInt("transport_stream_id"),
                expected.getInt("selected_service_id"),
            )
        val context = ApplicationProvider.getApplicationContext<Context>()
        val provider = LiveProgramProvider(key)
        provider.attachInfo(context, ProviderInfo().apply { authority = TvContract.AUTHORITY })
        ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
        val session = MaleicacidLiveSession(context, context, "real-ts-test-input", "real-ts-program")
        val executor = ReflectionHelpers.getField<LifecycleSerialExecutor>(session, "sessionExecutor")
        try {
            executor.callControl(15_000L) {
                val engine = ReflectionHelpers.getField<AribSiEngine>(session, "aribSiEngine")
                engine.setDiscoveryProfile(SiDiscoveryProfile.ISDB_T)
                ReflectionHelpers.setField(session, "currentService", key)
                ReflectionHelpers.setField(
                    session,
                    "currentRatingProfile",
                    AribRatingMapper.profileForDeliverySystem("ISDB_T"),
                )
                val ratedSections = verifyOtherServiceBeforePmt(engine, session, provider, sections, key)
                verifyIngest(engine, ratedSections)
                verifyServices(engine, expected)
                verifyPrograms(engine, expected)
                ingestSameTransportOverlap(engine, ratedSections, schedule, key)
                val pmt = sections.first { it.pid == 258 }
                val damagedPmt = withShortCaDescriptor(pmt.bytes)
                val diagnosed = SectionIngestController(engine).onSection(TsPid(pmt.pid), damagedPmt)
                assertEquals(SiStatus.OK, diagnosed.status)
                val ready = engine.publicationSnapshotReader().invoke()
                assertTrue(ServicePolicyEvaluator.evaluateLive(ready, key).registrationReady)
                ReflectionHelpers.setField(session, "latestLiveSnapshot", ready)
                ReflectionHelpers.callInstanceMethod<Unit>(session, "publishLiveProgramSnapshot")
                awaitLivePublication()
            }
            val present =
                objects(expected.getJSONArray("selected_service_pf_events"))
                    .minBy { it.getLong("start_time_unix_ms") }
            val start = present.getLong("start_time_unix_ms")
            val end = start + present.getLong("duration_ms")
            val fixtureNow = start + 1
            assertSameTransportPublication(provider.rows)
            val sameTransport = provider.rows.first { it.getAsLong(TvContract.Programs.COLUMN_CHANNEL_ID) == 8L }
            assertEquals(1, malformedCaCount(sameTransport))
            val current =
                provider.rows.single {
                    it.getAsLong(TvContract.Programs.COLUMN_CHANNEL_ID) == 7L &&
                        it.getAsLong(TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS) <= fixtureNow &&
                        fixtureNow < it.getAsLong(TvContract.Programs.COLUMN_END_TIME_UTC_MILLIS)
                }
            assertEquals(present.getInt("event_id"), current.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID).toInt())
            assertEquals(start, current.getAsLong(TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS).toLong())
            assertEquals(end, current.getAsLong(TvContract.Programs.COLUMN_END_TIME_UTC_MILLIS).toLong())
            // 元section 0のshort_event_descriptorに含まれる固定の番組名。
            assertTrue(current.getAsString(TvContract.Programs.COLUMN_TITLE).orEmpty().contains("名古屋"))
            val scheduleStart = start + TimeUnit.MINUTES.toMillis(390)
            // 別局には前回取得したp/fの2枠だけが保存されている状態から始める。
            seedPriorProgram(context, 101, "別局の現在番組", start, end)
            seedPriorProgram(context, 102, "別局の次番組", end, scheduleStart)
            assertEquals(null, queryCurrentProgram(context, scheduleStart + 1))
            executor.callControl(15_000L) {
                val engine = ReflectionHelpers.getField<AribSiEngine>(session, "aribSiEngine")
                val ingest = SectionIngestController(engine)
                for (nextDay in listOf(false, true)) {
                    val schedule = withParentalRating(otherTransportSchedule(sections, nextDay), 0x10)
                    assertEquals(SiStatus.OK, ingest.onSection(TsPid.EIT, schedule).status)
                }
                ReflectionHelpers.setField(session, "latestLiveSnapshot", engine.publicationSnapshotReader().invoke())
                ReflectionHelpers.callInstanceMethod<Unit>(session, "publishLiveProgramSnapshot")
                awaitLivePublication()
            }
            // 同一session・同一選局のまま照会時刻を進める。この間の再受信・再公開はない。
            assertEquals(101 to "別局の現在番組", queryCurrentProgram(context, start + 1))
            assertEquals(102 to "別局の次番組", queryCurrentProgram(context, scheduleStart - 1))
            val title = current.getAsString(TvContract.Programs.COLUMN_TITLE)
            assertEquals(0xba00 to title, queryCurrentProgram(context, scheduleStart + TimeUnit.MINUTES.toMillis(30)))
            assertEquals(null, queryCurrentProgram(context, scheduleStart + present.getLong("duration_ms") + 1))
            val tomorrow = provider.rows.single { it.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID) == 0xba01 }
            assertEquals(9L, tomorrow.getAsLong(TvContract.Programs.COLUMN_CHANNEL_ID).toLong())
            assertEquals(0, malformedCaCount(tomorrow))
            assertEquals("com.android.tv/ISDB/ISDB_19", tomorrow.getAsString(TvContract.Programs.COLUMN_CONTENT_RATING))
            val tomorrowStart = tomorrow.getAsLong(TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS).toLong()
            assertEquals(start + TimeUnit.DAYS.toMillis(1), tomorrowStart)
            val titleColumn = TvContract.Programs.COLUMN_TITLE
            assertEquals(current.getAsString(titleColumn), tomorrow.getAsString(titleColumn))
            executor.callControl(15_000L) {
                val reference = otherTransportSchedule(sections, nextDay = true)
                verifyUntitledSupplementalPublication(session, provider.rows, reference, key)
            }
            val pf = otherTransportSchedule(sections, nextDay = false)
            // BS選局に合わせ、地上波専用L-EITを除き、NITを衛星伝送に置換する。
            val satellite =
                sections
                    .filterNot { it.pid == TsPid.L_EIT.value }
                    .map { if (it.pid == TsPid.NIT.value) it.copy(bytes = asBsNit(it.bytes)) else it }
            verifyBootPartialOther(context, key, provider.rows, pf) { engine -> verifyIngest(engine, satellite) }
            val scheduleEventId = 0xba11
            val reference = otherTransportSchedule(sections, nextDay = true)
            val futureSchedule = untitledSupplementalSection(reference, 0x50, key, scheduleEventId)
            verifyBootPartialSchedule(context, key, provider.rows, scheduleEventId) { engine ->
                verifyIngest(engine, satellite.filterNot { it.pid == TsPid.EIT.value })
                assertEquals(SiStatus.OK, SectionIngestController(engine).onSection(TsPid.EIT, futureSchedule).status)
            }
            val titleEventId = 0xba12
            val titleSections = kanjiPlaneTitleSections(sections, key, titleEventId)
            executor.callControl(15_000L) {
                val engine = ReflectionHelpers.getField<AribSiEngine>(session, "aribSiEngine")
                val ingest = SectionIngestController(engine)
                for (section in titleSections) {
                    assertEquals(SiStatus.OK, ingest.onSection(TsPid.EIT, section).status)
                }
                ReflectionHelpers.setField(session, "latestLiveSnapshot", engine.publicationSnapshotReader().invoke())
                ReflectionHelpers.callInstanceMethod<Unit>(session, "publishLiveProgramSnapshot")
                awaitLivePublication()
            }
            val titleTime = fixtureNow + TimeUnit.DAYS.toMillis(3)
            assertEquals(titleEventId to "🈑7人の女弁護士#6", queryCurrentProgram(context, titleTime, channelId = 7L))
        } finally {
            session.onRelease()
            check(executor.awaitTermination(5, TimeUnit.SECONDS))
        }
    }

    private fun kanjiPlaneTitleSections(
        sections: List<RealTsSection>,
        service: ServiceKey,
        eventId: Int,
    ): List<ByteArray> {
        val reference =
            sections
                .first { section ->
                    val data = ByteBuffer.wrap(section.bytes)
                    section.pid == TsPid.EIT.value && data.get(0).toInt() == 0x4e &&
                        (data.getShort(3).toInt() and 0xffff) == service.serviceId && data.get(6).toInt() == 0
                }.bytes
        // #287の再現入力を、既存の実TSで登録したサービスと時刻に合わせて合成する。
        val title =
            "1b243b7a560e370f1b24393f4dce1b24393d774a5b386e3b4e0e2336"
                .chunked(2)
                .map { it.toInt(16).toByte() }
                .toByteArray()
        val shortEventHeader = byteArrayOf(0x4d, (title.size + 5).toByte(), 0x6a, 0x70, 0x6e, title.size.toByte())
        val shortEvent = shortEventHeader + title + 0.toByte()
        val section = reference.copyOfRange(0, 26) + shortEvent + ByteArray(4)
        ByteBuffer.wrap(section).apply {
            putShort(1, ((getShort(1).toInt() and 0xf000) or (section.size - 3)).toShort())
            val versionAndFlags = get(5).toInt() and 0xff
            put(5, ((versionAndFlags and 0xc1) or ((versionAndFlags + 2) and 0x3e)).toByte())
            putShort(14, eventId.toShort())
            putShort(16, (getShort(16) + 3).toShort())
            putShort(24, ((getShort(24).toInt() and 0x1000) or shortEvent.size).toShort())
        }
        writeSectionCrc(section)
        // presentの終端番号は実TSのままにし、同じ版の空のfollowingで表を完成させる。
        val following = section.copyOfRange(0, 14) + ByteArray(4)
        ByteBuffer.wrap(following).apply {
            putShort(1, ((getShort(1).toInt() and 0xf000) or (following.size - 3)).toShort())
            put(6, 1)
        }
        writeSectionCrc(following)
        return listOf(section, following)
    }

    private fun verifyUntitledSupplementalPublication(
        session: MaleicacidLiveSession,
        rows: List<ContentValues>,
        reference: ByteArray,
        actualService: ServiceKey,
    ) {
        val engine = ReflectionHelpers.getField<AribSiEngine>(session, "aribSiEngine")
        val ingest = SectionIngestController(engine)
        val eventId = 0xba10
        for (table in listOf(0x4f, 0x50)) {
            val section = untitledSupplementalSection(reference, table, actualService, eventId)
            assertEquals(SiStatus.OK, ingest.onSection(TsPid.EIT, section).status)
        }
        val tomorrow = rows.single { it.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID) == 0xba01 }
        val tomorrowStart = tomorrow.getAsLong(TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS)
        val expectedStart = tomorrowStart + TimeUnit.DAYS.toMillis(1)
        val duration = tomorrow.getAsLong(TvContract.Programs.COLUMN_END_TIME_UTC_MILLIS) - tomorrowStart
        ReflectionHelpers.setField(session, "latestLiveSnapshot", engine.publicationSnapshotReader().invoke())
        ReflectionHelpers.callInstanceMethod<Unit>(session, "publishLiveProgramSnapshot")
        awaitLivePublication()
        for (channel in listOf(7L, 9L)) {
            val row =
                rows.single {
                    it.getAsLong(TvContract.Programs.COLUMN_CHANNEL_ID) == channel &&
                        it.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID) == eventId
                }
            assertEquals(expectedStart, row.getAsLong(TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS).toLong())
            val end = row.getAsLong(TvContract.Programs.COLUMN_END_TIME_UTC_MILLIS)
            assertEquals(expectedStart + duration, end.toLong())
            assertNull(row.getAsString(TvContract.Programs.COLUMN_TITLE))
            assertEquals("番組", row.getAsString(TvContract.Programs.COLUMN_SHORT_DESCRIPTION))
        }
    }

    private fun untitledSupplementalSection(
        reference: ByteArray,
        table: Int,
        actualService: ServiceKey,
        eventId: Int,
    ): ByteArray {
        // 番組名0バイトと、独立した短形式本文「番組」を持つ1イベントのsectionを作る。
        val shortEvent = byteArrayOf(0x4d, 9, 0x6a, 0x70, 0x6e, 0, 4, 0x48, 0x56, 0x41, 0x48)
        val section = reference.copyOfRange(0, 26) + shortEvent + ByteArray(4)
        ByteBuffer.wrap(section).apply {
            put(0, table.toByte())
            putShort(1, ((getShort(1).toInt() and 0xf000) or (section.size - 3)).toShort())
            if (table == 0x4f) {
                for (offset in listOf(6, 7, 12)) put(offset, 0)
            } else {
                putShort(3, actualService.serviceId.toShort())
                putShort(8, actualService.transportStreamId.toShort())
            }
            put(13, table.toByte())
            putShort(14, eventId.toShort())
            putShort(16, (getShort(16) + 1).toShort())
            putShort(24, ((getShort(24).toInt() and 0xf000) or shortEvent.size).toShort())
        }
        writeSectionCrc(section)
        return section
    }

    // 正常PMTを受理した後、同じSIDの新versionに4バイト未満のCA記述子を1件加える。
    private fun withShortCaDescriptor(section: ByteArray): ByteArray {
        val original = ByteBuffer.wrap(section)
        val sectionLength = original.getShort(1).toInt() and 0x0fff
        val programInfoLength = original.getShort(10).toInt() and 0x0fff
        val end = 12 + programInfoLength
        val descriptor = byteArrayOf(0x09, 3, 0, 5, 0xe1.toByte())
        val replacement = section.copyOfRange(0, end) + descriptor + section.copyOfRange(end, section.size)
        ByteBuffer.wrap(replacement).apply {
            putShort(1, ((original.getShort(1).toInt() and 0xf000) or (sectionLength + descriptor.size)).toShort())
            val programInfoFlags = original.getShort(10).toInt() and 0xf000
            putShort(10, (programInfoFlags or (programInfoLength + descriptor.size)).toShort())
            val versionAndFlags = original.get(5).toInt() and 0xff
            put(5, ((versionAndFlags and 0xc1) or ((versionAndFlags + 2) and 0x3e)).toByte())
        }
        writeSectionCrc(replacement)
        return replacement
    }

    private fun malformedCaCount(row: ContentValues): Int {
        val data = row.getAsByteArray(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA)
        val diagnostics = JSONObject(String(data, Charsets.UTF_8)).getJSONObject("diagnostics")
        return diagnostics.optInt("malformedCaDescriptorCount")
    }

    private fun verifyOtherServiceBeforePmt(
        engine: AribSiEngine,
        session: MaleicacidLiveSession,
        provider: LiveProgramProvider,
        sections: List<RealTsSection>,
        selected: ServiceKey,
    ): List<RealTsSection> {
        val ingest = SectionIngestController(engine)
        // TS所属を確定し、BのPMTを受理する。選局中AのPMT (257) は保留する。
        for (pid in listOf(0, TsPid.NIT.value, 0x11, 258)) {
            val section = sections.first { it.pid == pid }
            assertEquals(SiStatus.OK, ingest.onSection(TsPid(pid), section.bytes).status)
        }
        val ratedSections =
            sections.map { section ->
                val data = ByteBuffer.wrap(section.bytes)
                if (section.pid == TsPid.EIT.value && data.get(0).toInt() == 0x4e && data.getShort(3).toInt() == 1049) {
                    val rated = if (data.get(6).toInt() == 0) withParentalRating(section.bytes) else section.bytes
                    assertEquals(SiStatus.OK, ingest.onSection(TsPid.EIT, rated).status)
                    section.copy(bytes = rated)
                } else {
                    section
                }
            }
        val selectedPolicy = ServicePolicyEvaluator.evaluateLive(engine.liveControlSnapshot(selected), selected)
        assertFalse(selectedPolicy.registrationReady)
        ReflectionHelpers.callInstanceMethod<Unit>(session, "refreshDynamicSiAndCasFilters")
        awaitLivePublication()
        val channel = TvContract.Programs.COLUMN_CHANNEL_ID
        val event = TvContract.Programs.COLUMN_EVENT_ID
        assertEquals(setOf(0xbdac, 0xbdb1), provider.rows.map { it.getAsInteger(event).toInt() }.toSet())
        assertTrue(provider.rows.all { it.getAsLong(channel) == 8L })
        val rated = provider.rows.single { it.getAsInteger(event) == 0xbdac }
        assertEquals(null, rated.getAsString(TvContract.Programs.COLUMN_CONTENT_RATING))
        val data = rated.getAsByteArray(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA)
        val broadcastRating = JSONObject(String(data, Charsets.UTF_8)).getJSONArray("ratings").getJSONObject(0)
        assertEquals("JPN", broadcastRating.getString("countryCode"))
        assertEquals(12, broadcastRating.getInt("rawRatingByte"))
        provider.rows.clear()
        engine.reset(SiDiscoveryProfile.ISDB_T)
        return ratedSections
    }

    private fun withParentalRating(
        section: ByteArray,
        raw: Byte = 12,
    ): ByteArray {
        val current = ByteBuffer.wrap(section)
        val length = current.getShort(1).toInt() and 0x0fff
        val descriptors = current.getShort(24).toInt() and 0x0fff
        val end = 26 + descriptors
        val rating = byteArrayOf(0x55, 4, 0x4a, 0x50, 0x4e, raw)
        val rated = section.copyOfRange(0, end) + rating + section.copyOfRange(end, section.size)
        ByteBuffer.wrap(rated).apply {
            putShort(1, ((current.getShort(1).toInt() and 0xf000) or (length + rating.size)).toShort())
            putShort(24, ((current.getShort(24).toInt() and 0xf000) or (descriptors + rating.size)).toShort())
        }
        writeSectionCrc(rated)
        return rated
    }

    private fun ingestSameTransportOverlap(
        engine: AribSiEngine,
        sections: List<RealTsSection>,
        schedule: List<RealTsSection>,
        selected: ServiceKey,
    ) {
        val ingest = SectionIngestController(engine)
        // 同じ実TSで、別局1049の次番組0xbdb1がp/f actualとschedule actualの両方にある。
        val duplicate =
            schedule
                .first {
                    val data = ByteBuffer.wrap(it.bytes)
                    data.getShort(3).toInt() == 1049 && data.get(6).toInt() == 48
                }.bytes
        assertEquals(0xbdb1, ByteBuffer.wrap(duplicate).getShort(14).toInt() and 0xffff)
        assertEquals(SiStatus.OK, ingest.onSection(TsPid.EIT, duplicate).status)
        val unregistered = ServiceKey(selected.originalNetworkId, selected.transportStreamId, 0x7777)
        val otherPresentFollowing =
            sections
                .filter {
                    it.pid == TsPid.EIT.value && it.bytes.first().toInt() == 0x4e &&
                        ByteBuffer.wrap(it.bytes).getShort(3).toInt() == 1049
                }.distinctBy { it.bytes[6] }
        assertEquals(2, otherPresentFollowing.size)
        for (section in otherPresentFollowing) {
            val bytes = section.bytes.copyOf()
            ByteBuffer.wrap(bytes).apply {
                putShort(3, unregistered.serviceId.toShort())
                putShort(14, (0xbc00 + bytes[6]).toShort())
            }
            writeSectionCrc(bytes)
            assertEquals(SiStatus.OK, ingest.onSection(TsPid.EIT, bytes).status)
        }
        val programs = engine.publicationSnapshotReader().invoke().programs
        assertEquals(
            0x4e,
            programs.events
                .single { it.serviceKey.serviceId == 1049 && it.eventId == 0xbdb1 }
                .source.tableId,
        )
        val unregisteredEvents =
            programs.events
                .filter { it.serviceKey == unregistered }
                .map { it.eventId }
                .toSet()
        assertEquals(setOf(0xbc00, 0xbc01), unregisteredEvents)
    }

    private fun assertSameTransportPublication(rows: List<ContentValues>) {
        val channelColumn = TvContract.Programs.COLUMN_CHANNEL_ID
        val eventColumn = TvContract.Programs.COLUMN_EVENT_ID
        assertEquals(setOf(7L, 8L), rows.map { it.getAsLong(channelColumn).toLong() }.toSet())
        val otherService =
            rows.filter { it.getAsLong(channelColumn) == 8L }.map { it.getAsInteger(eventColumn).toInt() }
        assertEquals(1, otherService.count { it == 0xbdac })
        assertEquals(1, otherService.count { it == 0xbdb1 })
        assertTrue(rows.none { it.getAsInteger(eventColumn) in setOf(0xbc00, 0xbc01) })
    }

    private fun seedPriorProgram(
        context: Context,
        event: Int,
        title: String,
        start: Long,
        end: Long,
    ) {
        val values =
            ContentValues().apply {
                put(TvContract.Programs.COLUMN_CHANNEL_ID, 9L)
                put(TvContract.Programs.COLUMN_EVENT_ID, event)
                put(TvContract.Programs.COLUMN_TITLE, title)
                put(TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS, start)
                put(TvContract.Programs.COLUMN_END_TIME_UTC_MILLIS, end)
            }
        checkNotNull(context.contentResolver.insert(TvContract.Programs.CONTENT_URI, values))
    }

    // Live TVのProgramDataManagerと同じchannel/time/time URIで、Providerが返す現在枠を読む。
    private fun queryCurrentProgram(
        context: Context,
        time: Long,
        channelId: Long = 9L,
    ): Pair<Int, String>? {
        val uri = TvContract.buildProgramsUriForChannel(channelId, time, time)
        val columns = arrayOf(TvContract.Programs.COLUMN_EVENT_ID, TvContract.Programs.COLUMN_TITLE)
        return checkNotNull(context.contentResolver.query(uri, columns, null, null, null)).use { cursor ->
            if (!cursor.moveToFirst()) return@use null
            val program = cursor.getInt(0) to cursor.getString(1)
            check(!cursor.moveToNext()) { "チャンネルの現在枠が重複しています" }
            program
        }
    }

    // fixtureのp/f sectionを基に、別TSの当日夜と翌日の部分scheduleを生成する。放送実測のscheduleとは区別する。
    private fun otherTransportSchedule(
        sections: List<RealTsSection>,
        nextDay: Boolean,
    ): ByteArray {
        val bytes =
            sections
                .first { section ->
                    val data = ByteBuffer.wrap(section.bytes)
                    section.pid == TsPid.EIT.value && data.get(0).toInt() == 0x4e &&
                        data.getShort(3).toInt() == 1048 && data.get(6).toInt() == 0
                }.bytes
                .copyOf()
        val data = ByteBuffer.wrap(bytes)
        data.put(0, 0x60)
        data.put(13, 0x60)
        data.putShort(3, 1049)
        data.putShort(8, 0x7777)
        val sectionNumber: Byte = if (nextDay) 104 else 56
        data.put(6, sectionNumber)
        data.put(7, 104)
        data.put(12, sectionNumber)
        if (nextDay) {
            data.putShort(14, 0xba01.toShort())
            data.putShort(16, (data.getShort(16) + 1).toShort())
        } else {
            data.putShort(14, 0xba00.toShort())
            data.put(18, 0x23)
            data.put(19, 0x30)
        }
        writeSectionCrc(bytes)
        return bytes
    }

    private class LiveProgramProvider(
        private val key: ServiceKey,
        private val includeOtherTransportDetail: Boolean = false,
    ) : ContentProvider() {
        val rows = mutableListOf<ContentValues>()

        override fun onCreate() = true

        override fun query(
            uri: Uri,
            projection: Array<out String>?,
            selection: String?,
            selectionArgs: Array<out String>?,
            sortOrder: String?,
        ): MatrixCursor =
            MatrixCursor(checkNotNull(projection)).apply {
                val other = includeOtherTransportDetail && uri == TvContract.buildChannelUri(9L)
                val sameTransport = includeOtherTransportDetail && uri == TvContract.buildChannelUri(8L)
                if (uri == TvContract.buildChannelUri(7L) || other || sameTransport) {
                    val tsid = if (other) 0x7777 else key.transportStreamId
                    val sid = if (sameTransport) 1049 else key.serviceId
                    val data =
                        JSONObject()
                            .put("schema", "maleicacid.tv.channel")
                            .put("schemaVersion", 1)
                            .put(
                                "serviceKey",
                                JSONObject()
                                    .put("originalNetworkId", key.originalNetworkId)
                                    .put("transportStreamId", tsid)
                                    .put("serviceId", sid),
                            ).put(
                                "tune",
                                JSONObject()
                                    .put("deliverySystem", "ISDB_T")
                                    .put("frequencyHz", 473142857)
                                    .put("streamIdType", "NONE"),
                            ).put("cas", JSONObject().put("requiresCas", false))
                            .put("diagnostics", JSONObject())
                    addRow(
                        arrayOf(
                            "lease-integration-test",
                            key.originalNetworkId,
                            tsid,
                            sid,
                            "TBS1",
                            "061",
                            "1",
                            data.toString().toByteArray(),
                        ),
                    )
                } else if (uri.pathSegments.first() == "channel") {
                    fun channel(
                        id: Long,
                        tsid: Int,
                        sid: Int,
                        type: String,
                    ) {
                        val values = listOf(id, key.originalNetworkId, tsid, sid)
                        addRow(if (TvContract.Channels.COLUMN_TYPE in columnNames) values + type else values)
                    }
                    channel(7L, key.transportStreamId, key.serviceId, TvContract.Channels.TYPE_ISDB_T)
                    channel(8L, key.transportStreamId, 1049, TvContract.Channels.TYPE_ISDB_T)
                    channel(1183L, key.transportStreamId, 1183, TvContract.Channels.TYPE_ISDB_T)
                    channel(9L, 0x7777, 1049, TvContract.Channels.TYPE_ISDB_S)
                } else if (uri.pathSegments.first() == "program") {
                    addCurrentPrograms(uri, this)
                }
            }

        private fun addCurrentPrograms(
            uri: Uri,
            cursor: MatrixCursor,
        ) {
            val start = uri.getQueryParameter("start_time")?.toLong() ?: return
            if (start != uri.getQueryParameter("end_time")?.toLong()) return
            val channel = uri.getQueryParameter("channel")?.toLong()
            rows
                .filter { row ->
                    row.getAsLong(TvContract.Programs.COLUMN_CHANNEL_ID) == channel &&
                        row.getAsLong(TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS) <= start &&
                        start < row.getAsLong(TvContract.Programs.COLUMN_END_TIME_UTC_MILLIS)
                }.forEach { row -> cursor.addRow(cursor.columnNames.map { row.get(it) }.toTypedArray()) }
        }

        override fun getType(uri: Uri): String? = null

        override fun insert(
            uri: Uri,
            values: ContentValues?,
        ): Uri {
            assertEquals(TvContract.Programs.CONTENT_URI, uri)
            rows += ContentValues(checkNotNull(values))
            return ContentUris.withAppendedId(uri, rows.size.toLong())
        }

        override fun update(
            uri: Uri,
            values: ContentValues?,
            selection: String?,
            selectionArgs: Array<out String>?,
        ) = 0

        override fun delete(
            uri: Uri,
            selection: String?,
            selectionArgs: Array<out String>?,
        ) = 0
    }

    // 実TS/HAL/JNIを共用し、SDKのnative I/Oだけを既存Shadowへ接続する。
    // 同じownerの飽和から候補切替までの時系列とfinallyによる解放を一続きで検査する。
    @Suppress("LongMethod", "NestedBlockDepth", "MaxLineLength")
    @Test(timeout = 60000)
    fun realTsBurstLossAndRetransmissionStayWithinCandidate() {
        val directory = File(checkNotNull(System.getProperty("realTs.fixtureDirectory")))
        val expected = JSONObject(File(directory, "expected.json").readText())
        val input = File(directory, expected.getString("fixture"))
        assertEquals(expected.getString("sha256"), sha256(input.readBytes()))
        val partialPf = expected.getJSONObject("partial_reception_pf_reference")
        val references = objects(expected.getJSONArray("section_reference")) + partialPf
        // 同じ実TS内のCRC正常なscheduleを含め、製品HALの出力を放送順に受け取る。
        val scheduleCounts = mapOf(0x50 to 38, 0x51 to 11, 0x58 to 40, 0x59 to 5)
        val scheduleReferences =
            scheduleCounts.map { (table, count) ->
                JSONObject().put("pid", 18).put("table_id", table).put("section_count", count)
            }
        val sections = runHal(input, expected, references + scheduleReferences)
        val (schedule, original) = sections.partition { it.pid == 18 && it.bytes.first().toInt() in scheduleCounts }
        assertEquals(scheduleCounts, schedule.groupingBy { it.bytes.first().toInt() }.eachCount())
        verifySections(original, references)
        AribSiEngine(ApplicationProvider.getApplicationContext()).use { engine ->
            val tuner = TunerFrontendLeaseTransitionTest.controller()
            val ingest = SectionIngestController(engine)
            tuner.setSectionIngestController(ingest)
            TunerFrontendLeaseTransitionTest.NativeTuner.successfulTunes = true
            val owner = ReflectionHelpers.getField<ControllerSerialExecutor>(tuner, "sectionExecutor")
            try {
                check(tuner.tuneForScan(TunerFrontendLeaseTransitionTest.terrestrial()).success)
                val pat = sections.first { it.pid == 0 }
                deliver(tuner, pat)
                awaitIdle(owner)
                tuner.updatePmtFilters(engine.pmtPidsForSectionFilters(), tuner.currentGeneration())
                // 同時配送の前提となるL-EIT購読を、このTS自身のSDT actualで確立する。
                deliver(tuner, sections.first { it.pid == TsPid.SDT_BAT.value })
                awaitIdle(owner)
                check(TsPid.L_EIT in filters(tuner))
                val baseline = ingest.transportLossSnapshot()
                val entered = CountDownLatch(1)
                val resume = CountDownLatch(1)
                val started = System.nanoTime()
                owner.executeControl {
                    entered.countDown()
                    check(resume.await(10, TimeUnit.SECONDS))
                }
                try {
                    check(entered.await(5, TimeUnit.SECONDS))
                    // EIT先行で既存16枠を占有し、他FilterのPAT/PMT/SDT/NITを含むburstを同時配送する。
                    schedule.take(16).forEach { deliver(tuner, it) }
                    assertEquals(16, owner.queue.size)
                    val rejectionBaseline = owner.dataCapacityRejectionCount()
                    val maxQueuedDiagnostics = handles(tuner).size
                    val groups = sections.groupBy { it.pid }
                    val callbacks = Executors.newFixedThreadPool(groups.size)
                    try {
                        val futures = groups.values.map { group -> callbacks.submit { group.forEach { deliver(tuner, it) } } }
                        futures.forEach { it.get(5, TimeUnit.SECONDS) }
                    } finally {
                        callbacks.shutdownNow()
                        check(callbacks.awaitTermination(5, TimeUnit.SECONDS))
                    }
                    assertEquals(sections.size.toLong(), owner.dataCapacityRejectionCount() - rejectionBaseline)
                    assertEquals(baseline.inputDeliveryLoss, ingest.inputDeliveryLossCount)
                    // 元のdata 16件と、Filterハンドルあたり最大1件の診断通知だけが待機する。
                    assertTrue(owner.queue.size in 17..(16 + maxQueuedDiagnostics))
                } finally {
                    resume.countDown()
                }
                awaitIdle(owner)
                val blockedNanos = System.nanoTime() - started
                assertEquals(
                    "candidateInputDeliveryLoss=${sections.size} candidateFilterOverflow=0",
                    ChannelScanController.candidateTransportLossDetail(baseline, ingest.transportLossSnapshot()),
                )
                assertTrue(!collectionComplete(engine))
                val replayStarted = System.nanoTime()
                replay(tuner, owner, sections)
                assertTrue(collectionComplete(engine))
                verifyServices(engine, expected)
                verifyPrograms(engine, expected)
                // 回復しても同じ候補内の喪失履歴は消さない。
                assertEquals(sections.size, ingest.inputDeliveryLossCount)
                val replayNanos = System.nanoTime() - replayStarted
                val staleFilter = filters(tuner).getValue(TsPid(17)).first()
                val staleHandle = handles(tuner).getValue(TsPid(17))
                val beforeReplacement = ingest.diagnostics()
                tuner.closeSectionFilter(TsPid(17))
                check(tuner.openSectionFilter(TsPid(17)).isOpen)
                val sdt = sections.first { it.pid == 17 }
                deliverStale(tuner, staleFilter, staleHandle, sdt)
                awaitIdle(owner)
                assertEquals(beforeReplacement, ingest.diagnostics())
                assertEquals(sections.size, ingest.inputDeliveryLossCount)
                // 候補境界は実scanと同じ旧Filter停止後resetを使用する。
                check(
                    tuner
                        .tuneForScan(TunerFrontendLeaseTransitionTest.terrestrial()) {
                            engine.reset(SiDiscoveryProfile.ISDB_T)
                            ingest.resetForTune()
                        }.success,
                )
                val nextBaseline = ingest.transportLossSnapshot()
                deliverStale(tuner, staleFilter, staleHandle, sdt)
                awaitIdle(owner)
                assertTrue(engine.serviceRegistrationSnapshot().services.isEmpty())
                deliver(tuner, pat)
                awaitIdle(owner)
                tuner.updatePmtFilters(engine.pmtPidsForSectionFilters(), tuner.currentGeneration())
                replay(tuner, owner, sections)
                assertTrue(collectionComplete(engine))
                assertEquals(null, ChannelScanController.candidateTransportLossDetail(nextBaseline, ingest.transportLossSnapshot()))
                verifyServices(engine, expected)
                val report = File(checkNotNull(System.getProperty("realTs.diagnosticsDirectory")), "section-burst.txt")
                report.writeText(
                    "sha256=${expected.getString(
                        "sha256",
                    )} sections=${sections.size} filters=${sections.map { it.pid }.distinct().size}\n" +
                        "scheduleCounts=$scheduleCounts metrics=${owner.metricsSnapshot()}\n" +
                        "assertedExpectations: peakPending=16 rejected=${sections.size} filterOverflow=0\n" +
                        "observedHostWallTime: blockedAndDrainNs=$blockedNanos replayNs=$replayNanos\n" +
                        "assertedExpectations: beforeReplayComplete=false afterReplayComplete=true " +
                        "nextCandidateLoss=0 nextCandidateComplete=true\n" +
                        "scope=syntheticOwnerSaturationAndManualReplay\n",
                )
                // ownerを停止せず放送順に連続配送し、p/f限定とschedule混在を同じ入力で比較する。
                for ((label, stream) in listOf("pf" to original, "mixed" to sections)) {
                    check(
                        tuner
                            .tuneForScan(TunerFrontendLeaseTransitionTest.terrestrial()) {
                                engine.reset(SiDiscoveryProfile.ISDB_T)
                                ingest.resetForTune()
                            }.success,
                    )
                    deliver(tuner, pat)
                    awaitIdle(owner)
                    tuner.updatePmtFilters(engine.pmtPidsForSectionFilters(), tuner.currentGeneration())
                    val window = tuner.beginSectionWindow()
                    try {
                        stream.forEach { deliver(tuner, it) }
                        awaitIdle(owner)
                    } finally {
                        report.appendText("$label ${tuner.finishSectionMetricsWindow(window)}\n")
                    }
                    val completeBeforeReplay = collectionComplete(engine)
                    report.appendText("$label loss=${ingest.transportLossSnapshot()} completeBeforeReplay=$completeBeforeReplay\n")
                    replay(tuner, owner, stream)
                    assertTrue(collectionComplete(engine))
                    report.appendText("$label completeAfterReplay=true\n")
                }
                verifyLiveRetransmission(tuner, owner, engine, ingest, sections, schedule, report)
            } finally {
                tuner.release()
            }
        }
    }

    @Test(timeout = 90000)
    fun setupScanCollectsAndRegistersSameServicesAfterCompletionAndCancellation() {
        val (expected, sections) = realTsSections()
        val context = ApplicationProvider.getApplicationContext<Context>()
        val provider = TvProviderVisibilityTransactionTest.VisibilityProvider()
        provider.attachInfo(context, ProviderInfo().apply { authority = TvContract.AUTHORITY })
        ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
        val sdk = TunerFrontendLeaseTransitionTest.NativeTuner
        sdk.successfulTunes = true
        var lateCallback: (() -> Unit)? = null
        try {
            var initialRows: Map<Int, Long>? = null
            for (phase in listOf("initial", "rescan", "cancel", "after-cancel")) {
                val cancelled = phase == "cancel"
                val before = provider.updatedIds.size
                lateCallback = runSetupCandidate(context, sections, expected, cancelled, lateCallback)
                val rows = provider.registeredRows(expected, phase)
                if (initialRows == null) initialRows = rows else assertEquals(phase, initialRows, rows)
                if (cancelled) assertEquals(phase, before, provider.updatedIds.size)
            }
        } finally {
            sdk.onTuneRequest = null
            sdk.successfulTunes = false
            provider.database.close()
        }
    }

    // setupタスクと同じ寿命でengine/controllerを生成し、途中取消しとfinallyの解放を同じ時系列で追う。
    @Suppress("LongMethod", "NestedBlockDepth")
    private fun runSetupCandidate(
        context: Context,
        sections: List<RealTsSection>,
        expected: JSONObject,
        cancelAfterPat: Boolean,
        previousCallback: (() -> Unit)?,
    ): () -> Unit =
        AribSiEngine(context).use { engine ->
            val controller = ChannelScanController(context, "real-ts-setup", engine, ScanPurpose.SETUP_SCAN)
            val tuner = ReflectionHelpers.getField<TunerController>(controller, "tunerController")
            val owner = ReflectionHelpers.getField<ControllerSerialExecutor>(tuner, "sectionExecutor")
            val worker = Executors.newSingleThreadExecutor()
            val tuned = CountDownLatch(1)
            TunerFrontendLeaseTransitionTest.NativeTuner.onTuneRequest = { tuned.countDown() }
            try {
                val scan =
                    worker.submit<ChannelScanController.ScanResult> {
                        controller.startInitialScan(listOf(TunerFrontendLeaseTransitionTest.terrestrial()))
                    }
                check(tuned.await(5, TimeUnit.SECONDS))
                // tuneと初期Filter開始は同じowner操作。後続controlでcommit完了を待つ。
                tuner.currentGeneration()
                val sdk = checkNotNull(TunerFrontendLeaseTransitionTest.NativeTuner.current)
                val patFilter = filters(tuner).getValue(TsPid(0)).single()
                val pat = sections.first { it.pid == 0 }
                previousCallback?.invoke()
                awaitIdle(owner)
                assertTrue(engine.pmtPidsForSectionFilters().isEmpty())
                val late = {
                    sdk.filterCallbacks.getValue(patFilter).onFilterEvent(patFilter, arrayOf(sectionEvent(pat)))
                }

                // Robolectricの停止時計を実経過時間で進め、製品のpoll/期限判定を動かす。
                val origin = System.nanoTime()
                var advancedMs = 0L

                fun tick() {
                    val elapsed = TimeUnit.NANOSECONDS.toMillis(System.nanoTime() - origin)
                    ShadowSystemClock.advanceBy(Duration.ofMillis(elapsed - advancedMs))
                    advancedMs = elapsed
                }
                for (section in sections) {
                    tick()
                    deliverIfOpen(tuner, owner, sdk, section)
                    if (cancelAfterPat && section.pid == 0) {
                        assertTrue(engine.pmtPidsForSectionFilters().isNotEmpty())
                        controller.cancelScan()
                        break
                    }
                }
                while (!scan.isDone) {
                    check(advancedMs < 20000) { "setup scanが終了しません" }
                    Thread.sleep(20)
                    tick()
                }
                verifySetupResult(scan.get(), cancelAfterPat, engine, expected, sdk)
                late
            } finally {
                controller.cancelScan()
                worker.shutdown()
                try {
                    check(worker.awaitTermination(5, TimeUnit.SECONDS))
                } finally {
                    controller.close()
                }
                assertTrue(owner.awaitTermination(5, TimeUnit.SECONDS))
                val released = checkNotNull(TunerFrontendLeaseTransitionTest.NativeTuner.current)
                assertEquals(1, released.fullClosed)
                assertEquals(1, released.trm.frontendReleases)
            }
        }

    private fun verifySetupResult(
        result: ChannelScanController.ScanResult,
        cancelAfterPat: Boolean,
        engine: AribSiEngine,
        expected: JSONObject,
        sdk: TunerFrontendLeaseTransitionTest.NativeTuner,
    ) {
        val outcome =
            if (cancelAfterPat) {
                ChannelScanController.ScanTerminalOutcome.CANCELLED
            } else {
                ChannelScanController.ScanTerminalOutcome.COMPLETED
            }
        assertEquals(result.toString(), outcome, result.terminal.outcome)
        assertEquals(result.toString(), if (cancelAfterPat) 0 else 1, result.successfulCandidates)
        assertEquals(result.toString(), if (cancelAfterPat) 0 else 3, result.published)
        if (!cancelAfterPat) verifyServices(engine, expected)
        for (filter in sdk.filters) {
            assertEquals(1, Shadow.extract<TunerFrontendLeaseTransitionTest.NativeFilter>(filter).closes)
        }
    }

    // 元TSのPCR間隔で再生し、受付を拒否した表が送出順そのままで回復することを検査する。
    @Suppress("LongMethod", "LongParameterList", "MagicNumber")
    private fun verifyLiveRetransmission(
        tuner: TunerController,
        owner: ControllerSerialExecutor,
        engine: AribSiEngine,
        ingest: SectionIngestController,
        sections: List<RealTsSection>,
        schedule: List<RealTsSection>,
        report: File,
    ) {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val service = ServiceKey(32739, 32739, 1048)
        val provider = LiveProgramProvider(service)
        provider.attachInfo(context, ProviderInfo().apply { authority = TvContract.AUTHORITY })
        ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
        val tune =
            tuner.tuneForLive(TvContract.buildChannelUri(7L)) {
                engine.reset(SiDiscoveryProfile.ISDB_T)
                ingest.resetForTune()
            }
        check(tune.success) { tune.message }
        // PMTの入口だけ先に作る。PATとPMT自体は最初の放送copyが拒否されるまで入力しない。
        val pmts = sections.filter { it.bytes[0] == 0x02.toByte() }.map { TsPid(it.pid) }.toSet()
        tuner.updatePmtFilters(pmts, tune.generation)
        val required = setOf(0, 257)
        val resent = mutableMapOf<Int, Long>()
        val rejected = mutableMapOf<Int, Pair<RealTsSection, Long>>()
        val slots = ReflectionHelpers.getField<Semaphore>(owner, "pendingDataSlots")
        val initialRejections = owner.dataCapacityRejectionCount()
        val initialLoss = ingest.inputDeliveryLossCount
        val entered = CountDownLatch(1)
        val resume = CountDownLatch(1)
        owner.executeControl {
            entered.countDown()
            check(resume.await(5, TimeUnit.SECONDS))
        }
        val started = System.nanoTime()
        try {
            check(entered.await(1, TimeUnit.SECONDS))
            // 同じPIDのSDT-otherは通常枠を使い、EITと合わせても専用の2枠には入れない。
            val sdt = sections.first { it.pid == 17 && it.bytes[0].toInt() == 0x42 }
            val other = sdt.bytes.clone()
            other[0] = 0x46
            ByteBuffer.wrap(other).putShort(3, 0x1234)
            writeSectionCrc(other)
            schedule.take(13).forEach { deliver(tuner, it) }
            repeat(2) { deliver(tuner, sdt.copy(bytes = other)) }
            // data枠と即時拒否を確認する。診断controlはdata許可枠を消費しない。
            assertEquals(2, slots.availablePermits())
            val nit = sections.first { it.pid == 16 && it.bytes[0].toInt() == 0x40 }
            assertEquals(1L, owner.dataCapacityRejectionCount() - initialRejections)
            assertEquals(initialLoss, ingest.inputDeliveryLossCount)
            for (section in sections) {
                // 27 MHzのPCR差220998172 ticks / 93699 packets。
                TimeUnit.NANOSECONDS.sleep(started + section.packet * 87_355L - System.nanoTime())
                val before = owner.dataCapacityRejectionCount()
                deliver(tuner, section)
                if (section === nit) {
                    assertEquals(before, owner.dataCapacityRejectionCount())
                    assertEquals(1, slots.availablePermits())
                    // 次のNITは固定TS内でSDTより先に再送される。追加の複製は投入しない。
                }
                if (section === sdt) {
                    assertEquals(before, owner.dataCapacityRejectionCount())
                    assertEquals(0, slots.availablePermits())
                    // SDT-actual自身も合計16件の上限を超えられない。
                    deliver(tuner, sdt)
                    assertEquals(before + 1, owner.dataCapacityRejectionCount())
                    assertEquals(0, slots.availablePermits())
                    assertEquals(initialLoss, ingest.inputDeliveryLossCount)
                    val expectedLoss = owner.dataCapacityRejectionCount() - initialRejections
                    assertEquals(required, rejected.keys)
                    resume.countDown()
                    awaitIdle(owner)
                    // 現行Filterへの診断帰属はowner再開後に検査する。
                    assertEquals(expectedLoss, (ingest.inputDeliveryLossCount - initialLoss).toLong())
                    verifyActualAdmission(ingest)
                    check(!collectionComplete(engine))
                }
                if (section.pid !in required) continue
                val elapsedMs = TimeUnit.NANOSECONDS.toMillis(System.nanoTime() - started)
                if (owner.dataCapacityRejectionCount() > before) {
                    rejected.putIfAbsent(section.pid, section to elapsedMs)
                } else if (rejected[section.pid]?.first?.bytes?.contentEquals(section.bytes) == true) {
                    resent.putIfAbsent(section.pid, elapsedMs)
                }
            }
        } finally {
            resume.countDown()
        }
        awaitIdle(owner)
        assertEquals(required, rejected.keys)
        assertEquals(required, resent.keys)
        assertTrue(ingest.inputDeliveryLossCount >= required.size)
        assertEquals(tune.generation, tuner.currentGeneration())
        assertTrue(collectionComplete(engine))
        assertTrue(
            engine
                .publicationSnapshotReader()
                .invoke()
                .services
                .any { it.serviceKey == service && it.name == "TBS1" },
        )
        report.appendText("live generation=${tune.generation} completeBeforeResend=false completeAfterResend=true\n")
        for ((pid, observation) in rejected) {
            val (section, rejectedMs) = observation
            val acceptedMs = resent.getValue(pid)
            assertTrue(acceptedMs > rejectedMs)
            val version = (section.bytes[5].toInt() ushr 1) and 31
            report.appendText(
                "live generation=${tune.generation} pid=$pid version=$version section=${section.bytes[6]} " +
                    "rejectedMs=$rejectedMs acceptedMs=$acceptedMs\n",
            )
        }
    }

    private fun verifyActualAdmission(ingest: SectionIngestController) {
        assertTrue(ingest.sdtDeliveryDiagnostic().contains("sdtActualDropped=1 sdtOtherDropped=1"))
        val nit = ingest.nitDeliveryDiagnostic()
        assertTrue(nit, nit.contains("nitActualDropped=1 "))
        for (table in listOf(0x40, 0x42)) {
            val actual = ingest.diagnostics().single { it.tableId == table && it.status == SiStatus.OK }
            assertEquals(1, actual.acceptedCount)
        }
    }

    private fun collectionComplete(engine: AribSiEngine): Boolean {
        val snapshot = engine.serviceRegistrationSnapshot()
        val complete =
            SiCollectionRequirements(ChannelScanController.PublishMode.SETUP_SCAN, SiDiscoveryProfile.ISDB_T)
                .evaluate(snapshot)
                .complete
        val outcome =
            ChannelScanController.collectionOutcome(
                complete,
                2_000,
                1_200,
                snapshot.semanticFactsByServiceKey.size,
                ChannelScanController.SiCollectionPolicy(),
                allowStablePartial = false,
            )
        return outcome == ChannelScanController.SiCollectionOutcome.COMPLETE
    }

    private fun handles(tuner: TunerController): Map<TsPid, TunerController.SectionFilterHandle> =
        ReflectionHelpers.getField(tuner, "sectionFilterHandles")

    private fun deliver(
        tuner: TunerController,
        section: RealTsSection,
    ) {
        val pid = TsPid(section.pid)
        val open = filters(tuner)
        // 再選局後、SDTでL-EITを購読するまでの録画packetにはSDKのcallbackが発生しない。
        if (pid == TsPid.L_EIT && pid !in open) return
        val filter = open.getValue(pid).first()
        deliver(checkNotNull(TunerFrontendLeaseTransitionTest.NativeTuner.current), filter, section)
    }

    private fun deliverStale(
        tuner: TunerController,
        filter: Filter,
        handle: TunerController.SectionFilterHandle,
        section: RealTsSection,
    ) {
        // close前にread済みだったbytesの後着。製品にテスト入口を追加しない。
        val method = TunerController::class.java.declaredMethods.single { it.name.startsWith("deliverSectionRead") }
        method.isAccessible = true
        method.invoke(tuner, filter, section.bytes, section.bytes.size, handle)
    }

    private fun replay(
        tuner: TunerController,
        owner: ControllerSerialExecutor,
        sections: List<RealTsSection>,
    ) {
        sections.forEach {
            deliver(tuner, it)
            awaitIdle(owner)
        }
    }

    private fun verifyIngest(
        engine: AribSiEngine,
        sections: List<RealTsSection>,
    ) {
        val controller = SectionIngestController(engine)
        val ignored = mutableListOf<Pair<Int, Int>>()
        sections.forEach { section ->
            val status = controller.onSection(checkNotNull(TsPid.fromOrNull(section.pid)), section.bytes).status
            assertTrue(
                "pid=${section.pid} status=$status",
                status == SiStatus.OK || status == ignoredUnsupportedPidOrTable,
            )
            if (status == ignoredUnsupportedPidOrTable) {
                ignored += section.pid to (section.bytes.first().toInt() and 255)
            }
        }
        // 元TSの397番packetにPMTがあり、最初のPATは418番packetにある。
        assertEquals(listOf(257 to 2), ignored)
    }

    private fun verifyServices(
        engine: AribSiEngine,
        expected: JSONObject,
    ) {
        val builder = ServiceListBuilder(engine)
        val snapshot = builder.snapshot()
        val actual = snapshot.associateBy { it.serviceKey.serviceId }
        val services = objects(expected.getJSONArray("services"))
        assertEquals(services.size, snapshot.size)
        assertEquals(services.map { it.getInt("service_id") }.toSet(), actual.keys)
        services.forEach { reference ->
            val service = actual.getValue(reference.getInt("service_id"))
            assertEquals(expected.getInt("original_network_id"), service.serviceKey.originalNetworkId)
            assertEquals(expected.getInt("transport_stream_id"), service.serviceKey.transportStreamId)
            verifyService(service, reference)
        }
        val registration = engine.serviceRegistrationSnapshot()
        services.forEach { reference ->
            val service = actual.getValue(reference.getInt("service_id"))
            val facts = checkNotNull(registration.semanticFactsByServiceKey[service.serviceKey])
            assertEquals(reference.getBoolean("partial_reception"), facts.partialReception)
            assertEquals(reference.getBoolean("eit_present_following"), facts.eitPresentFollowing)
            assertEquals(reference.getBoolean("eit_schedule"), facts.eitSchedule)
        }
        val selectedService = actual.getValue(expected.getInt("selected_service_id"))
        val captionStream = selectedService.streams.single { it.elementaryPid.value == 276 }
        assertTrue(captionStream.isCaption)
        assertTrue(TunerSelectionPolicy.isCaptionStream(captionStream))
        assertTrue(
            AribComponentProjectionPolicy
                .componentsForService(selectedService)
                .subtitle
                .any { it.esPid == captionStream.elementaryPid },
        )
        val broadcastSystem = ServicePolicyEvaluator.expectedSmdBroadcastSystem(SiDiscoveryProfile.ISDB_T)
        val ready =
            registration.services.filter { service ->
                val decision =
                    ServicePolicyEvaluator.evaluate(
                        facts = registration.semanticFactsByServiceKey[service.serviceKey],
                        fallbackKey = service.serviceKey,
                        expectedSmdBroadcastSystem = broadcastSystem,
                    )
                decision.registrationReady
            }
        assertEquals(setOf(1048, 1049, 1432), ready.map { it.serviceKey.serviceId }.toSet())
    }

    private fun verifyService(
        service: AribService,
        reference: JSONObject,
    ) {
        assertEquals(reference.getString("name"), service.name)
        assertEquals(reference.getInt("service_type"), service.serviceType)
        assertEquals(reference.getInt("pmt_pid"), service.pmtPid?.value)
        val pcr = if (reference.isNull("pcr_pid")) null else reference.getInt("pcr_pid")
        assertEquals(pcr, service.pcrPid?.value)
        assertEquals(reference.getBoolean("free_ca_mode"), service.freeCaMode)
        val streams =
            objects(reference.getJSONArray("elementary_streams"))
                .map { it.getInt("pid") to it.getInt("stream_type") }
                .sortedBy { it.first }
        assertEquals(streams, service.streams.map { it.elementaryPid.value to it.streamType }.sortedBy { it.first })
        val descriptors =
            objects(reference.getJSONArray("program_ca_descriptors")).map {
                it.getInt("ca_system_id") to it.getInt("ca_pid")
            }
        val actualDescriptors =
            service.serviceScopedCaDescriptors
                .filter { it.scope == CaDescriptorScope.PROGRAM }
                .map { it.caSystemId to it.caPid?.value }
        assertEquals(descriptors, actualDescriptors)
    }

    private fun verifyPrograms(
        engine: AribSiEngine,
        expected: JSONObject,
    ) {
        val snapshot = engine.publicationSnapshotReader().invoke()
        val events =
            snapshot.programs.events.filter {
                it.serviceKey.serviceId == expected.getInt("selected_service_id") && it.source.tableId == 0x4e
            }
        val partialKey =
            ServiceKey(expected.getInt("original_network_id"), expected.getInt("transport_stream_id"), 1432)
        val partialEvents = snapshot.programs.events.filter { it.serviceKey == partialKey && it.source.tableId == 0x4e }
        assertTrue(partialEvents.all { it.source.pid.value == 0x0027 })
        val sections = objects(expected.getJSONArray("partial_reception_pf_events_by_section"))
        val bySection =
            sections.associate { reference ->
                val ids = reference.getJSONArray("event_ids")
                reference.getInt("section_number") to (0 until ids.length()).map(ids::getInt).sorted()
            }
        assertEquals(
            bySection,
            partialEvents.groupBy { it.source.sectionNumber }.mapValues { (_, events) ->
                events.map { it.eventId }.sorted()
            },
        )
        val table =
            engine.serviceRegistrationSnapshot().eitInstances.single {
                it.serviceKey == partialKey && it.tableId == 0x4e &&
                    it.currentNextIndicator
            }
        assertTrue(table.complete)
        assertEquals(bySection.keys, table.safeSections.toSet())
        val references = objects(expected.getJSONArray("selected_service_pf_events"))
        assertEquals(references.map { it.getInt("event_id") }.sorted(), events.map { it.eventId }.sorted())
        references.forEach { reference ->
            val event = events.single { it.eventId == reference.getInt("event_id") }
            assertEquals(expected.getInt("original_network_id"), event.serviceKey.originalNetworkId)
            assertEquals(expected.getInt("transport_stream_id"), event.serviceKey.transportStreamId)
            assertEquals(reference.getLong("start_time_unix_ms"), event.startTimeMillis)
            assertEquals(reference.getLong("duration_ms"), event.durationMillis)
        }
    }

    // 録画をSDKのSection callbackへ通し、SessionのAV開始とTIF通知を別々に観測する。
    @Suppress("LongMethod")
    private fun verifySessionStartsBeforeSdt(
        sections: List<RealTsSection>,
        expected: JSONObject,
    ) {
        val key =
            ServiceKey(
                expected.getInt("original_network_id"),
                expected.getInt("transport_stream_id"),
                expected.getInt("selected_service_id"),
            )
        val context = ApplicationProvider.getApplicationContext<Context>()
        val provider = LiveProgramProvider(key)
        provider.attachInfo(context, ProviderInfo().apply { authority = TvContract.AUTHORITY })
        ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
        val parentalEnabled = AtomicBoolean(false)
        val ratingQueries = AtomicInteger()
        val ratingContext = withTestParentalControls(context, parentalEnabled)
        val session = MaleicacidLiveSession(ratingContext, ratingContext, "lease-integration-test", "before-sdt")
        val ratingQueryFailed = AtomicBoolean(false)
        val resolver = testRatings(key, ratingQueries, ratingQueryFailed)
        ReflectionHelpers.setField(session, "currentProgramRatingResolver", resolver)
        val texture = SurfaceTexture(0)
        val surface = Surface(texture)
        val notifications = mutableListOf<String>()
        val accessNotifications = mutableListOf<String>()
        val trackSelections = mutableListOf<Pair<Int, String?>>()
        observeEarlyTrackNotifications(session, notifications, accessNotifications, trackSelections)
        val owner = ReflectionHelpers.getField<LifecycleSerialExecutor>(session, "sessionExecutor")
        val tuner = ReflectionHelpers.getField<TunerController>(session, "tunerController")
        val tunerOwner = ReflectionHelpers.getField<ControllerSerialExecutor>(tuner, "sectionExecutor")
        val pipeline = ReflectionHelpers.getField<PlaybackPipeline>(tuner, "playbackPipeline")
        val engine = ReflectionHelpers.getField<AribSiEngine>(session, "aribSiEngine")
        val sdk = TunerFrontendLeaseTransitionTest.NativeTuner
        val previousTuneSuccess = sdk.successfulTunes
        try {
            sdk.successfulTunes = true
            assertTrue(session.onSetSurface(surface))
            assertTrue(session.onTune(TvContract.buildChannelUri(7L)))
            owner.callControl(5000L) {
                assertEquals(key, ReflectionHelpers.getField<ServiceKey>(session, "currentService"))
            }
            val patNit = sections.filter { it.pid == 0 || (it.pid == 16 && it.bytes.first().toInt() == 0x40) }
            replay(tuner, tunerOwner, patNit)
            drainLiveSession(owner)
            assertNull(ReflectionHelpers.getField<Filter?>(pipeline, "videoFilter"))
            val pmtPid = checkNotNull(engine.publicationSnapshotReader().invoke().pmtPids[key])
            val pmt = sections.first { it.pid == pmtPid.value }
            replay(tuner, tunerOwner, listOf(pmt))
            drainLiveSession(owner)
            assertTrue(ServicePolicyEvaluator.evaluateLive(engine.liveControlSnapshot(key), key).requiresCas)
            assertNull(ReflectionHelpers.getField<Filter?>(pipeline, "videoFilter"))

            // 初期化失敗の通知をcontroller ownerで消費し、同じ選局世代で比較する。
            awaitIdle(tunerOwner)
            drainLiveSession(owner)
            val protectedGeneration = tuner.currentGeneration()
            val cas = ReflectionHelpers.getField<CasController>(session, "casController")
            assertEquals(protectedGeneration, ReflectionHelpers.getField<Long?>(cas, "terminalReceiveGeneration"))
            val unresolved = withShortCaDescriptor(pmt.bytes)
            replay(tuner, tunerOwner, listOf(pmt.copy(bytes = unresolved)))
            drainLiveSession(owner)
            assertFalse(ServicePolicyEvaluator.evaluateLive(engine.liveControlSnapshot(key), key).casDecisionReady)
            assertNull(ReflectionHelpers.getField<Filter?>(pipeline, "videoFilter"))
            val clear = clearPlaybackPmt(unresolved)
            parentalEnabled.set(true)
            replay(tuner, tunerOwner, listOf(pmt.copy(bytes = clear)))
            drainLiveSession(owner)
            assertTrue(ServicePolicyEvaluator.evaluateLive(engine.liveControlSnapshot(key), key).liveInputReady)
            assertNull(ReflectionHelpers.getField<Filter?>(pipeline, "videoFilter"))
            assertNull(ReflectionHelpers.getField<Filter?>(pipeline, "audioFilter"))
            assertTrue(accessNotifications.toString(), accessNotifications.isEmpty())
            assertEquals(0, ratingQueries.get())

            parentalEnabled.set(false)
            val clearWithControlsDisabled = withNextPmtVersion(clear)
            replay(tuner, tunerOwner, listOf(pmt.copy(bytes = clearWithControlsDisabled)))
            drainLiveSession(owner)
            assertEquals(0, ratingQueries.get())
            assertEquals(protectedGeneration, tuner.currentGeneration())
            assertEquals(protectedGeneration, ReflectionHelpers.getField<Long?>(cas, "terminalReceiveGeneration"))
            assertTrue(ReflectionHelpers.getField<Filter?>(pipeline, "videoFilter") != null)
            assertTrue(ReflectionHelpers.getField<Filter?>(pipeline, "audioFilter") != null)
            assertFalse(ServicePolicyEvaluator.evaluateLive(engine.liveControlSnapshot(key), key).registrationReady)
            // 字幕有効時でも未登録trackが漏れないことを確認する。
            session.onSetCaptionEnabled(true)
            drainLiveSession(owner)
            // Codecの出力情報の受け口を呼び、早く開始した経路から未登録trackが漏れないことを確認する。
            owner.callControl(5000L) {
                val info = PlaybackPipeline.VideoFormatInfo(2, "video/mpeg2", 1920, 1080)
                ReflectionHelpers.callInstanceMethod<Unit>(
                    session,
                    "updateCurrentProgramVideoMetadata",
                    ReflectionHelpers.ClassParameter.from(Long::class.javaPrimitiveType, pipeline.playbackGeneration),
                    ReflectionHelpers.ClassParameter.from(PlaybackPipeline.VideoFormatInfo::class.java, info),
                )
                verifySuperimposeBeforeRegistration(session, tuner)
                verifySubtitleBeforeRegistration(session, tuner)
                val actual: Pair<Long, PlaybackPipeline.VideoFormatInfo>? =
                    ReflectionHelpers.getField(session, "videoTrackFormat")
                assertEquals(pipeline.playbackGeneration to info, actual)
            }
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            assertTrue(notifications.toString(), notifications.isEmpty())
            parentalEnabled.set(true)
            owner.callControl(5000L) {
                useSatellitePresentRatingBeforeSdt(session, engine.liveControlSnapshot(key), key, parentalEnabled)
            }
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            assertEquals(0, ratingQueries.get())
            assertTrue(ReflectionHelpers.getField<Filter?>(pipeline, "videoFilter") != null)
            accessNotifications.clear()
            ratingQueryFailed.set(true)
            val sdt = sections.filter { it.pid == 17 && it.bytes.first().toInt() == 0x42 }
            replay(tuner, tunerOwner, sdt.map { it.copy(bytes = withPfNotBroadcast(it.bytes, key.serviceId)) })
            drainLiveSession(owner)
            assertTrue(ServicePolicyEvaluator.evaluateLive(engine.liveControlSnapshot(key), key).registrationReady)
            val factsAfterSdt = checkNotNull(engine.publicationSnapshotReader().invoke().semanticFactsByServiceKey[key])
            assertFalse(factsAfterSdt.onlySdtActualMissing)
            assertEquals(false, factsAfterSdt.eitPresentFollowing)
            assertTrue(notifications.contains("onTracksChanged"))
            assertTrue(notifications.contains("onTrackSelected"))
            verifyTrackWithdrawalAndRepublish(session, owner, trackSelections)
            assertTrue(accessNotifications.toString(), accessNotifications.isEmpty())
            assertTrue(ratingQueries.get() > 0)
            assertNull(ReflectionHelpers.getField<Filter?>(pipeline, "videoFilter"))
            assertEquals("UNKNOWN", ReflectionHelpers.getField<Any>(session, "lastParentalAccessState").toString())

            ratingQueryFailed.set(false)
            owner.callControl(5000L) { reevaluateSessionRating(session) }
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            assertEquals(listOf("onContentBlocked"), accessNotifications)
            assertNull(ReflectionHelpers.getField<Filter?>(pipeline, "videoFilter"))

            parentalEnabled.set(false)
            val clearWithRegistration = withNextPmtVersion(clearWithControlsDisabled)
            replay(tuner, tunerOwner, listOf(pmt.copy(bytes = clearWithRegistration)))
            drainLiveSession(owner)
            assertTrue(ReflectionHelpers.getField<Filter?>(pipeline, "videoFilter") != null)
            val protectedAgain = withNextPmtVersion(pmt.bytes, clearWithRegistration[5])
            replay(tuner, tunerOwner, listOf(pmt.copy(bytes = protectedAgain)))
            drainLiveSession(owner)
            assertTrue(ServicePolicyEvaluator.evaluateLive(engine.liveControlSnapshot(key), key).requiresCas)
            assertEquals(protectedGeneration, tuner.currentGeneration())
            assertEquals(protectedGeneration, ReflectionHelpers.getField<Long?>(cas, "terminalReceiveGeneration"))
            assertNull(ReflectionHelpers.getField<Filter?>(pipeline, "videoFilter"))
        } finally {
            session.onRelease()
            check(owner.awaitTermination(5, TimeUnit.SECONDS))
            sdk.successfulTunes = previousTuneSuccess
            surface.release()
            texture.release()
        }
    }

    // 収録TS由来のPMT/NITを使い、衛星の型付きsnapshot境界だけを差し替える。
    private fun useSatellitePresentRatingBeforeSdt(
        session: MaleicacidLiveSession,
        snapshot: LivePlaybackSnapshot,
        key: ServiceKey,
        parentalEnabled: AtomicBoolean,
    ) {
        val facts = snapshot.semanticFactsByServiceKey.getValue(key)
        val satelliteFacts = facts.copy(smd = facts.smd.copy(broadcastSystem = BroadcastSystem.ISDB_S_BS))
        val present =
            AribEvent(
                serviceKey = key,
                stableIdentity = ProviderDataBridge.buildProgramKey(key, 21),
                eventId = 21,
                startTimeMillis = System.currentTimeMillis() - 1000L,
                durationMillis = 60_000L,
                title = "先行視聴",
                description = "",
                source = AribProgramSource(tableId = 0x4e),
            ).let {
                it.copy(descriptors = it.descriptors.copy(parentalRatings = listOf(AribParentalRating("JPN", 1))))
            }
        val early =
            snapshot.copy(
                semanticFactsByServiceKey = mapOf(key to satelliteFacts),
                programs =
                    snapshot.programs.copy(
                        discoveryProfile = SiDiscoveryProfile.BS,
                        semanticFactsByServiceKey = mapOf(key to satelliteFacts),
                        events = listOf(present),
                        eitInstances =
                            listOf(
                                EitInstanceState(
                                    serviceKey = key,
                                    tableId = 0x4e,
                                    version = 0,
                                    currentNextIndicator = true,
                                    lastSectionNumber = 0,
                                    receivedSections = listOf(0),
                                    missingSections = emptyList(),
                                    safeSections = listOf(0),
                                    complete = true,
                                    inconsistent = false,
                                ),
                            ),
                    ),
            )
        val policy = ServicePolicyEvaluator.evaluateLive(early, key)
        assertTrue(policy.liveInputReady)
        assertFalse(policy.registrationReady)
        ReflectionHelpers.setField(session, "currentRatingProfile", AribRatingMapper.BroadcastProfile.BS_CS)
        ReflectionHelpers.setField(session, "latestLiveSnapshot", early)
        reevaluateSessionRating(session)
        verifyEarlyUnblockExpiresWhenPresentDisappears(session, early, present)
        verifyEarlyUnblockTracksObservedPresentWhileControlsOff(session, early, present, parentalEnabled)
        reevaluateSessionRating(session)
    }

    private fun verifyEarlyUnblockExpiresWhenPresentDisappears(
        session: MaleicacidLiveSession,
        early: LivePlaybackSnapshot,
        present: AribEvent,
    ) {
        val grants = ReflectionHelpers.getField<TemporaryContentUnblocks>(session, "temporaryUnblocks")
        val descriptor = AribParentalRating("JPN", 12)
        val rating =
            checkNotNull(AribRatingMapper.toTvContentRating(descriptor, AribRatingMapper.BroadcastProfile.BS_CS))
        val now = System.currentTimeMillis()
        val elapsed = SystemClock.elapsedRealtime()
        assertTrue(grants.grant(rating, present.startTimeMillis + present.durationMillis, now, elapsed))

        val blocked = present.copy(descriptors = present.descriptors.copy(parentalRatings = listOf(descriptor)))
        val programs = early.programs.copy(events = listOf(blocked))
        val missing = programs.copy(events = emptyList(), eitInstances = emptyList())
        ReflectionHelpers.setField(session, "latestLiveSnapshot", early.copy(programs = missing))
        ReflectionHelpers.callInstanceMethod<Any>(session, "contentAccessDecision")
        assertTrue(grants.contains(rating, now, elapsed))

        val empty =
            programs.copy(events = emptyList(), eitInstances = programs.eitInstances.map { it.copy(version = 1) })
        ReflectionHelpers.setField(session, "latestLiveSnapshot", early.copy(programs = empty))
        ReflectionHelpers.callInstanceMethod<Any>(session, "contentAccessDecision")
        assertFalse(grants.contains(rating, now, elapsed))

        val reappeared = empty.copy(events = listOf(blocked.copy(source = blocked.source.copy(version = 1))))
        ReflectionHelpers.setField(session, "latestLiveSnapshot", early.copy(programs = reappeared))
        val decision = ReflectionHelpers.callInstanceMethod<Any>(session, "contentAccessDecision")
        assertEquals("Block", decision.javaClass.simpleName)
        assertFalse(grants.contains(rating, now, elapsed))
        ReflectionHelpers.setField(session, "latestLiveSnapshot", early)
    }

    private fun verifyEarlyUnblockTracksObservedPresentWhileControlsOff(
        session: MaleicacidLiveSession,
        early: LivePlaybackSnapshot,
        present: AribEvent,
        parentalEnabled: AtomicBoolean,
    ) {
        val grants = ReflectionHelpers.getField<TemporaryContentUnblocks>(session, "temporaryUnblocks")
        val descriptor = AribParentalRating("JPN", 12)
        val rating =
            checkNotNull(AribRatingMapper.toTvContentRating(descriptor, AribRatingMapper.BroadcastProfile.BS_CS))
        val now = System.currentTimeMillis()
        val elapsed = SystemClock.elapsedRealtime()
        val blocked = present.copy(descriptors = present.descriptors.copy(parentalRatings = listOf(descriptor)))
        val programs = early.programs.copy(events = listOf(blocked))
        grants.updateProgram(present.serviceKey, present.eventId)
        assertTrue(grants.grant(rating, present.startTimeMillis + present.durationMillis, now, elapsed))
        parentalEnabled.set(false)

        fun refresh(snapshot: ProgramPublishSnapshot) {
            ReflectionHelpers.setField(session, "latestLiveSnapshot", early.copy(programs = snapshot))
            ReflectionHelpers.callInstanceMethod<Unit>(
                session,
                "refreshCurrentProgramRatingState",
                ReflectionHelpers.ClassParameter.from(Boolean::class.javaPrimitiveType, false),
            )
        }
        refresh(programs.copy(events = emptyList(), eitInstances = emptyList()))
        assertTrue(grants.contains(rating, now, elapsed))
        val shortened = blocked.copy(durationMillis = 30_000L)
        refresh(programs.copy(events = listOf(shortened)))
        assertFalse(grants.contains(rating, shortened.startTimeMillis + shortened.durationMillis, elapsed))
        grants.updateProgram(present.serviceKey, present.eventId)
        assertTrue(grants.grant(rating, present.startTimeMillis + present.durationMillis, now, elapsed))
        val empty =
            programs.copy(events = emptyList(), eitInstances = programs.eitInstances.map { it.copy(version = 1) })
        refresh(empty)
        assertFalse(grants.hasGrants)
        refresh(empty.copy(events = listOf(blocked.copy(source = blocked.source.copy(version = 1)))))
        parentalEnabled.set(true)
        val decision = ReflectionHelpers.callInstanceMethod<Any>(session, "contentAccessDecision")
        assertEquals("Block", decision.javaClass.simpleName)
        ReflectionHelpers.setField(session, "latestLiveSnapshot", early)
    }

    private fun verifyTrackWithdrawalAndRepublish(
        session: MaleicacidLiveSession,
        owner: LifecycleSerialExecutor,
        trackSelections: MutableList<Pair<Int, String?>>,
    ) {
        val handler = Handler(Looper.getMainLooper())
        var previous = emptyMap<Int, String?>()
        var withdrawn = emptyList<Pair<Int, String?>>()
        owner.callControl(5_000L) {
            // Session ownerが通知をenqueueする同じLooper上で検査区間を区切る。
            handler.post {
                previous = trackSelections.filter { it.second != null }.toMap()
                trackSelections.clear()
            }
            val published = ReflectionHelpers.getField<Set<TvTrackInfo>>(session, "publishedTracks")
            val subtitle = TvTrackInfo.Builder(TvTrackInfo.TYPE_SUBTITLE, "withdrawal-subtitle").build()
            ReflectionHelpers.setField(session, "publishedTracks", published + subtitle)
            ReflectionHelpers.setField(session, "publishedSubtitleTrackId", subtitle.id)
            val preferred = ReflectionHelpers.getField<String?>(session, "preferredAudioTrackId")
            ReflectionHelpers.callInstanceMethod<Unit>(session, "retractPublishedTracks")
            assertEquals(preferred, ReflectionHelpers.getField<String?>(session, "preferredAudioTrackId"))
            assertNull(ReflectionHelpers.getField<String?>(session, "publishedSubtitleTrackId"))
            handler.post { withdrawn = trackSelections.toList() }
        }
        Shadows.shadowOf(Looper.getMainLooper()).idle()
        assertTrue(TvTrackInfo.TYPE_VIDEO in previous && TvTrackInfo.TYPE_AUDIO in previous)
        assertEquals(
            listOf(TvTrackInfo.TYPE_VIDEO to null, TvTrackInfo.TYPE_AUDIO to null, TvTrackInfo.TYPE_SUBTITLE to null),
            withdrawn,
        )
        var republished = emptyList<Pair<Int, String?>>()
        owner.callControl(5_000L) {
            handler.post { trackSelections.clear() }
            val key = ReflectionHelpers.getField<ServiceKey>(session, "currentService")
            val snapshot = ReflectionHelpers.getField<LivePlaybackSnapshot>(session, "latestLiveSnapshot")
            val service = snapshot.services.first { it.serviceKey == key }
            ReflectionHelpers.callInstanceMethod<Unit>(
                session,
                "updateTracks",
                ReflectionHelpers.ClassParameter.from(AribService::class.java, service),
            )
            handler.post { republished = trackSelections.toList() }
        }
        Shadows.shadowOf(Looper.getMainLooper()).idle()
        assertEquals(previous[TvTrackInfo.TYPE_VIDEO], republished.toMap()[TvTrackInfo.TYPE_VIDEO])
        assertEquals(previous[TvTrackInfo.TYPE_AUDIO], republished.toMap()[TvTrackInfo.TYPE_AUDIO])
    }

    private fun reevaluateSessionRating(session: MaleicacidLiveSession) {
        ReflectionHelpers.callInstanceMethod<Unit>(
            session,
            "reevaluateParentalControls",
            ReflectionHelpers.ClassParameter.from(Boolean::class.javaPrimitiveType, false),
            ReflectionHelpers.ClassParameter.from(Boolean::class.javaPrimitiveType, true),
        )
    }

    private fun verifySuperimposeBeforeRegistration(
        session: MaleicacidLiveSession,
        tuner: TunerController,
    ) {
        val input = captionInputsOf(tuner).getValue(TsPid(0x138))
        val languages = listOf(NativeAribCaptionFactParser.Language(0, "jpn", 0, true, null, 0, 0, 0))
        val controller = ReflectionHelpers.getField<AribCaptionController>(session, "superimposeController")
        // SI更新時も登録待ちを理由に文字スーパーの内部選択を省略しない。
        val transitions =
            listOf(
                languages to "superimpose:312:56",
                emptyList<NativeAribCaptionFactParser.Language>() to null,
                languages to "superimpose:312:56",
            )
        for ((management, expected) in transitions) {
            input.languages = management
            ReflectionHelpers.callInstanceMethod<Unit>(session, "refreshDynamicSiAndCasFilters")
            val selected = ReflectionHelpers.getField<TunerController.TisTrack?>(controller, "requestedTrack")
            assertEquals(expected, selected?.id)
        }
    }

    private fun verifySubtitleBeforeRegistration(
        session: MaleicacidLiveSession,
        tuner: TunerController,
    ) {
        val input = captionInputsOf(tuner).getValue(TsPid(0x130))
        val japanese = NativeAribCaptionFactParser.Language(0, "jpn", 0, true, null, 0, 0, 0)
        val english = japanese.copy(languageTag = 1, iso639LanguageCode = "eng")
        val controller = ReflectionHelpers.getField<AribCaptionController>(session, "captionController")
        // 同じPIDの管理更新で選択言語が消えても、SDT前は内部選択だけを更新する。
        val transitions =
            listOf(
                listOf(japanese, english) to "subtitle:304:48:lang1",
                listOf(english) to "subtitle:304:48:lang2",
                emptyList<NativeAribCaptionFactParser.Language>() to null,
                listOf(japanese) to "subtitle:304:48:lang1",
            )
        for ((management, expected) in transitions) {
            input.languages = management
            ReflectionHelpers.callInstanceMethod<Unit>(session, "refreshDynamicSiAndCasFilters")
            val selected = ReflectionHelpers.getField<TunerController.TisTrack?>(controller, "requestedTrack")
            assertEquals(expected, selected?.id)
            assertNull(ReflectionHelpers.getField<String?>(session, "publishedSubtitleTrackId"))
        }
    }

    private fun observeEarlyTrackNotifications(
        session: MaleicacidLiveSession,
        notifications: MutableList<String>,
        accessNotifications: MutableList<String>,
        trackSelections: MutableList<Pair<Int, String?>>,
    ) {
        val type = Class.forName("android.media.tv.ITvInputSessionCallback")
        val callback =
            Proxy.newProxyInstance(type.classLoader, arrayOf(type)) { _, method, args ->
                if (method.name == "onTracksChanged" || method.name == "onTrackSelected") notifications += method.name
                if (method.name == "onTrackSelected") trackSelections += (args[0] as Int) to (args[1] as String?)
                if (method.name == "onContentAllowed" || method.name == "onContentBlocked") {
                    accessNotifications += method.name
                }
                null
            }
        ReflectionHelpers.setField(session, "mSessionCallback", callback)
        ReflectionHelpers.setField(session, "mHandler", Handler(Looper.getMainLooper()))
    }

    private fun withTestParentalControls(
        application: Context,
        enabled: AtomicBoolean,
    ): Context {
        val manager =
            TvInputManager(
                object : ITvInputManager.Default() {
                    override fun getTvInputList(userId: Int): List<android.media.tv.TvInputInfo> = emptyList()

                    override fun isParentalControlsEnabled(userId: Int): Boolean = enabled.get()

                    override fun isRatingBlocked(
                        rating: String,
                        userId: Int,
                    ): Boolean = TvContentRating.unflattenFromString(rating)?.mainRating == "ISDB_15"
                },
                0,
            )
        return object : ContextWrapper(application) {
            override fun getApplicationContext(): Context = this

            override fun getSystemServiceName(serviceClass: Class<*>): String? =
                if (serviceClass == TvInputManager::class.java) {
                    Context.TV_INPUT_SERVICE
                } else {
                    super.getSystemServiceName(serviceClass)
                }

            override fun getSystemService(name: String): Any? =
                if (name == Context.TV_INPUT_SERVICE) manager else super.getSystemService(name)
        }
    }

    private fun testRatings(
        key: ServiceKey,
        queries: AtomicInteger,
        queryFailed: AtomicBoolean,
    ): CurrentProgramRatingResolver =
        CurrentProgramRatingResolver { _, projection, _, _, _ ->
            queries.incrementAndGet()
            check(!queryFailed.get()) { "SDT確定後の現在番組照会失敗" }
            MatrixCursor(projection).apply {
                addStoredCurrentRating(this, key, 21, 0x4e, "ISDB_4")
                addStoredCurrentRating(this, key, 23, 0x50, "ISDB_15")
            }
        }

    private fun addStoredCurrentRating(
        cursor: MatrixCursor,
        key: ServiceKey,
        eventId: Int,
        tableId: Int,
        rating: String,
    ) {
        val start = System.currentTimeMillis() - 60_000L
        val duration = 120_000L
        val program =
            ProgramRecord(
                key,
                eventId,
                ProviderDataBridge.buildProgramKey(key, eventId),
                start,
                duration,
                "番組",
                "",
                source = AribProgramSource(tableId = tableId),
                casFactsCanonicalJson = testCasFacts(false),
            )
        val data = ProviderDataBridge.buildProgramProviderData(program) as ProviderDataBridge.Success
        val flattenedRating = "com.android.tv/ISDB/$rating"
        cursor.addRow(arrayOf(eventId.toLong(), eventId, start, start + duration, flattenedRating, data.bytes))
    }

    private fun withPfNotBroadcast(
        section: ByteArray,
        serviceId: Int,
    ): ByteArray =
        section.copyOf().also { bytes ->
            val bodyEnd = bytes.size - 4
            var offset = 11
            while (offset + 5 <= bodyEnd) {
                if ((ByteBuffer.wrap(bytes).getShort(offset).toInt() and 0xffff) == serviceId) {
                    bytes[offset + 2] = (bytes[offset + 2].toInt() and 0xfe).toByte()
                }
                val highLengthBits = bytes[offset + 3].toInt() and 0x0f
                val descriptorLength = (highLengthBits shl 8) or (bytes[offset + 4].toInt() and 0xff)
                offset += 5 + descriptorLength
            }
            assertEquals(bodyEnd, offset)
            writeSectionCrc(bytes)
        }

    private fun withNextPmtVersion(
        pmt: ByteArray,
        previousVersion: Byte = pmt[5],
    ): ByteArray =
        pmt.copyOf().also {
            it[5] = nextPmtVersion(previousVersion)
            writeSectionCrc(it)
        }

    private fun drainLiveSession(owner: LifecycleSerialExecutor) {
        val finished = CountDownLatch(1)
        owner.executeData { finished.countDown() }
        check(finished.await(5, TimeUnit.SECONDS))
        Shadows.shadowOf(Looper.getMainLooper()).idle()
    }

    // 同じservice id/PCRの明示clear対照。映像・音声と自動提示の文字スーパーを渡す。
    private fun clearPlaybackPmt(protected: ByteArray): ByteArray {
        val es = byteArrayOf(2, 0xe1.toByte(), 0x11, 0xf0.toByte(), 0, 0x0f, 0xe1.toByte(), 0x12, 0xf0.toByte(), 0)
        val superimpose =
            byteArrayOf(6, 0xe1.toByte(), 0x38, 0xf0.toByte(), 8, 0xfd.toByte(), 3, 0, 8, 0x0c, 0x52, 1, 0x38)
        val caption =
            byteArrayOf(6, 0xe1.toByte(), 0x30, 0xf0.toByte(), 8, 0xfd.toByte(), 3, 0, 8, 0x31, 0x52, 1, 0x30)
        val section = protected.copyOfRange(0, 12) + es + caption + superimpose + ByteArray(4)
        section[1] = 0xb0.toByte()
        section[2] = (section.size - 3).toByte()
        section[5] = nextPmtVersion(protected[5])
        section[10] = 0xf0.toByte()
        section[11] = 0
        writeSectionCrc(section)
        return section
    }

    private fun nextPmtVersion(previous: Byte): Byte {
        val value = previous.toInt()
        return ((value and 0xc1) or ((value + 2) and 0x3e)).toByte()
    }
}
