// 実JNIの結果と、既存のlock取得・JNI呼出しの診断だけを比較する。
package com.maleicacid.tvinput.tis

import android.util.Log
import com.maleicacid.tvinput.aribsi.AribSiEngine
import com.maleicacid.tvinput.aribsi.NativeAribSiParser
import com.maleicacid.tvinput.aribsi.NativeSiException
import com.maleicacid.tvinput.aribsi.NativeSiFailureReason
import com.maleicacid.tvinput.aribsi.ServiceRegistrationSnapshot
import com.maleicacid.tvinput.aribsi.SiStatus
import com.maleicacid.tvinput.aribsi.generated.BroadcastClockDto
import com.maleicacid.tvinput.aribsi.generated.BulkSnapshotDto
import com.maleicacid.tvinput.aribsi.generated.CurrentPatPmtPid
import com.maleicacid.tvinput.aribsi.generated.SiCollectionSnapshotDto
import com.maleicacid.tvinput.common.LogTags
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.common.TsPid
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import org.robolectric.annotation.Implementation
import org.robolectric.annotation.Implements
import org.robolectric.shadows.ShadowLog
import org.robolectric.shadows.ShadowSystemClock
import org.robolectric.util.ReflectionHelpers
import java.time.Duration
import java.util.concurrent.FutureTask
import java.util.concurrent.TimeUnit
import java.util.concurrent.locks.ReentrantReadWriteLock

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class SiTimingDiagnosticTest {
    @Test
    fun sharedLockReportsWaitSeparatelyWithoutChangingSnapshotResult() {
        AribSiEngine(RuntimeEnvironment.getApplication()).use { engine ->
            val expected = engine.serviceRegistrationSnapshot()
            val lock = ReflectionHelpers.getField<ReentrantReadWriteLock>(engine, "lock")
            for (debug in listOf(true, false)) {
                ShadowLog.clear()
                ShadowLog.setLoggable(LogTags.TIS, if (debug) Log.DEBUG else Log.INFO)
                check(snapshotAfterContention(engine, lock) == expected)
                val logs = timingLogs("SI_LOCK")
                if (debug) {
                    val busy =
                        checkNotNull(logs.singleOrNull { "operation=tryServiceRegistrationSnapshot" in it }) { logs }
                    val timing =
                        checkNotNull(logs.singleOrNull { "operation=serviceRegistrationSnapshot" in it }) { logs }
                    check("result=busy" in busy && "exclusive=false " in busy)
                    check("exclusive=false " in timing)
                    check("engine=${System.identityHashCode(engine)} " in timing)
                    check(value(timing, "waitNs") >= TimeUnit.MILLISECONDS.toNanos(1))
                    check(value(timing, "holdNs") >= 0L)
                    check(value(timing, "requestedNs") + value(timing, "waitNs") == value(timing, "acquiredNs"))
                    check(value(timing, "acquiredNs") + value(timing, "holdNs") == value(timing, "finishedNs"))
                } else {
                    check(logs.isEmpty())
                }
                ShadowLog.clear()
                // clear()はRobolectricのtag別log levelも初期化する。
                ShadowLog.setLoggable(LogTags.TIS, if (debug) Log.DEBUG else Log.INFO)
                resetAfterContention(engine, lock)
                val resetLogs = timingLogs("SI_LOCK")
                if (debug) {
                    val timing = checkNotNull(resetLogs.singleOrNull { "operation=reset" in it }) { resetLogs }
                    check("exclusive=true " in timing)
                    check(value(timing, "waitNs") >= TimeUnit.MILLISECONDS.toNanos(1))
                } else {
                    check(resetLogs.isEmpty())
                }
            }
        }
    }

    private fun awaitQueued(
        lock: ReentrantReadWriteLock,
        thread: Thread,
    ) {
        // Robolectricの仮想時計が止まっていても試験自身は有限回で失敗する。
        repeat(5_000) {
            if (lock.hasQueuedThread(thread)) return
            Thread.sleep(1)
        }
        check(lock.hasQueuedThread(thread))
    }

    private fun resetAfterContention(
        engine: AribSiEngine,
        lock: ReentrantReadWriteLock,
    ) {
        val reset = FutureTask { engine.reset() }
        val writer = Thread(reset)
        lock.readLock().lock()
        try {
            writer.start()
            awaitQueued(lock, writer)
            // 実時計・仮想時計どちらでも計測対象の待ちを1ms以上に固定する。
            Thread.sleep(5)
            ShadowSystemClock.advanceBy(Duration.ofMillis(5))
        } finally {
            lock.readLock().unlock()
            writer.join(5_000)
        }
        reset.get(5, TimeUnit.SECONDS)
    }

    private fun snapshotAfterContention(
        engine: AribSiEngine,
        lock: ReentrantReadWriteLock,
    ): ServiceRegistrationSnapshot {
        val snapshot = FutureTask { engine.serviceRegistrationSnapshot() }
        val reader = Thread(snapshot)
        lock.writeLock().lock()
        try {
            reader.start()
            awaitQueued(lock, reader)
            // try入口は同じlockがbusyでも待たず、JNIを呼ばない従来契約を維持する。
            val trySnapshot = FutureTask { engine.tryServiceRegistrationSnapshot() }
            Thread(trySnapshot).start()
            check(trySnapshot.get(5, TimeUnit.SECONDS) == null)
            // 実時計・仮想時計どちらでも計測対象の待ちを1ms以上に固定する。
            Thread.sleep(5)
            ShadowSystemClock.advanceBy(Duration.ofMillis(5))
        } finally {
            lock.writeLock().unlock()
            reader.join(5_000)
        }
        return snapshot.get(5, TimeUnit.SECONDS)
    }
}

// 実JNI試験とのclassloader所有権を共有しないよう、CIのclass単位fork境界で分ける。
@RunWith(RobolectricTestRunner::class)
@Config(
    sdk = [35],
    instrumentedPackages = ["com.maleicacid.tvinput.aribsi"],
    shadows = [SiNativeTimingDiagnosticTest.SlowNativeBoundary::class],
)
class SiNativeTimingDiagnosticTest {
    @Test
    @Suppress("LongMethod")
    fun nativeTimingPreservesResultAndReportsOnlyEnabledSlowCall() {
        AribSiEngine(RuntimeEnvironment.getApplication()).use { engine ->
            val pid = TsPid(0x100)
            val key = ServiceKey(4, 0x4010, 101)
            val section = byteArrayOf(0)
            val publicationRead = engine.publicationSnapshotReader()
            val operations: List<Pair<List<String>, () -> Any?>> =
                listOf(
                    listOf("ingest") to { engine.ingestSection(pid, section) },
                    listOf("registrationForCompletePmt") to {
                        checkNotNull(engine.registrationForCompletePmt(pid, key.serviceId, section))
                    },
                    listOf("registrationForCompletePmt") to {
                        check(engine.registrationForCompletePmt(pid, key.serviceId, byteArrayOf(2)) == null)
                    },
                    listOf("registrationForCompletePmt") to {
                        val failure =
                            runCatching {
                                engine.registrationForCompletePmt(pid, key.serviceId, byteArrayOf(1))
                            }.exceptionOrNull()
                        check(failure is NativeSiException && failure.reason == NativeSiFailureReason.JNI_OUTPUT)
                        failure.reason
                    },
                    listOf("pmtPidFromCurrentPat") to { engine.pmtPidFromCurrentPat(key, section) },
                    listOf("pmtPidSnapshot") to { engine.pmtPidsForSectionFilters() },
                    listOf("nativeSiCollectionSnapshotTyped") to { engine.serviceRegistrationSnapshot() },
                    listOf("tryCollectionSnapshot") to { engine.tryServiceRegistrationSnapshot() },
                    listOf("nativeSnapshotBulkTyped") to publicationRead,
                    listOf("nativeLiveControlSnapshotTyped") to { engine.liveControlSnapshot(key) },
                    listOf("broadcastClockSnapshot") to { engine.broadcastClockSnapshot() },
                )
            for ((expectedOperations, call) in operations) {
                // JNI境界だけを遅らせ、診断が無効でも有効でも同じ本番入口・戻り値を検査する。
                ShadowLog.clear()
                ShadowLog.setLoggable(LogTags.TIS, Log.INFO)
                val expected = call()
                check(timingLogs("SI_JNI").isEmpty())
                check(timingLogs("SI_LOCK").isEmpty())
                ShadowLog.setLoggable(LogTags.TIS, Log.DEBUG)
                check(call() == expected)
                val logs = timingLogs("SI_JNI")
                check(logs.size == expectedOperations.size)
                for ((operation, timing) in expectedOperations.zip(logs)) {
                    check("operation=$operation " in timing)
                    check(value(timing, "runNs") >= TimeUnit.MILLISECONDS.toNanos(1))
                    check(value(timing, "startNs") + value(timing, "runNs") == value(timing, "endNs"))
                }
                if (expectedOperations.singleOrNull() == "nativeSnapshotBulkTyped") {
                    check(timingLogs("SI_LOCK").isEmpty())
                    check("pid=null " in logs.single())
                    continue
                }
                val lockTiming = timingLogs("SI_LOCK").single()
                check("exclusive=false " in lockTiming)
                check(value(lockTiming, "acquiredNs") <= value(logs.first(), "startNs"))
                check(value(logs.last(), "endNs") <= value(lockTiming, "finishedNs"))
                val inputPid =
                    when (expectedOperations.first()) {
                        "ingest", "registrationForCompletePmt" -> pid.value
                        "pmtPidFromCurrentPat" -> TsPid.PAT.value
                        "broadcastClockSnapshot" -> TsPid.TDT.value
                        else -> null
                    }
                check("pid=$inputPid " in logs.first() && "pid=$inputPid " in lockTiming)
            }
        }
    }

    @Test
    fun deferredBulkTimingKeepsTheReaderEngineWithoutHoldingLifetimeLock() {
        val context = RuntimeEnvironment.getApplication()
        AribSiEngine(context).use { first ->
            AribSiEngine(context).use { second ->
                val firstRead = first.publicationSnapshotReader()
                val secondRead = second.publicationSnapshotReader()
                val firstId = System.identityHashCode(first)
                val secondId = System.identityHashCode(second)
                check(firstId != secondId)
                val readers = listOf(secondRead, firstRead, firstRead, secondRead)
                ShadowLog.clear()
                ShadowLog.setLoggable(LogTags.TIS, Log.INFO)
                val expected = readers.map { it() }
                check(timingLogs("SI_JNI").isEmpty())
                check(timingLogs("SI_LOCK").isEmpty())
                ShadowLog.setLoggable(LogTags.TIS, Log.DEBUG)
                check(readers.map { it() } == expected)
                val logs = timingLogs("SI_JNI")
                check(logs.size == 4)
                check(logs.all { "operation=nativeSnapshotBulkTyped pid=null " in it })
                check(
                    logs.map { it.substringAfter(" engine=") } ==
                        listOf(secondId, firstId, firstId, secondId).map(Int::toString),
                )
                check(logs.all { value(it, "runNs") >= TimeUnit.MILLISECONDS.toNanos(1) })
                check(timingLogs("SI_LOCK").isEmpty())
            }
        }
    }

    // 実JNIの回帰は既存host CIに委ね、ここでは呼出し時間と結果を制御する。
    @Implements(NativeAribSiParser::class, isInAndroidSdk = false)
    @Suppress("UNUSED_PARAMETER")
    class SlowNativeBoundary {
        // JNI境界の生成関数と同じ署名で、試験用の有効handleを返す。
        @Implementation
        @Suppress("FunctionOnlyReturningConstant")
        fun nativeCreate(): Long = 1L

        @Implementation
        fun nativeDestroy(handle: Long): Int = SiStatus.OK

        @Implementation
        fun nativeIngestSection(
            handle: Long,
            pid: Int,
            section: ByteArray,
        ): Int = delayed(SiStatus.OK)

        @Implementation
        fun nativeRegistrationForCompletePmt(
            handle: Long,
            pid: Int,
            serviceId: Int,
            section: ByteArray,
        ): SiCollectionSnapshotDto? {
            delayed(Unit)
            if (section.contentEquals(byteArrayOf(1))) {
                throw NativeSiException("JNI_OUTPUT", "試験用JNI異常")
            }
            return if (section.contentEquals(byteArrayOf(2))) {
                null
            } else {
                SiCollectionSnapshotDto(0, emptyList(), emptyList(), emptyList(), emptyList(), emptyList())
            }
        }

        @Implementation
        fun nativeBroadcastClock(handle: Long): BroadcastClockDto = delayed(BroadcastClockDto(0x70, 0xea60, 0L))

        @Implementation
        fun nativePmtPidFromCurrentPat(
            handle: Long,
            tsid: Int,
            serviceId: Int,
            section: ByteArray,
        ): CurrentPatPmtPid = delayed(CurrentPatPmtPid.Current(0x100))

        @Implementation
        fun nativeSnapshotPmtPidsForSectionFilters(handle: Long): IntArray = delayed(intArrayOf(0x100))

        @Implementation
        fun nativeSiCollectionSnapshotTyped(handle: Long): SiCollectionSnapshotDto =
            delayed(SiCollectionSnapshotDto(0, emptyList(), emptyList(), emptyList(), emptyList(), emptyList()))

        @Implementation
        fun nativeTrySiCollectionSnapshotTyped(handle: Long): SiCollectionSnapshotDto? = delayed(null)

        @Implementation
        fun nativeLiveControlSnapshotTyped(
            handle: Long,
            onid: Int,
            tsid: Int,
            sid: Int,
        ): BulkSnapshotDto = nativeSnapshotBulkTyped(handle)

        @Implementation
        fun nativeSnapshotBulkTyped(handle: Long): BulkSnapshotDto =
            delayed(
                BulkSnapshotDto(
                    0L,
                    0,
                    null,
                    emptyList(),
                    emptyList(),
                    emptyList(),
                    emptyList(),
                    emptyList(),
                    emptyList(),
                    emptyList(),
                    emptyList(),
                    emptyList(),
                ),
            )

        private fun <T> delayed(result: T): T {
            // Robolectricの計測対象によって実時計と仮想時計が使われるため、両方を進める。
            Thread.sleep(5)
            ShadowSystemClock.advanceBy(Duration.ofMillis(5))
            return result
        }
    }
}

private fun timingLogs(event: String): List<String> =
    ShadowLog.getLogsForTag(LogTags.TIS).map { it.msg }.filter { it.startsWith("$event ") }

private fun value(
    message: String,
    name: String,
): Long = requireNotNull(Regex("""\b$name=(\d+)""").find(message)).groupValues[1].toLong()
