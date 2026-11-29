package com.maleicacid.tvinput.tis

import android.content.ContentProviderOperation
import android.content.ContentUris
import android.content.Context
import android.media.tv.TvContract
import android.os.Build
import android.util.Log
import com.maleicacid.tvinput.common.LogTags
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean

// 同じcleanupの状態・I/O・完了通知を一つの所有者へ保ち、関数数だけを理由に分割しない。

/**
 * Product/TIS更新時の番組表cleanup。
 * Programsは再生成可能なcacheとして扱い、旧release provider-dataをmigrationしない。
 */
@Suppress("TooManyFunctions")
object ProgramUpgradeCleanup {
    private const val PREFS_NAME = "program_upgrade_cleanup"
    private const val KEY_SOFTWARE_IDENTITY = "software_identity"
    private val running = AtomicBoolean(false)
    private val ready = AtomicBoolean(false)
    private val worker =
        Executors.newSingleThreadExecutor { runnable ->
            Thread(runnable, "maleicacid-program-upgrade-cleanup").apply { isDaemon = true }
        }

    private val completionLock = Any()
    private val completions = mutableListOf<(Boolean) -> Unit>()

    /** Provider I/Oを呼出元で行わず、保留した利用要求へ完了を一度通知する。 */
    fun ensure(
        context: Context,
        onComplete: ((Boolean) -> Unit)? = null,
    ): Boolean = ensure(cleanup = { cleanup(context.applicationContext) }, onComplete = onComplete)

    // ready/runningと登録を同じlockで扱い、完了と登録の競合で要求を失わない。
    @Suppress("TooGenericExceptionCaught")
    internal fun ensure(
        cleanup: () -> Boolean,
        onComplete: ((Boolean) -> Unit)? = null,
    ): Boolean {
        var alreadyReady = false
        val start =
            synchronized(completionLock) {
                if (ready.get()) {
                    alreadyReady = true
                    false
                } else {
                    onComplete?.let(completions::add)
                    running.compareAndSet(false, true)
                }
            }
        if (alreadyReady) {
            onComplete?.let { notifyCompletion(it, true) }
            return true
        }
        if (start) {
            try {
                worker.execute {
                    val success =
                        try {
                            cleanup()
                        } catch (error: Exception) {
                            Log.w(LogTags.TIS, "Program upgrade cleanupに失敗しました", error)
                            false
                        }
                    complete(success)
                }
            } catch (error: java.util.concurrent.RejectedExecutionException) {
                Log.w(LogTags.TIS, "Program upgrade cleanupを受け付けられません", error)
                complete(false)
            }
        }
        return false
    }

    private fun complete(success: Boolean) {
        if (success) {
            Log.i(LogTags.TIS, "PROGRAM_UPGRADE_CLEANUP_COMPLETED")
        } else {
            Log.w(LogTags.TIS, "PROGRAM_UPGRADE_CLEANUP_FAILED")
        }
        val callbacks =
            synchronized(completionLock) {
                ready.set(success)
                running.set(false)
                completions.toList().also { completions.clear() }
            }
        callbacks.forEach { notifyCompletion(it, success) }
    }

    // cleanup成否と通知先の失敗を分離し、準備済み経路でも同じ診断へ渡す。
    @Suppress("TooGenericExceptionCaught")
    private fun notifyCompletion(
        callback: (Boolean) -> Unit,
        success: Boolean,
    ) {
        try {
            callback(success)
        } catch (error: Exception) {
            Log.w(LogTags.TIS, "Program cleanup完了通知に失敗しました", error)
        }
    }

    // 未準備の原因を発生点で返す。I/Oは単一workerだけが実行する。
    @Suppress("ReturnCount")
    private fun cleanup(appContext: Context): Boolean {
        val storage = appContext.createDeviceProtectedStorageContext()
        val prefs = storage.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val currentIdentity = currentSoftwareIdentity(appContext) ?: return false
        if (prefs.getString(KEY_SOFTWARE_IDENTITY, null) == currentIdentity) return true

        val inputId = TisInputIdResolver.resolveOwnInputId(appContext) ?: return false
        val completed =
            deleteOwnedPrograms(appContext, inputId) {
                prefs.edit().putString(KEY_SOFTWARE_IDENTITY, currentIdentity).commit()
            }
        if (!completed) {
            Log.w(LogTags.TIS, "Program upgrade cleanupを完了できません inputId=$inputId")
            return false
        }
        Log.i(LogTags.TIS, "旧product buildのProgram行を破棄しました inputId=$inputId")
        return true
    }

    internal fun deleteOwnedPrograms(
        context: Context,
        inputId: String,
        commitIdentity: () -> Boolean,
    ): Boolean {
        val programIds = queryOwnedProgramIds(context, inputId) ?: return false
        return runCleanupTransaction(programIds, { deletePrograms(context, it) }, commitIdentity)
    }

    private fun currentSoftwareIdentity(context: Context): String? =
        runCatching {
            val packageInfo = context.packageManager.getPackageInfo(context.packageName, 0)
            val digest = java.security.MessageDigest.getInstance("SHA-256")
            java.security.DigestInputStream(java.io.FileInputStream(context.applicationInfo.sourceDir), digest).use {
                it.copyTo(java.io.OutputStream.nullOutputStream())
            }
            val artifactIdentity = digest.digest().joinToString("") { "%02x".format(it) }
            "${Build.FINGERPRINT}|${packageInfo.longVersionCode}|$artifactIdentity"
        }.onFailure {
            Log.w(LogTags.TIS, "Program upgrade cleanup software identityを取得できません", it)
        }.getOrNull()

    private fun queryOwnedProgramIds(
        context: Context,
        inputId: String,
    ): List<Long>? =
        runCatching {
            val channelCursor =
                context.contentResolver.query(
                    TvContract.buildChannelsUriForInput(inputId),
                    arrayOf(TvContract.Channels._ID),
                    null,
                    null,
                    null,
                ) ?: error("TvProviderのチャンネル問い合わせがnull cursorを返しました")
            val channelIds = mutableListOf<Long>()
            channelCursor.use { cursor ->
                while (cursor.moveToNext()) channelIds += cursor.getLong(0)
            }

            val rows = mutableListOf<Pair<Long, String?>>()
            channelIds.forEach { channelId ->
                val programCursor =
                    context.contentResolver.query(
                        TvContract.buildProgramsUriForChannel(channelId),
                        arrayOf(
                            TvContract.Programs._ID,
                            TvContract.Programs.COLUMN_PACKAGE_NAME,
                        ),
                        null,
                        null,
                        null,
                    ) ?: error("TvProviderの番組問い合わせがnull cursorを返しました channelId=$channelId")
                programCursor.use { cursor ->
                    while (cursor.moveToNext()) {
                        rows += cursor.getLong(0) to cursor.getString(1)
                    }
                }
            }
            ownedProgramIds(rows, context.packageName)
        }.onFailure {
            Log.w(LogTags.TIS, "旧Program行の列挙に失敗しました", it)
        }.getOrNull()

    private fun deletePrograms(
        context: Context,
        programIds: List<Long>,
    ): Boolean =
        runCatching {
            val operations =
                programIds.map { id ->
                    ContentProviderOperation
                        .newDelete(ContentUris.withAppendedId(TvContract.Programs.CONTENT_URI, id))
                        .withExpectedCount(1)
                        .build()
                }
            TvProviderWriter.programOperationBatches(operations, context.attributionSource).forEach { batch ->
                val results = context.contentResolver.applyBatch(TvContract.AUTHORITY, ArrayList(batch))
                check(results.size == batch.size && results.all { it.count == 1 }) {
                    "旧Program行の一括削除結果が一致しません"
                }
            }
            true
        }.onFailure {
            Log.w(LogTags.TIS, "旧Program行の一括削除に失敗しました", it)
        }.getOrDefault(false)

    internal fun ownedProgramIds(
        rows: List<Pair<Long, String?>>,
        ownPackage: String,
    ): List<Long> = rows.filter { it.second == ownPackage }.map { it.first }

    internal fun runCleanupTransaction(
        programIds: List<Long>,
        deletePrograms: (List<Long>) -> Boolean,
        commitIdentity: () -> Boolean,
    ): Boolean {
        return deletePrograms(programIds) && commitIdentity()
    }
}
