// SDKとSIの既存Shadowを共有し、旧Filterが現行診断へ混入しないことを検査する。
@file:Suppress("MagicNumber")

package com.maleicacid.tvinput.tis

import android.media.tv.tuner.filter.Filter
import android.media.tv.tuner.filter.FilterEvent
import android.media.tv.tuner.filter.SectionEvent
import android.util.Log
import com.maleicacid.tvinput.aribsi.AribSiEngine
import com.maleicacid.tvinput.aribsi.CaMetadata
import com.maleicacid.tvinput.aribsi.CaMetadataSource
import com.maleicacid.tvinput.aribsi.SectionIngestController
import com.maleicacid.tvinput.aribsi.WellKnownSectionPid
import com.maleicacid.tvinput.common.FrequencyHz
import com.maleicacid.tvinput.common.LogTags
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.common.TsPid
import com.maleicacid.tvinput.db.ChannelRecord
import com.maleicacid.tvinput.tis.TunerController.SectionFilterHandle
import com.maleicacid.tvinput.tis.TunerFrontendLeaseTransitionTest.NativeTuner
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import org.robolectric.shadow.api.Shadow
import org.robolectric.shadows.ShadowLog
import org.robolectric.util.ReflectionHelpers
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Semaphore
import java.util.concurrent.TimeUnit

@RunWith(RobolectricTestRunner::class)
@Config(
    sdk = [35],
    instrumentedPackages = ["com.maleicacid.tvinput.aribsi"],
    shadows = [
        NativeTuner::class,
        TunerFrontendLeaseTransitionTest.NativeTrm::class,
        TunerFrontendLeaseTransitionTest.NativeFilter::class,
        TunerFrontendLeaseTransitionTest.SiEngineBoundary::class,
    ],
)
class TunerSectionSourceDiagnosticTest {
    @Test
    fun replacedFilterCannotIncrementMalformedOrOversizedDiagnostics() = checkEvents(retune = false)

    @Test
    fun oldGenerationCannotIncrementMalformedOrOversizedDiagnostics() = checkEvents(retune = true)

    @Test
    fun replacedFilterCannotIncrementInputDeliveryLoss() = checkDeliveryLoss(retune = false)

    @Test
    fun oldGenerationCannotIncrementInputDeliveryLoss() = checkDeliveryLoss(retune = true)

    @Test
    fun queuedSdkDeliveryFromReplacedFilterCannotReachSi() = checkQueuedSdkDelivery(retune = false)

    @Test
    fun queuedSdkDeliveryFromOldGenerationCannotReachSi() = checkQueuedSdkDelivery(retune = true)

    private fun checkQueuedSdkDelivery(retune: Boolean) {
        Fixture(retune).use { fixture ->
            fixture.replaceAfterQueuedSdkDelivery(retune)
            fixture.awaitData()
            check("sdtActualRead=0" in fixture.ingest.sdtDeliveryDiagnostic())
            check(fixture.ingest.inputDeliveryLossCount == 0)
            fixture.sdkCurrentDelivery()
            fixture.awaitData()
            check("sdtActualRead=1" in fixture.ingest.sdtDeliveryDiagnostic())
        }
    }

    @Test
    fun ecmDiagnosticFollowsFilterRoleAndDoesNotChangeAdmissionOrDispatch() {
        Fixture(retune = false, sessionId = "ecm-diagnostic").use { fixture ->
            val ecmPid = TsPid(0x123)
            val otherPid = TsPid(0x124)
            val bridge = DiagnosticCasBridge()
            val preexisting = fixture.open(ecmPid)
            val source = fixture.configureEcm(ecmPid, bridge)
            // 既存handleがECM用途へ再利用される場合にも同じsourceへ帰属する。
            check(source.filter === preexisting.filter)
            val unrelated = fixture.open(otherPid)
            for ((index, debug) in listOf(true, false).withIndex()) {
                ShadowLog.clear()
                ShadowLog.setLoggable(LogTags.TIS, if (debug) Log.DEBUG else Log.INFO)
                fixture.deliver(unrelated, tableId = 0x82)
                fixture.deliver(source, tableId = 0x82)
                fixture.deliver(source, read = 1, expected = 2, tableId = 0x82)
                fixture.deliver(source, read = 0, expected = 2, tableId = 0x82)
                fixture.awaitData()
                check(bridge.calls == index + 1)
                fixture.rejectData(source)
                fixture.rejectData(source, read = 1, expected = 2)
                fixture.rejectData(source, read = 0, expected = 2)
                check(fixture.ingest.inputDeliveryLossCount == 3 * (index + 1))
                fixture.checkReadCounts(errors = 2 * (index + 1), short = 2 * (index + 1), pid = ecmPid)
                check(bridge.calls == index + 1)
                if (debug) verifyEcmLogs(source.generation) else check(ecmLogs().isEmpty())
            }
        }
    }

    @Test
    fun sdkEcmReadFaultsKeepAdmissionDiagnosticsWithAndWithoutDebug() {
        Fixture(retune = false, sessionId = "ecm-diagnostic").use { fixture ->
            val bridge = DiagnosticCasBridge()
            val source = fixture.configureEcm(TsPid(0x123), bridge)
            for ((index, debug) in listOf(true, false).withIndex()) {
                ShadowLog.clear()
                ShadowLog.setLoggable(LogTags.TIS, if (debug) Log.DEBUG else Log.INFO)
                fixture.sdkReadFaults(source, full = false)
                check(fixture.ingest.inputDeliveryLossCount == 2 * index) {
                    "debug=$debug full=false losses=${fixture.ingest.inputDeliveryLossCount} expected=${2 * index}"
                }
                fixture.sdkReadFaults(source, full = true)
                // 長さ不正・過大は元々配送対象外。読み取り失敗した通常長の2件だけを配送喪失に数える。
                check(fixture.ingest.inputDeliveryLossCount == 2 * (index + 1)) {
                    "debug=$debug full=true losses=${fixture.ingest.inputDeliveryLossCount} expected=${2 * (index + 1)}"
                }
                fixture.checkSdkReadFaultCounts(TsPid(0x123), index + 1)
                check(bridge.calls == 0)
                if (debug) verifyFaultLogs() else check(ecmLogs().isEmpty())
            }
        }
    }

    private fun verifyFaultLogs() {
        val logs = ecmLogs()
        check(logs.size == 10)
        for (accepted in listOf(true, false)) {
            for (status in listOf("MALFORMED", "OVERSIZED", "INCOMPLETE_DRAIN")) {
                check(logs.count { "accepted=$accepted readStatus=$status" in it } == 1)
            }
            check(logs.count { "accepted=$accepted readStatus=READ_ERROR" in it } == 2)
        }
        for (entry in logs) {
            check(timestamp(entry, "readNs") <= timestamp(entry, "enqueueNs"))
            check(timestamp(entry, "enqueueNs") <= timestamp(entry, "decisionNs"))
        }
    }

    @Test
    fun retiredEcmHandleAndNewGenericFilterDoNotReportEcmDelivery() {
        Fixture(retune = false, sessionId = "ecm-diagnostic").use { fixture ->
            val pid = TsPid(0x123)
            val bridge = DiagnosticCasBridge()
            val source = fixture.configureEcm(pid, bridge)
            // ECM要求を退役させ、同じPIDを別用途として取得し直す。
            val generic = fixture.retireEcmAndOpen(pid)
            check(generic.filter !== source.filter)
            ShadowLog.clear()
            ShadowLog.setLoggable(LogTags.TIS, Log.DEBUG)
            fixture.deliver(source, tableId = 0x82)
            fixture.deliver(generic, tableId = 0x82)
            fixture.awaitData()
            check(ecmLogs().isEmpty())
            check(bridge.calls == 0)
        }
    }

    @Test
    fun sdkEcmAdmissionAndCompletionFollowCurrentCasRoles() {
        Fixture(retune = false, sessionId = "ecm-diagnostic").use { fixture ->
            val pid = TsPid(0x123)
            val bridge = DiagnosticCasBridge()
            fixture.configureCasBridge(bridge)
            var ecmCalls = 0
            var emmCalls = 0
            for (ecm in listOf(false, true, false, true)) {
                // 単独PRでは共有PIDの所有寿命を変更しない。役割変更を通常解放で区切る。
                fixture.clearCasRoles()
                val source = fixture.updateCasRoles(pid, ecm, emm = !ecm)
                ShadowLog.clear()
                ShadowLog.setLoggable(LogTags.TIS, Log.DEBUG)
                fixture.sdkEcmDelivery(source)
                fixture.awaitData()
                if (ecm) {
                    ecmCalls++
                    val logs = ecmLogs()
                    check(logs.size == 2) { "ECM=$ecm logs=$logs" }
                    val receipt = logs.single { it.startsWith("ECM_FILTER_DELIVERY ") }
                    val processed = logs.single { it.startsWith("ECM_DISPATCH_COMPLETE ") }
                    check("accepted=true readStatus=INGEST" in receipt)
                    check(timestamp(receipt, "readNs") == timestamp(processed, "readNs"))
                } else {
                    check(ecmLogs().isEmpty())
                }
                if (!ecm) emmCalls++
                check(bridge.calls == ecmCalls && bridge.emmCalls == emmCalls)
            }
        }
    }

    @Test
    fun sdkEcmDiagnosticsFollowDeliveryRoleAcrossQueuedControl() {
        for (duringUpdate in listOf(true, false)) {
            for (change in CasRoleChange.entries) {
                verifyQueuedRoleChange(change, duringUpdate)
            }
        }
    }

    private enum class CasRoleChange { ADD_ECM, KEEP_EMM, REMOVE_ECM, CLOSE_ECM }

    private fun verifyQueuedRoleChange(
        change: CasRoleChange,
        duringUpdate: Boolean,
    ) {
        Fixture(retune = false, sessionId = "ecm-diagnostic").use { fixture ->
            val pid = TsPid(0x120)
            val bridge = DiagnosticCasBridge()
            val hadEcm = change == CasRoleChange.REMOVE_ECM || change == CasRoleChange.CLOSE_ECM
            val hasEcm = change == CasRoleChange.ADD_ECM
            val hasEmm = change != CasRoleChange.CLOSE_ECM
            fixture.configureCasBridge(bridge)
            val source = fixture.updateCasRoles(pid, ecm = hadEcm, emm = true)
            ShadowLog.clear()
            ShadowLog.setLoggable(LogTags.TIS, Log.DEBUG)
            val updated = fixture.changeRolesWithQueuedDelivery(pid, hasEcm, hasEmm, source, duringUpdate)
            fixture.awaitData()
            val logs = ecmLogs()
            if (hasEcm) {
                check(updated?.filter === source.filter)
                check(bridge.calls == 1 && bridge.emmCalls == 1)
                check(logs.size == 2) { "ECM追加 duringUpdate=$duringUpdate logs=$logs" }
                val receipt = logs.single { it.startsWith("ECM_FILTER_DELIVERY ") }
                val processed = logs.single { it.startsWith("ECM_DISPATCH_COMPLETE ") }
                check("accepted=true readStatus=INGEST" in receipt)
                check(timestamp(receipt, "readNs") == timestamp(processed, "readNs"))
                check(timestamp(receipt, "readNs") <= timestamp(receipt, "enqueueNs"))
                check(timestamp(receipt, "enqueueNs") <= timestamp(receipt, "decisionNs"))
                check(timestamp(receipt, "enqueueNs") <= timestamp(processed, "startNs"))
                check(timestamp(processed, "startNs") <= timestamp(processed, "completeNs"))
            } else {
                check(bridge.calls == 0)
                // 共有PIDの寿命は別契約。現行FilterのままならEMMだけ、退役済みsourceなら配送しない。
                check(bridge.emmCalls == if (updated?.filter === source.filter) 1 else 0)
                if (hadEcm) {
                    val receipt = logs.single()
                    check(receipt.startsWith("ECM_FILTER_DELIVERY "))
                    check("accepted=true readStatus=INGEST" in receipt)
                } else {
                    check(updated?.filter === source.filter)
                    check(logs.isEmpty())
                }
            }
        }
    }

    private fun verifyEcmLogs(generation: Long) {
        val logs = ecmLogs()
        check(logs.size == 7)
        val deliveries = logs.filter { it.startsWith("ECM_FILTER_DELIVERY ") }
        for (accepted in listOf(true, false)) {
            for (status in listOf("INGEST", "SHORT_READ", "READ_ERROR")) {
                check(deliveries.count { "accepted=$accepted readStatus=$status" in it } == 1)
            }
        }
        val receipt = deliveries.single { "accepted=true readStatus=INGEST" in it }
        val processed = logs.single { it.startsWith("ECM_DISPATCH_COMPLETE ") }
        for (log in logs) {
            check("sessionId=ecm-diagnostic tuneGeneration=$generation pid=291 " in log)
        }
        for (entry in deliveries) {
            check(timestamp(entry, "readNs") <= timestamp(entry, "enqueueNs"))
            check(timestamp(entry, "enqueueNs") <= timestamp(entry, "decisionNs"))
        }
        check(timestamp(receipt, "readNs") == timestamp(processed, "readNs"))
        check(timestamp(receipt, "enqueueNs") <= timestamp(processed, "startNs"))
        check(timestamp(processed, "startNs") <= timestamp(processed, "completeNs"))
        check("controllerPresent=true diagnostics=1" in processed)
    }

    private fun ecmLogs(): List<String> =
        ShadowLog.getLogsForTag(LogTags.TIS).map { it.msg }.filter {
            it.startsWith("ECM_FILTER_DELIVERY ") || it.startsWith("ECM_DISPATCH_COMPLETE ")
        }

    private fun timestamp(
        message: String,
        name: String,
    ): Long = requireNotNull(Regex("""\b$name=(\d+)""").find(message)).groupValues[1].toLong()

    private class DiagnosticCasBridge :
        CasController.MediaCasBridge,
        CasController.MediaCasSessionBridge {
        var calls = 0
        var emmCalls = 0

        override fun setPrivateData(privateData: ByteArray): Result<Unit> = Result.success(Unit)

        override fun openSession(): Result<CasController.MediaCasSessionBridge> = Result.success(this)

        override fun processEmm(section: ByteArray): Result<Unit> {
            emmCalls++
            return Result.success(Unit)
        }

        override fun processEcm(section: ByteArray): Result<EcmProcessResult> {
            calls++
            return Result.success(EcmProcessResult.DiagnosticOnly("test"))
        }

        override fun close() = Unit
    }

    private fun checkEvents(retune: Boolean) {
        Fixture(retune).use { fixture ->
            fixture.event(fixture.stale, 0L)
            fixture.event(fixture.stale, 4097L)
            fixture.awaitData()
            fixture.checkCounters(0)
            fixture.event(fixture.current, 0L)
            fixture.event(fixture.current, 4097L)
            fixture.awaitData()
            // payloadなしの過大eventはdrain不足も一度記録する。
            fixture.checkCounters(1)
        }
    }

    private fun checkDeliveryLoss(retune: Boolean) {
        Fixture(retune).use { fixture ->
            // 診断用controlは実行できる状態で、配送用のdata枠だけを埋める。
            val slots: Semaphore = ReflectionHelpers.getField(fixture.executor, "pendingDataSlots")
            val permits = slots.availablePermits()
            check(permits > 0 && slots.tryAcquire(permits))
            try {
                // close前に読み出し済みで、配送だけが後着するcallbackを再現する。
                fixture.deliver(fixture.stale)
                fixture.executor.submitControl {}.get(5, TimeUnit.SECONDS)
                check(fixture.ingest.inputDeliveryLossCount == 0)
                fixture.deliver(fixture.current)
                fixture.executor.submitControl {}.get(5, TimeUnit.SECONDS)
                check(fixture.ingest.inputDeliveryLossCount == 1)
                for (read in listOf(-1, 0, 20)) fixture.deliver(fixture.current, read, expected = 40)
                fixture.executor.submitControl {}.get(5, TimeUnit.SECONDS)
                check(fixture.ingest.inputDeliveryLossCount == 4)
                fixture.checkReadCounts(errors = 2, short = 1)
            } finally {
                slots.release(permits)
            }
            for (read in listOf(-1, 0, 20)) fixture.deliver(fixture.current, read, expected = 40)
            fixture.awaitData()
            check(fixture.ingest.inputDeliveryLossCount == 4)
            fixture.checkReadCounts(errors = 4, short = 2)
        }
    }

    private data class Source(
        val filter: Filter,
        val handle: SectionFilterHandle,
        val generation: Long,
    )

    private class Fixture(
        retune: Boolean,
        sessionId: String? = null,
    ) : AutoCloseable {
        private val pid = WellKnownSectionPid.SDT_BAT
        private val engine = AribSiEngine(RuntimeEnvironment.getApplication())
        val ingest = SectionIngestController(engine)
        private val controller: TunerController
        val executor: ControllerSerialExecutor
        val stale: Source
        val current: Source

        init {
            NativeTuner.instances.clear()
            NativeTuner.current = null
            NativeTuner.successfulTunes = true
            NativeTuner.failNextConstruction = false
            val context = RuntimeEnvironment.getApplication()
            controller = TunerController(context, "section-source-test", sessionId = sessionId)
            executor = ReflectionHelpers.getField(controller, "sectionExecutor")
            controller.setSectionIngestController(ingest)
            val candidate =
                ScanCandidate(ChannelRecord.DELIVERY_SYSTEM_ISDB_T, FrequencyHz(473_142_857L), displayChannel = "13")
            check(controller.tuneForScan(candidate).success)
            stale = source()
            if (retune) {
                check(controller.tuneForScan(candidate).success)
            } else {
                controller.closeSectionFilter(pid)
                check(controller.openSectionFilter(pid).isOpen)
            }
            current = source()
            check(stale.filter !== current.filter)
            check((stale.generation != current.generation) == retune)
        }

        fun replaceAfterQueuedSdkDelivery(retune: Boolean) {
            executor
                .submitControl {
                    val queuedBefore = executor.queue.size
                    sdkDelivery(source())
                    check(executor.queue.size == queuedBefore + 1)
                    if (retune) {
                        val candidate =
                            ScanCandidate(
                                ChannelRecord.DELIVERY_SYSTEM_ISDB_T,
                                FrequencyHz(473_142_857L),
                                displayChannel = "13",
                            )
                        check(controller.tuneForScan(candidate).success)
                    } else {
                        controller.closeSectionFilter(pid)
                        check(controller.openSectionFilter(pid).isOpen)
                    }
                }.get(5, TimeUnit.SECONDS)
        }

        fun sdkCurrentDelivery() = sdkDelivery(source())

        private fun sdkDelivery(source: Source) {
            val bytes = byteArrayOf(0x42, 0, 0)
            Shadow.extract<TunerFrontendLeaseTransitionTest.NativeFilter>(source.filter).offer(bytes)
            val event =
                ReflectionHelpers.callConstructor(
                    SectionEvent::class.java,
                    ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, 0),
                    ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, 0),
                    ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, 0),
                    ReflectionHelpers.ClassParameter.from(Long::class.javaPrimitiveType, bytes.size.toLong()),
                )
            ReflectionHelpers.callInstanceMethod<Unit>(
                source.filter,
                "onFilterEvent",
                ReflectionHelpers.ClassParameter.from(Array<FilterEvent>::class.java, arrayOf<FilterEvent>(event)),
            )
        }

        private fun source(pid: TsPid = this.pid): Source {
            val filters = ReflectionHelpers.getField<Map<TsPid, List<Filter>>>(controller, "sectionFilters")
            val handles =
                ReflectionHelpers.getField<Map<TsPid, SectionFilterHandle>>(controller, "sectionFilterHandles")
            return Source(
                filters.getValue(pid).single(),
                handles.getValue(pid),
                ReflectionHelpers.getField(controller, "tuneGeneration"),
            )
        }

        fun event(
            source: Source,
            length: Long,
        ) {
            val event =
                ReflectionHelpers.callConstructor(
                    SectionEvent::class.java,
                    ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, 0),
                    ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, 0),
                    ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, 0),
                    ReflectionHelpers.ClassParameter.from(Long::class.javaPrimitiveType, length),
                )
            invoke("handleSectionFilterEvent", source.filter, event, source.handle)
        }

        fun sdkReadFaults(
            source: Source,
            full: Boolean,
        ) {
            val slots = ReflectionHelpers.getField<Semaphore>(executor, "pendingDataSlots")
            val permits = if (full) slots.availablePermits() else 0
            if (full) check(permits > 0 && slots.tryAcquire(permits))
            try {
                sdkEvent(source, 0, ByteArray(0))
                sdkEvent(source, 1, ByteArray(0))
                sdkEvent(source, 1, byteArrayOf(0x82.toByte()), failRead = true)
                sdkEvent(source, 4097, ByteArray(4097))
                sdkEvent(source, 4097, ByteArray(0))
                executor.submitControl {}.get(5, TimeUnit.SECONDS)
            } finally {
                slots.release(permits)
            }
            awaitData()
        }

        private fun sdkEvent(
            source: Source,
            length: Long,
            bytes: ByteArray,
            failRead: Boolean = false,
        ) {
            val boundary = Shadow.extract<TunerFrontendLeaseTransitionTest.NativeFilter>(source.filter)
            boundary.offer(bytes)
            if (failRead) boundary.afterRead = { _, _ -> error("read failure") }
            try {
                val event =
                    ReflectionHelpers.callConstructor(
                        SectionEvent::class.java,
                        ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, 0),
                        ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, 0),
                        ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, 0),
                        ReflectionHelpers.ClassParameter.from(Long::class.javaPrimitiveType, length),
                    )
                ReflectionHelpers.callInstanceMethod<Unit>(
                    source.filter,
                    "onFilterEvent",
                    ReflectionHelpers.ClassParameter.from(Array<FilterEvent>::class.java, arrayOf<FilterEvent>(event)),
                )
            } finally {
                boundary.afterRead = null
            }
        }

        fun deliver(
            source: Source,
            read: Int = 1,
            expected: Int = 1,
            tableId: Int = 0x42,
        ) {
            val data = ByteArray(expected).apply { this[0] = tableId.toByte() }
            invoke("deliverSectionRead", source.filter, data, read, source.handle)
        }

        fun open(pid: TsPid): Source {
            check(controller.openSectionFilter(pid).isOpen)
            return source(pid)
        }

        fun sdkEcmDelivery(source: Source) = sdkEvent(source, 1, byteArrayOf(0x82.toByte()))

        fun configureCasBridge(bridge: DiagnosticCasBridge) {
            val cas =
                CasController(
                    mediaCasFactory =
                        object : CasController.MediaCasBridgeFactory {
                            override fun create(caSystemId: Int) = Result.success<CasController.MediaCasBridge>(bridge)
                        },
                )
            controller.setCasController(cas)
        }

        fun configureEcm(
            pid: TsPid,
            bridge: DiagnosticCasBridge,
        ): Source {
            configureCasBridge(bridge)
            return updateCasRoles(pid, ecm = true, emm = false)
        }

        fun updateCasRoles(
            pid: TsPid,
            ecm: Boolean,
            emm: Boolean,
        ): Source {
            requestCasRoles(pid, ecm, emm)
            return source(pid)
        }

        private fun requestCasRoles(
            pid: TsPid,
            ecm: Boolean,
            emm: Boolean,
            pmtPids: Set<TsPid> = emptySet(),
        ) {
            val service = ServiceKey(4, 16625, 101)
            val metadata =
                buildList {
                    if (ecm) add(CaMetadata(service, 5, pid, null, null, byteArrayOf(), CaMetadataSource.PROGRAM))
                    if (emm) add(CaMetadata(null, 5, null, pid, null, byteArrayOf(), CaMetadataSource.CAT))
                }
            val result =
                controller.updateCasMetadataAndFilters(
                    metadata,
                    pmtPids,
                    controller.currentGeneration(),
                    casDecisionReady = true,
                )
            check(checkNotNull(result).ecmPids == if (ecm) setOf(pid) else emptySet())
            check(result.emmPids == if (emm) setOf(pid) else emptySet())
            check(result.diagnostics.isEmpty())
        }

        private fun deliverFromCallbackThread(source: Source) {
            val callback = java.util.concurrent.FutureTask { sdkEcmDelivery(source) }
            Thread(callback, "sdk-section-callback-test").start()
            callback.get(5, TimeUnit.SECONDS)
        }

        fun changeRolesWithQueuedDelivery(
            pid: TsPid,
            ecm: Boolean,
            emm: Boolean,
            source: Source,
            duringUpdate: Boolean,
        ): Source? =
            executor
                .submitControl {
                    val sdk = checkNotNull(NativeTuner.current)
                    val previous = sdk.onSectionFilterOpened
                    var delivered = false
                    if (duringUpdate) {
                        sdk.onSectionFilterOpened = {
                            sdk.onSectionFilterOpened = previous
                            deliverFromCallbackThread(source)
                            delivered = true
                        }
                    } else {
                        deliverFromCallbackThread(source)
                        delivered = true
                    }
                    try {
                        requestCasRoles(pid, ecm, emm, pmtPids = setOf(TsPid(0x101)))
                        check(delivered)
                        if (ecm || emm) this.source(pid) else null
                    } finally {
                        sdk.onSectionFilterOpened = previous
                    }
                }.get(10, TimeUnit.SECONDS)

        fun clearCasRoles() {
            val result =
                controller.updateCasMetadataAndFilters(
                    emptyList(),
                    emptySet(),
                    controller.currentGeneration(),
                    casDecisionReady = true,
                )
            check(result?.ecmPids?.isEmpty() == true)
        }

        fun retireEcmAndOpen(pid: TsPid): Source {
            clearCasRoles()
            return open(pid)
        }

        fun rejectData(
            source: Source,
            read: Int = 1,
            expected: Int = 1,
        ) {
            val slots = ReflectionHelpers.getField<Semaphore>(executor, "pendingDataSlots")
            val permits = slots.availablePermits()
            check(permits > 0 && slots.tryAcquire(permits))
            try {
                deliver(source, read, expected, tableId = 0x82)
                executor.submitControl {}.get(5, TimeUnit.SECONDS)
            } finally {
                slots.release(permits)
            }
        }

        fun checkSdkReadFaultCounts(
            pid: TsPid,
            rounds: Int,
        ) {
            val errors = ReflectionHelpers.getField<Map<TsPid, Int>>(controller, "sectionReadErrorCounters")
            val malformed = ReflectionHelpers.getField<Map<TsPid, Int>>(controller, "sectionMalformedCounters")
            val oversized = ReflectionHelpers.getField<Map<TsPid, Int>>(controller, "sectionOversizedCounters")
            check(errors[pid] == 6 * rounds)
            check(malformed[pid] == 2 * rounds)
            check(oversized[pid] == 4 * rounds)
        }

        fun checkReadCounts(
            errors: Int,
            short: Int,
            pid: TsPid = this.pid,
        ) {
            val errorCounts = ReflectionHelpers.getField<Map<TsPid, Int>>(controller, "sectionReadErrorCounters")
            val shortCounts = ReflectionHelpers.getField<Map<TsPid, Int>>(controller, "sectionShortReadCounters")
            check(errorCounts[pid] == errors)
            check(shortCounts[pid] == short)
        }

        private fun invoke(
            name: String,
            vararg args: Any,
        ) {
            val method = TunerController::class.java.declaredMethods.single { it.name.startsWith(name) }
            method.isAccessible = true
            method.invoke(controller, *args)
        }

        fun awaitData() {
            val finished = CountDownLatch(1)
            executor.executeData { finished.countDown() }
            check(finished.await(5, TimeUnit.SECONDS))
            // dataのdelegate終了後に受付枠が返却されるため、その後のcontrol完了まで待つ。
            executor.submitControl {}.get(5, TimeUnit.SECONDS)
        }

        fun checkCounters(expected: Int) {
            val names = listOf("sectionMalformedCounters", "sectionOversizedCounters", "sectionReadErrorCounters")
            for (name in names) {
                val counters = ReflectionHelpers.getField<Map<TsPid, Int>>(controller, name)
                check((counters[pid] ?: 0) == expected) { "$name=$counters expected=$expected" }
            }
        }

        override fun close() {
            controller.release()
            engine.close()
        }
    }
}
