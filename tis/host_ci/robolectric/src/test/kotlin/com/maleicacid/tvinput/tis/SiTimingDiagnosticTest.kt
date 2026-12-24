// 実JNIの結果と、既存のlock取得・JNI呼出しの診断だけを比較する。
package com.maleicacid.tvinput.tis

import android.util.Log
import com.maleicacid.tvinput.aribsi.AribSiEngine
import com.maleicacid.tvinput.aribsi.NativeAribSiParser
import com.maleicacid.tvinput.aribsi.ServiceRegistrationSnapshot
import com.maleicacid.tvinput.common.LogTags
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowLog
import org.robolectric.util.ReflectionHelpers
import java.util.concurrent.FutureTask
import java.util.concurrent.TimeUnit
import java.util.concurrent.locks.ReentrantLock

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class SiTimingDiagnosticTest {
    @Test
    fun sharedLockReportsWaitSeparatelyWithoutChangingSnapshotResult() {
        AribSiEngine(RuntimeEnvironment.getApplication()).use { engine ->
            val expected = engine.serviceRegistrationSnapshot()
            val lock = ReflectionHelpers.getField<ReentrantLock>(engine, "lock")
            for (debug in listOf(true, false)) {
                ShadowLog.clear()
                ShadowLog.setLoggable(LogTags.TIS, if (debug) Log.DEBUG else Log.INFO)
                check(snapshotAfterContention(engine, lock) == expected)
                val logs = timingLogs("SI_LOCK")
                if (debug) {
                    val busy = logs.single { "operation=tryServiceRegistrationSnapshot" in it }
                    val timing = logs.single { "operation=serviceRegistrationSnapshot" in it }
                    check("result=busy" in busy)
                    check("engine=${System.identityHashCode(engine)} " in timing)
                    check(value(timing, "waitNs") >= TimeUnit.MILLISECONDS.toNanos(1))
                    check(value(timing, "holdNs") >= 0L)
                    check(value(timing, "requestedNs") + value(timing, "waitNs") == value(timing, "acquiredNs"))
                    check(value(timing, "acquiredNs") + value(timing, "holdNs") == value(timing, "finishedNs"))
                } else {
                    check(logs.isEmpty())
                }
            }
        }
    }

    private fun snapshotAfterContention(
        engine: AribSiEngine,
        lock: ReentrantLock,
    ): ServiceRegistrationSnapshot {
        val snapshot = FutureTask { engine.serviceRegistrationSnapshot() }
        val reader = Thread(snapshot)
        lock.lock()
        try {
            reader.start()
            val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(5)
            while (!lock.hasQueuedThread(reader) && System.nanoTime() < deadline) {
                Thread.sleep(1)
            }
            check(lock.hasQueuedThread(reader))
            // try入口は同じlockがbusyでも待たず、JNIを呼ばない従来契約を維持する。
            val trySnapshot = FutureTask { engine.tryServiceRegistrationSnapshot() }
            Thread(trySnapshot).start()
            check(trySnapshot.get(5, TimeUnit.SECONDS) == null)
            Thread.sleep(5)
        } finally {
            lock.unlock()
            reader.join(5_000)
        }
        return snapshot.get(5, TimeUnit.SECONDS)
    }

    @Test
    fun nativeTimingPreservesResultAndReportsOnlyEnabledSlowCall() {
        NativeAribSiParser().use { parser ->
            val expected = parser.serviceRegistrationSnapshot()
            // 診断の時間境界を、実JNI snapshotを返す遅い呼出しで検査する。
            val observedCall =
                NativeAribSiParser::class.java.declaredMethods
                    .single { it.name.startsWith("observedNativeCall") && it.parameterCount == 3 }
                    .apply { isAccessible = true }
            for (debug in listOf(true, false)) {
                ShadowLog.clear()
                ShadowLog.setLoggable(LogTags.TIS, if (debug) Log.DEBUG else Log.INFO)
                val snapshot: () -> ServiceRegistrationSnapshot = {
                    Thread.sleep(5)
                    parser.serviceRegistrationSnapshot()
                }
                val actual = observedCall.invoke(parser, "testSnapshot", null, snapshot)
                check(actual == expected)
                val logs = timingLogs("SI_JNI")
                if (debug) {
                    val timing = logs.single { "operation=testSnapshot " in it }
                    check(value(timing, "runNs") >= TimeUnit.MILLISECONDS.toNanos(1))
                    check(value(timing, "startNs") + value(timing, "runNs") == value(timing, "endNs"))
                } else {
                    check(logs.isEmpty())
                }
            }
        }
    }

    private fun timingLogs(event: String): List<String> =
        ShadowLog.getLogsForTag(LogTags.TIS).map { it.msg }.filter { it.startsWith("$event ") }

    private fun value(
        message: String,
        name: String,
    ): Long = requireNotNull(Regex("""\b$name=(\d+)""").find(message)).groupValues[1].toLong()
}
