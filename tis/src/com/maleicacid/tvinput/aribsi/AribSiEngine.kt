package com.maleicacid.tvinput.aribsi

import android.content.Context
import android.util.Log
import com.maleicacid.tvinput.aribsi.generated.CurrentPatPmtPid
import com.maleicacid.tvinput.common.LogTags
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.common.TsPid
import java.util.concurrent.locks.ReentrantReadWriteLock
import kotlin.concurrent.withLock

// 同じ状態・境界を扱う操作群を一つの所有者に保つ。
@Suppress("TooManyFunctions")
class AribSiEngine(
    @Suppress("UNUSED_PARAMETER") context: Context,
) : AutoCloseable {
    // parserの寿命とprofileだけを排他的に変更する。SI事実の排他はRust側の既存mutexが担う。
    private val lock = ReentrantReadWriteLock()
    private var nativeParser = NativeAribSiParser()

    // 既存lockの取得前・取得直後・解放直前だけを観測する。ログ出力はlock解放後。
    private inline fun <T> withObservedLock(
        operation: String,
        pid: TsPid? = null,
        exclusive: Boolean = false,
        block: () -> T,
    ): T {
        val lifetimeLock = if (exclusive) lock.writeLock() else lock.readLock()
        if (!Log.isLoggable(LogTags.TIS, Log.DEBUG)) return lifetimeLock.withLock(block)
        val requestedNs = System.nanoTime()
        var acquiredNs = requestedNs
        var finishedNs = requestedNs
        try {
            return lifetimeLock.withLock {
                acquiredNs = System.nanoTime()
                try {
                    block()
                } finally {
                    finishedNs = System.nanoTime()
                }
            }
        } finally {
            if (maxOf(acquiredNs - requestedNs, finishedNs - acquiredNs) >= SI_TIMING_LOG_MIN_NS) {
                logLockTiming(operation, pid, exclusive, requestedNs, acquiredNs, finishedNs)
            }
        }
    }

    @Suppress("LongParameterList")
    private fun logLockTiming(
        operation: String,
        pid: TsPid?,
        exclusive: Boolean,
        requestedNs: Long,
        acquiredNs: Long,
        finishedNs: Long,
    ) {
        Log.d(
            LogTags.TIS,
            "SI_LOCK engine=${System.identityHashCode(this)} operation=$operation pid=${pid?.value} " +
                "exclusive=$exclusive " +
                "requestedNs=$requestedNs acquiredNs=$acquiredNs finishedNs=$finishedNs " +
                "waitNs=${acquiredNs - requestedNs} holdNs=${finishedNs - acquiredNs}",
        )
    }

    fun ingestSection(
        pid: TsPid,
        section: ByteArray,
    ): SiIngestResult =
        withObservedLock("ingest", pid) {
            val status = nativeParser.ingestSection(pid, section)
            if (status != SiStatus.OK) {
                Log.w(LogTags.ARIBSI, "section 取り込み異常 pid=${pid.value} size=${section.size} status=$status")
            }
            SiIngestResult(pid = pid, status = status)
        }

    internal fun registrationForCompletePmt(
        pid: TsPid,
        serviceId: Int,
        section: ByteArray,
    ): ServiceRegistrationSnapshot? =
        withObservedLock("registrationForCompletePmt", pid) {
            nativeParser.registrationForCompletePmt(pid, serviceId, section)
        }

    fun takeProgramPublishSnapshot(): ProgramPublishSnapshot =
        withObservedLock("takeProgramPublishSnapshot") {
            nativeParser.takeProgramPublishSnapshot()
        }

    fun serviceRegistrationSnapshot(): ServiceRegistrationSnapshot =
        withObservedLock("serviceRegistrationSnapshot") {
            nativeParser.serviceRegistrationSnapshot()
        }

    fun tryServiceRegistrationSnapshot(): ServiceRegistrationSnapshot? {
        val debug = Log.isLoggable(LogTags.TIS, Log.DEBUG)
        val requestedNs = if (debug) System.nanoTime() else 0L
        val reader = lock.readLock()
        if (!reader.tryLock()) {
            if (debug) {
                Log.d(
                    LogTags.TIS,
                    "SI_LOCK engine=${System.identityHashCode(this)} operation=tryServiceRegistrationSnapshot " +
                        "exclusive=false requestedNs=$requestedNs result=busy",
                )
            }
            return null
        }
        val acquiredNs = if (debug) System.nanoTime() else 0L
        return try {
            nativeParser.tryServiceRegistrationSnapshot()
        } finally {
            val finishedNs = if (debug) System.nanoTime() else 0L
            reader.unlock()
            if (debug && maxOf(acquiredNs - requestedNs, finishedNs - acquiredNs) >= SI_TIMING_LOG_MIN_NS) {
                logLockTiming("tryServiceRegistrationSnapshot", null, false, requestedNs, acquiredNs, finishedNs)
            }
        }
    }

    // CAS discovery APIは設計契約として保持する。利用側の変更だけを理由に削除しない。
    @Suppress("unused")
    fun casDiscoverySnapshot(): CasDiscoverySnapshot =
        withObservedLock("casDiscoverySnapshot") {
            nativeParser.casDiscoverySnapshot()
        }

    internal fun pmtPidFromCurrentPat(
        key: ServiceKey,
        section: ByteArray,
    ): CurrentPatPmtPid =
        withObservedLock("pmtPidFromCurrentPat", TsPid.PAT) {
            nativeParser.pmtPidFromCurrentPat(key, section)
        }

    fun pmtPidsForSectionFilters(): Set<TsPid> =
        withObservedLock("pmtPidsForSectionFilters") {
            nativeParser.pmtPidsForSectionFilters()
        }

    fun livePlaybackSnapshot(): LivePlaybackSnapshot =
        withObservedLock("livePlaybackSnapshot") {
            nativeParser.livePlaybackSnapshot()
        }

    fun liveControlSnapshot(key: ServiceKey): LivePlaybackSnapshot =
        withObservedLock("liveControlSnapshot") {
            nativeParser.liveControlSnapshot(key)
        }

    fun publicationSnapshotReader(): () -> LivePlaybackSnapshot =
        withObservedLock("publicationSnapshotReader") {
            nativeParser.publicationSnapshotReader()
        }

    fun broadcastClockSnapshot(): AribBroadcastClockFact? =
        withObservedLock("broadcastClockSnapshot", TsPid.TDT) {
            nativeParser.broadcastClockSnapshot()
        }

    fun reset(discoveryProfile: Int = SiDiscoveryProfile.ISDB_T) =
        withObservedLock("reset", exclusive = true) {
            nativeParser.close()
            nativeParser = NativeAribSiParser()
            nativeParser.setDiscoveryProfile(discoveryProfile)
        }

    fun setDiscoveryProfile(discoveryProfile: Int) =
        withObservedLock("setDiscoveryProfile", exclusive = true) {
            nativeParser.setDiscoveryProfile(discoveryProfile)
        }

    override fun close() = withObservedLock("close", exclusive = true) { nativeParser.close() }
}

// 高頻度のSI処理で1ms未満の短い処理・待ちを省略する診断上のしきい値。
internal const val SI_TIMING_LOG_MIN_NS = 1_000_000L
