package com.maleicacid.tvinput.tis

import org.junit.Test
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

@Suppress("MagicNumber")
class ProgramUpgradeCleanupTest {
    // 同一workerの待機・失敗・retryを一つの寿命で検査する。
    @Suppress("LongMethod")
    @Test
    fun slowCleanupRejectsUseWithoutWaitingAndFailedDeleteRetriesBeforeReady() {
        val readyField = ProgramUpgradeCleanup::class.java.getDeclaredField("ready").apply { isAccessible = true }
        val ready = readyField.get(null) as AtomicBoolean
        val runningField = ProgramUpgradeCleanup::class.java.getDeclaredField("running").apply { isAccessible = true }
        val running = runningField.get(null) as AtomicBoolean
        val workerField = ProgramUpgradeCleanup::class.java.getDeclaredField("worker").apply { isAccessible = true }
        val worker = workerField.get(null) as java.util.concurrent.ExecutorService
        val previous = ready.getAndSet(false)
        val entered = CountDownLatch(1)
        val release = CountDownLatch(1)
        val caller = Executors.newSingleThreadExecutor()
        val rows = (1L..10000L).toMutableSet()
        var committed = false
        val notifications =
            java.util.concurrent.atomic
                .AtomicInteger()
        try {
            val request =
                caller.submit<Boolean> {
                    ProgramUpgradeCleanup.ensure(cleanup = {
                        entered.countDown()
                        check(release.await(5, TimeUnit.SECONDS))
                        ProgramUpgradeCleanup.runCleanupTransaction(
                            rows.toList(),
                            deletePrograms = { ids ->
                                ids.takeWhile { it != 5000L }.forEach(rows::remove)
                                false
                            },
                            commitIdentity = {
                                committed = true
                                true
                            },
                        )
                    }, onComplete = {
                        check(!it)
                        notifications.incrementAndGet()
                        error("非同期通知先の失敗")
                    })
                }
            check(!request.get(1, TimeUnit.SECONDS))
            check(entered.await(1, TimeUnit.SECONDS))
            repeat(10) {
                check(!ProgramUpgradeCleanup.ensure(cleanup = { error("cleanupを重複実行しました") }))
            }
            check(!ready.get() && !committed)
            release.countDown()
            worker.submit {}.get(2, TimeUnit.SECONDS)
            check(!running.get() && !ready.get() && !committed && rows.size == 5001)
            check(notifications.get() == 1)
            check(
                !ProgramUpgradeCleanup.ensure(cleanup = {
                    ProgramUpgradeCleanup.runCleanupTransaction(
                        rows.toList(),
                        deletePrograms = { ids ->
                            ids.forEach(rows::remove)
                            true
                        },
                        commitIdentity = {
                            committed = true
                            true
                        },
                    )
                }),
            )
            worker.submit {}.get(2, TimeUnit.SECONDS)
            check(committed && rows.isEmpty())
            check(
                ProgramUpgradeCleanup.ensure(cleanup = { error("完了後に再削除しました") }, onComplete = {
                    check(it)
                    notifications.incrementAndGet()
                    error("準備済み通知先の失敗")
                }),
            )
            check(ready.get() && !running.get() && notifications.get() == 2)
            var notified = false
            check(ProgramUpgradeCleanup.ensure(cleanup = { error("完了後に再削除しました") }, onComplete = { notified = it }))
            check(notified && ready.get())
        } finally {
            release.countDown()
            worker.submit {}.get(2, TimeUnit.SECONDS)
            ready.set(previous)
            caller.shutdownNow()
        }
    }

    @Test
    fun contextIoIsConfinedToWorkerAndExceptionAllowsRetry() {
        val readyField = ProgramUpgradeCleanup::class.java.getDeclaredField("ready").apply { isAccessible = true }
        val ready = readyField.get(null) as AtomicBoolean
        val workerField = ProgramUpgradeCleanup::class.java.getDeclaredField("worker").apply { isAccessible = true }
        val worker = workerField.get(null) as java.util.concurrent.ExecutorService
        val previous = ready.getAndSet(false)
        val callerThread = Thread.currentThread()
        var attempts = 0
        val context =
            object : android.content.ContextWrapper(null) {
                override fun getApplicationContext(): android.content.Context = this

                override fun createDeviceProtectedStorageContext(): android.content.Context {
                    check(Thread.currentThread() !== callerThread)
                    attempts++
                    error("ストレージ利用不能")
                }
            }
        try {
            repeat(2) {
                check(!ProgramUpgradeCleanup.ensure(context))
                worker.submit {}.get(2, TimeUnit.SECONDS)
                check(!ready.get())
            }
            check(attempts == 2)
        } finally {
            ready.set(previous)
        }
    }

    @Test
    fun deletesOnlyOwnPrograms() {
        val rows =
            listOf(
                1L to "com.maleicacid.tvinput",
                2L to "other.package",
                3L to "com.maleicacid.tvinput",
                4L to null,
            )
        check(
            ProgramUpgradeCleanup.ownedProgramIds(rows, "com.maleicacid.tvinput") ==
                listOf(1L, 3L),
        )
    }

    @Test
    fun commitsIdentityOnlyAfterEveryDeleteSucceeds() {
        val deleted = mutableListOf<Long>()
        var committed = false
        val success =
            ProgramUpgradeCleanup.runCleanupTransaction(
                programIds = listOf(10L, 20L, 30L),
                deletePrograms = {
                    deleted += it
                    true
                },
                commitIdentity = {
                    committed = true
                    true
                },
            )
        check(success)
        check(deleted == listOf(10L, 20L, 30L))
        check(committed)
    }

    @Test
    fun failedDeleteStopsBeforeIdentityCommit() {
        val deleted = mutableListOf<Long>()
        var committed = false
        val success =
            ProgramUpgradeCleanup.runCleanupTransaction(
                programIds = listOf(10L, 20L, 30L),
                deletePrograms = {
                    deleted += it.takeWhile { id -> id != 20L }
                    false
                },
                commitIdentity = {
                    committed = true
                    true
                },
            )
        check(!success)
        check(deleted == listOf(10L))
        check(!committed)
    }
}
