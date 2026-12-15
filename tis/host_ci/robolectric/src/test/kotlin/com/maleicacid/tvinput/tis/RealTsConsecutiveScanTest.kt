// 同じ固定TSを異なる物理候補へ入力する結合試験の具体値。
@file:Suppress("MagicNumber")

package com.maleicacid.tvinput.tis

import android.content.ContentProviderOperation
import android.content.ContentProviderResult
import android.content.ContentValues
import android.content.Context
import android.content.OperationApplicationException
import android.content.pm.ProviderInfo
import android.media.tv.TvContract
import android.media.tv.tuner.Tuner
import android.media.tv.tuner.filter.Filter
import android.net.Uri
import androidx.test.core.app.ApplicationProvider
import com.maleicacid.tvinput.aribsi.AribSiEngine
import com.maleicacid.tvinput.aribsi.SectionIngestController
import com.maleicacid.tvinput.aribsi.SiDiscoveryProfile
import com.maleicacid.tvinput.common.FrequencyHz
import com.maleicacid.tvinput.common.TsPid
import com.maleicacid.tvinput.tis.ChannelScanController.ScanTerminalOutcome
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.shadow.api.Shadow
import org.robolectric.shadows.ShadowContentResolver
import org.robolectric.shadows.ShadowSystemClock
import org.robolectric.util.ReflectionHelpers
import java.time.Duration
import java.util.concurrent.CountDownLatch
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors
import java.util.concurrent.Future
import java.util.concurrent.Semaphore
import java.util.concurrent.TimeUnit

@RunWith(RobolectricTestRunner::class)
@Config(
    sdk = [35],
    shadows = [
        TunerFrontendLeaseTransitionTest.NativeTuner::class,
        TunerFrontendLeaseTransitionTest.NativeTrm::class,
        TunerFrontendLeaseTransitionTest.NativeFilter::class,
    ],
)
class RealTsConsecutiveScanTest {
    private val longTuneFailure = List(25) { "SDK error line ${it + 1}" }.joinToString("\n")

    @Test(timeout = 60000)
    fun consecutiveCandidatesRegisterTheSameTransport() = scanPair(false)

    @Test(timeout = 60000)
    fun previousCandidateSdtCallbackResumesDuringNextCollection() = scanPair(true)

    @Test(timeout = 60000)
    fun rejectedSecondTuneRetiresProgressBeforeRollback() = scanPair(false, ScanTerminalOutcome.TUNE_REJECTED)

    @Test(timeout = 60000)
    fun visibilityCommitFailureSignalsRollbackWithFullProgress() = scanPair(false, ScanTerminalOutcome.INTERNAL_FAILURE)

    @Test(timeout = 60000)
    fun publicationFailureIdentifiesScanResultsForChannelsAndPrograms() {
        scanPair(false, publicationFailure = PublicationFailure(rejectChannel = true))
        scanPair(false, publicationFailure = PublicationFailure(rejectPrograms = true))
        scanPair(false, publicationFailure = PublicationFailure(rejectChannel = true, rejectPrograms = true))
    }

    @Test(timeout = 60000)
    fun rollbackFailureKeepsTheOriginalPublicationDiagnostics() {
        scanPair(false, publicationFailure = PublicationFailure(rejectChannel = true, rejectRollback = true))
        scanPair(false, publicationFailure = PublicationFailure(rejectPrograms = true, rejectRollback = true))
    }

    @Test(timeout = 60000)
    fun cancelledPublicationRetainsRegistrationDetailsOnlyWhenRollbackFails() {
        scanPair(false, publicationFailure = PublicationFailure(rejectChannel = true, cancelDuringPublication = true))
        scanPair(
            false,
            publicationFailure =
                PublicationFailure(
                    rejectChannel = true,
                    rejectRollback = true,
                    cancelDuringPublication = true,
                ),
        )
        scanPair(
            false,
            publicationFailure =
                PublicationFailure(
                    rejectPrograms = true,
                    rejectRollback = true,
                    cancelDuringPublication = true,
                ),
        )
    }

    @Test(timeout = 60000)
    fun failedRollbackRetainsVisibilityOrTuneFailureDespiteNotificationFailure() {
        scanPair(false, ScanTerminalOutcome.INTERNAL_FAILURE, rejectRollback = true)
        scanPair(false, ScanTerminalOutcome.TUNE_REJECTED, rejectRollback = true)
    }

    @Test(timeout = 60000)
    fun resourceLossSurvivesFailedRollback() {
        scanPair(false, ScanTerminalOutcome.RESOURCE_LOST)
        scanPair(false, ScanTerminalOutcome.RESOURCE_LOST, rejectRollback = true)
    }

    private data class PublicationFailure(
        val rejectChannel: Boolean = false,
        val rejectPrograms: Boolean = false,
        val rejectRollback: Boolean = false,
        val cancelDuringPublication: Boolean = false,
    ) {
        private var requestCancellation: (() -> Unit)? = null

        fun armCancellation(
            scan: ChannelScanController,
            worker: ExecutorService,
        ) {
            if (!cancelDuringPublication) return
            requestCancellation = {
                val accepted = worker.submit<Boolean>(scan::requestCancelScan)
                check(accepted.get(5, TimeUnit.SECONDS))
            }
        }

        fun beforeFailure() {
            val request = requestCancellation
            requestCancellation = null
            request?.invoke()
        }

        fun verify(
            result: ChannelScanController.ScanResult,
            context: Context,
        ) {
            val terminal = result.terminal
            val outcome =
                if (cancelDuringPublication) ScanTerminalOutcome.CANCELLED else ScanTerminalOutcome.INTERNAL_FAILURE
            assertEquals(outcome, terminal.outcome)
            val rows = TvProviderWriter(context, "real-ts-setup").existingChannelsResult().getOrThrow()
            if (cancelDuringPublication && !rejectRollback) {
                assertTrue(terminal.publicationFailures.isEmpty())
                assertTrue(ChannelScanManager.setupScanState(1, result) is ScanState.Cancelled)
                assertTrue(rows.isEmpty())
                return
            }
            val expected =
                buildMap {
                    if (rejectChannel) put(1432, "insert" to "局の追加を拒否")
                    if (rejectPrograms) {
                        put(1048, "program-insert" to "番組の追加を拒否")
                        put(1049, "program-insert" to "番組の追加を拒否")
                    }
                }
            assertEquals(expected.size, terminal.publicationFailures.size)
            assertEquals(
                expected,
                terminal.publicationFailures.associate {
                    checkNotNull(it.serviceKey).serviceId to (it.operation to it.message)
                },
            )
            if (rejectRollback) {
                val failed = ChannelScanManager.setupScanState(1, result) as ScanState.Failed
                assertTrue(failed.message, "新規登録の取り消しに失敗" in failed.message)
                assertTrue("局の取り消しを拒否" in failed.failureDiagnostics)
                val cause = if (cancelDuringPublication) "設定スキャン中止" else "スキャン結果の登録に失敗"
                assertTrue(failed.failureDiagnostics.any { cause in it })
                assertEquals(terminal.publicationFailures, failed.publicationFailures)
                assertEquals(if (rejectChannel) 2 else 3, rows.size)
            } else {
                assertEquals("スキャン結果の登録に失敗しました（エラー${expected.size}件）。", terminal.detail)
                assertTrue(rows.isEmpty())
            }
        }
    }

    // 同一scanと旧callbackの寿命を一つのtry/finallyで管理する。
    @Suppress("LongMethod", "NestedBlockDepth", "CyclomaticComplexMethod")
    private fun scanPair(
        delayLastSdt: Boolean,
        failure: ScanTerminalOutcome? = null,
        publicationFailure: PublicationFailure? = null,
        rejectRollback: Boolean = false,
    ) {
        val (expected, sections) = realTsSections()
        val context = ApplicationProvider.getApplicationContext<Context>()
        val deleting = CountDownLatch(1)
        val resume = CountDownLatch(1)
        val provider = rollbackProvider(failure, deleting, resume, publicationFailure, rejectRollback)
        provider.attachInfo(context, ProviderInfo().apply { authority = TvContract.AUTHORITY })
        ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
        val first = TunerFrontendLeaseTransitionTest.terrestrial()
        val second = first.copy(displayChannel = "14", frequencyHz = FrequencyHz(479_142_857L))
        val worker = Executors.newFixedThreadPool(2)
        val tuned = Semaphore(0)
        val boundary = TunerFrontendLeaseTransitionTest.NativeTuner
        boundary.successfulTunes = true
        boundary.onTuneRequest = { tuned.release() }
        try {
            AribSiEngine(context).use { engine ->
                ChannelScanController(context, "real-ts-setup", engine, ScanPurpose.SETUP_SCAN).use { scan ->
                    val tuner = ReflectionHelpers.getField<TunerController>(scan, "tunerController")
                    val owner = ReflectionHelpers.getField<ControllerSerialExecutor>(tuner, "sectionExecutor")
                    val ingest = ReflectionHelpers.getField<SectionIngestController>(scan, "ingestController")
                    val updates = mutableListOf<SetupScanProgress>()
                    publicationFailure?.armCancellation(scan, worker)
                    val job =
                        worker.submit<ChannelScanController.ScanResult> {
                            runPlan(scan, listOf(first, second), failure, updates, publicationFailure)
                        }
                    try {
                        advanceUntil("候補13の選局") { tuned.tryAcquire() }
                        val generation = tuner.currentGeneration()
                        val sdk = checkNotNull(boundary.current)
                        val old = filters(tuner).getValue(TsPid(17)).single()
                        val oldShadow = Shadow.extract<TunerFrontendLeaseTransitionTest.NativeFilter>(old)
                        val lastSdt = sections.last { it.pid == 17 }
                        val read = CountDownLatch(1)
                        var pending: Future<*>? = null
                        for (section in sections) {
                            if (delayLastSdt && section === lastSdt) {
                                oldShadow.afterRead = { bytes, count ->
                                    assertEquals(lastSdt.bytes.size, count)
                                    assertArrayEquals(lastSdt.bytes, bytes)
                                    read.countDown()
                                    check(resume.await(20, TimeUnit.SECONDS))
                                }
                                pending = worker.submit { deliver(sdk, old, section) }
                                check(read.await(5, TimeUnit.SECONDS))
                            } else {
                                deliverIfOpen(tuner, owner, sdk, section)
                            }
                        }
                        verifyRequiredSi(engine, first)
                        if (publicationFailure != null) {
                            advanceUntil("登録失敗と取り消し") { job.isDone }
                            publicationFailure.verify(job.get(), context)
                            return
                        }
                        if (failure != null) {
                            if (failure == ScanTerminalOutcome.RESOURCE_LOST) {
                                advanceUntil("候補14の選局") { tuned.tryAcquire() }
                                awaitIdle(owner)
                                sdk.loseResources()
                            }
                            advanceUntil("新規登録の取り消し") { deleting.count == 0L }
                            verifyRollbackProgress(failure, updates)
                            check(!scan.requestCancelScan())
                            registeredChannels(context, first)
                            resume.countDown()
                            val result = job.get(5, TimeUnit.SECONDS)
                            verifyFailedFinalization(result, failure, rejectRollback, context)
                            return
                        }
                        advanceUntil("候補14の選局") { tuned.tryAcquire() }
                        assertTrue(tuner.currentGeneration() > generation)
                        assertEquals(1, oldShadow.closes)
                        val rows = registeredChannels(context, first)
                        val firstSdt = sections.first { it.pid == 17 }
                        for (section in sections) {
                            if (section === firstSdt) {
                                assertTrue(engine.pmtPidsForSectionFilters().isNotEmpty())
                                assertTrue(engine.serviceRegistrationSnapshot().actualTransports.isEmpty())
                                val before = ingest.diagnostics()
                                resume.countDown()
                                pending?.get(5, TimeUnit.SECONDS)
                                awaitIdle(owner)
                                assertEquals("候補14へ旧SDTが混入", before, ingest.diagnostics())
                                assertTrue(engine.serviceRegistrationSnapshot().actualTransports.isEmpty())
                            }
                            deliverIfOpen(tuner, owner, sdk, section)
                            if (section === firstSdt) {
                                val current = engine.serviceRegistrationSnapshot()
                                assertTrue("候補14の現行SDT", current.actualTransports.isNotEmpty())
                            }
                        }
                        verifyRequiredSi(engine, second)
                        advanceUntil("候補14の公開") { job.isDone }
                        val result = job.get()
                        assertEquals(
                            listOf(
                                SetupScanProgress(0, 2, first),
                                SetupScanProgress(1, 2, second),
                                SetupScanProgress(2, 2, null),
                            ),
                            updates,
                        )
                        val completed = ChannelScanController.ScanTerminalOutcome.COMPLETED
                        assertEquals(result.toString(), completed, result.terminal.outcome)
                        assertTrue(result.terminal.publicationFailures.isEmpty())
                        assertEquals(result.toString(), 2, result.successfulCandidates)
                        assertEquals(result.toString(), 6, result.published)
                        assertEquals(rows, registeredChannels(context, second))
                        provider.registeredRows(expected, "候補14の完了後")
                        for (filter in sdk.filters) {
                            val shadow = Shadow.extract<TunerFrontendLeaseTransitionTest.NativeFilter>(filter)
                            assertEquals(1, shadow.closes)
                        }
                    } finally {
                        resume.countDown()
                        scan.cancelScan()
                        job.get(10, TimeUnit.SECONDS)
                    }
                }
            }
        } finally {
            resume.countDown()
            worker.shutdownNow()
            boundary.onTuneRequest = null
            boundary.successfulTunes = false
            provider.database.close()
            check(worker.awaitTermination(5, TimeUnit.SECONDS))
        }
    }

    private fun verifyFailedFinalization(
        result: ChannelScanController.ScanResult,
        failure: ScanTerminalOutcome,
        rejectRollback: Boolean,
        context: Context,
    ) {
        val terminal = result.terminal
        val rows = TvProviderWriter(context, "real-ts-setup").existingChannelsResult().getOrThrow()
        assertTrue(terminal.publicationFailures.isEmpty())
        assertEquals(failure, terminal.outcome)
        val state = ChannelScanManager.setupScanState(1, result) as ScanState.Failed
        val cause =
            when (failure) {
                ScanTerminalOutcome.RESOURCE_LOST -> "TUNER_RESOURCE_LOST"
                ScanTerminalOutcome.INTERNAL_FAILURE -> "初期可視化に失敗"
                else -> "選局に失敗"
            }
        val sdkDetail =
            when (failure) {
                ScanTerminalOutcome.INTERNAL_FAILURE -> {
                    val detail = checkNotNull(terminal.failureDetail)
                    assertTrue(detail, detail.startsWith("Expected 1 rows but actual 0"))
                    detail
                }

                ScanTerminalOutcome.TUNE_REJECTED -> {
                    longTuneFailure
                }

                else -> {
                    null
                }
            }
        assertEquals(sdkDetail, terminal.failureDetail)
        if (rejectRollback) {
            assertTrue("新規登録の取り消しに失敗" in state.message)
            val primary = state.failureDiagnostics.first()
            assertTrue(cause in primary)
            assertEquals(listOfNotNull(primary, sdkDetail, "局の取り消しを拒否"), state.failureDiagnostics)
            assertEquals(3, rows.size)
        } else {
            assertTrue(cause in state.message)
            assertEquals(listOfNotNull(sdkDetail), state.failureDiagnostics)
            assertTrue(rows.isEmpty())
        }
        if (failure == ScanTerminalOutcome.TUNE_REJECTED) {
            assertTrue("結果コード=${Tuner.RESULT_UNAVAILABLE}" in terminal.detail)
        }
    }

    private fun runPlan(
        scan: ChannelScanController,
        candidates: List<ScanCandidate>,
        failure: ScanTerminalOutcome?,
        updates: MutableList<SetupScanProgress>,
        publicationFailure: PublicationFailure?,
    ): ChannelScanController.ScanResult {
        if (publicationFailure != null) return scan.startInitialScan(candidates.take(1))
        val plan = if (failure == ScanTerminalOutcome.INTERNAL_FAILURE) candidates.take(1) else candidates
        return scan.startInitialScan(plan) {
            updates += it
            if (failure == ScanTerminalOutcome.TUNE_REJECTED && it.candidate == candidates.last()) {
                TunerFrontendLeaseTransitionTest.NativeTuner.onTuneRequest = { error(longTuneFailure) }
            }
            // 進捗を受け取った側が失敗しても、選局・公開・取り消しのいずれも中断させない。
            if (failure != null || it.candidate == null) error("進捗通知失敗")
        }
    }

    private fun verifyRollbackProgress(
        failure: ScanTerminalOutcome,
        updates: List<SetupScanProgress>,
    ) {
        if (failure == ScanTerminalOutcome.INTERNAL_FAILURE) {
            assertEquals(SetupScanProgress(1, 1, null), updates[1])
            assertEquals(SetupScanProgress(1, 1, null, rollingBack = true), updates.last())
        } else {
            assertEquals(SetupScanProgress(1, 2, null, rollingBack = true), updates.last())
        }
    }

    private fun rollbackProvider(
        failure: ScanTerminalOutcome?,
        deleting: CountDownLatch,
        resume: CountDownLatch,
        publicationFailure: PublicationFailure?,
        rejectRollback: Boolean,
    ): TvProviderVisibilityTransactionTest.VisibilityProvider =
        object : TvProviderVisibilityTransactionTest.VisibilityProvider() {
            private var rejectVisibility = false

            override fun update(
                uri: Uri,
                values: ContentValues?,
                selection: String?,
                selectionArgs: Array<out String>?,
            ): Int = if (rejectVisibility) 0 else super.update(uri, values, selection, selectionArgs)

            override fun insert(
                uri: Uri,
                values: ContentValues?,
            ): Uri {
                val serviceId = values?.getAsInteger(TvContract.Channels.COLUMN_SERVICE_ID)
                if (publicationFailure?.rejectChannel == true && serviceId == 1432) {
                    publicationFailure.beforeFailure()
                    error("局の追加を拒否")
                }
                if (publicationFailure?.rejectPrograms == true && uri == TvContract.Programs.CONTENT_URI) {
                    publicationFailure.beforeFailure()
                    error("番組の追加を拒否")
                }
                return super.insert(uri, values)
            }

            override fun applyBatch(operations: ArrayList<ContentProviderOperation>): Array<ContentProviderResult> {
                if (failure == ScanTerminalOutcome.INTERNAL_FAILURE && operations.all { it.isUpdate }) {
                    assertEquals(2, operations.size)
                    rejectVisibility = true
                    try {
                        return super.applyBatch(operations)
                    } finally {
                        rejectVisibility = false
                    }
                }
                if (publicationFailure?.rejectRollback == true && operations.any { it.isDelete }) {
                    throw OperationApplicationException("局の取り消しを拒否")
                }
                if (failure != null && operations.any { it.isDelete }) {
                    assertEquals(3, operations.count { it.isDelete })
                    deleting.countDown()
                    check(resume.await(10, TimeUnit.SECONDS))
                    if (rejectRollback) throw OperationApplicationException("局の取り消しを拒否")
                }
                return super.applyBatch(operations)
            }
        }

    private fun verifyRequiredSi(
        engine: AribSiEngine,
        candidate: ScanCandidate,
    ) {
        val status =
            SiCollectionRequirements(ChannelScanController.PublishMode.SETUP_SCAN, SiDiscoveryProfile.ISDB_T)
                .evaluate(engine.serviceRegistrationSnapshot())
        assertTrue("候補${candidate.displayChannel} missing=${status.missing}", status.complete)
    }

    private fun registeredChannels(
        context: Context,
        candidate: ScanCandidate,
    ): Map<Int, Long?> {
        val rows = TvProviderWriter(context, "real-ts-setup").existingChannelsResult().getOrThrow()
        assertEquals(candidate.displayChannel, 3, rows.size)
        val ids = rows.associate { it.serviceKey.serviceId to it.tvProviderChannelId }
        assertEquals(candidate.displayChannel, setOf(1048, 1049, 1432), ids.keys)
        assertEquals(candidate.displayChannel, setOf(candidate.frequencyHz), rows.map { it.frequencyHz }.toSet())
        return ids
    }

    private fun advanceUntil(
        label: String,
        condition: () -> Boolean,
    ) {
        val start = System.nanoTime()
        var advanced = 0L
        while (!condition()) {
            check(advanced < 20000) { label }
            Thread.sleep(20)
            val elapsed = TimeUnit.NANOSECONDS.toMillis(System.nanoTime() - start)
            ShadowSystemClock.advanceBy(Duration.ofMillis(elapsed - advanced))
            advanced = elapsed
        }
    }
}
