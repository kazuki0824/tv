package com.maleicacid.tvinput.tis

import android.content.Context
import android.database.sqlite.SQLiteException
import android.media.tv.TvContract
import android.os.UserManager
import android.util.Log
import com.maleicacid.tvinput.common.LogTags

// 同じ状態・境界を扱う操作群を一つの所有者に保つ。
@Suppress("TooManyFunctions")
object DirectBootGuard {
    data class DirectBootPendingState(
        val pending: Boolean,
        val lastLockedBootReceivedAt: Long,
        val bootReason: String,
        val lastSkippedReason: String,
    )

    enum class DrainDecision {
        START_BOOT_EPG_SYNC,
        SKIP_NO_PENDING,
        SKIP_LOCKED,
        SKIP_USER_STATE_UNAVAILABLE,
        SKIP_TV_PROVIDER_UNAVAILABLE,
    }

    private const val PREFS = "maleicacid_direct_boot_epg"
    private const val KEY_PENDING = "pending"
    private const val KEY_LAST_LOCKED_BOOT_RECEIVED_AT = "lastLockedBootReceivedAt"
    private const val KEY_BOOT_REASON = "bootReason"
    private const val KEY_LAST_SKIPPED_REASON = "lastSkippedReason"

    // Editor chain は末尾の apply() で確定する。行を跨ぐ呼出しに対する誤検知だけを抑制する。
    @Suppress("AndroidLintCommitPrefEdits")
    fun onLockedBootCompleted(
        context: Context,
        nowMillis: Long,
        bootReason: String,
    ) {
        val prefs = prefs(context)
        prefs
            .edit()
            .putBoolean(KEY_PENDING, true)
            .putLong(KEY_LAST_LOCKED_BOOT_RECEIVED_AT, nowMillis)
            .putString(KEY_BOOT_REASON, bootReason)
            .putString(KEY_LAST_SKIPPED_REASON, "LOCKED_BOOT_DEFERRED")
            .apply()
        Log.i(LogTags.TIS, "Direct Boot 中の boot EPG 同期を延期しました reason=$bootReason")
    }

    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("ReturnCount")
    fun drainIfUserUnlocked(
        context: Context,
        source: String,
        nowMillis: Long,
    ): DrainDecision {
        val prefs = prefs(context)
        if (!prefs.getBoolean(KEY_PENDING, false)) return DrainDecision.SKIP_NO_PENDING
        when (readUserUnlocked(context, source)) {
            null -> return DrainDecision.SKIP_USER_STATE_UNAVAILABLE
            false -> return DrainDecision.SKIP_LOCKED
            true -> Unit
        }
        if (!isTvProviderReady(context)) {
            return DrainDecision.SKIP_TV_PROVIDER_UNAVAILABLE
        }
        Log.i(LogTags.TIS, "Direct Boot pending boot EPG 同期を開始します source=$source now=$nowMillis")
        return DrainDecision.START_BOOT_EPG_SYNC
    }

    // null は照会失敗またはサービス不在を表す。
    @Suppress("TooGenericExceptionCaught")
    internal fun readUserUnlocked(
        context: Context,
        source: String,
    ): Boolean? =
        try {
            context.getSystemService(UserManager::class.java)?.isUserUnlocked
        } catch (error: RuntimeException) {
            Log.w(LogTags.TIS, "ユーザーのロック解除状態を取得できません source=$source", error)
            null
        }

    // 同じ式で apply() を呼び、pending の変更を確定する。
    @Suppress("AndroidLintCommitPrefEdits")
    fun clearPending(context: Context) {
        prefs(context).edit().putBoolean(KEY_PENDING, false).apply()
    }

    fun isPending(context: Context): Boolean = prefs(context).getBoolean(KEY_PENDING, false)

    // Editor chain の末尾で apply() を呼ぶ。
    @Suppress("AndroidLintCommitPrefEdits")
    fun deferPending(
        context: Context,
        reason: String,
    ) {
        prefs(context)
            .edit()
            .putBoolean(KEY_PENDING, true)
            .putString(KEY_LAST_SKIPPED_REASON, reason)
            .apply()
        Log.i(LogTags.TIS, "boot EPG 同期を延期しました reason=$reason")
    }

    // Editor chain の末尾で apply() を呼ぶ。
    @Suppress("AndroidLintCommitPrefEdits")
    fun markBootEpgSyncRequested(
        context: Context,
        reason: String,
    ) {
        prefs(context)
            .edit()
            .putBoolean(KEY_PENDING, true)
            .putString(KEY_BOOT_REASON, reason)
            .apply()
    }

    fun markTunerUnavailable(context: Context) {
        markSkipped(context, "TUNER_UNAVAILABLE")
    }

    fun pendingState(context: Context): DirectBootPendingState {
        val prefs = prefs(context)
        return DirectBootPendingState(
            pending = prefs.getBoolean(KEY_PENDING, false),
            lastLockedBootReceivedAt = prefs.getLong(KEY_LAST_LOCKED_BOOT_RECEIVED_AT, 0L),
            bootReason = prefs.getString(KEY_BOOT_REASON, "").orEmpty(),
            lastSkippedReason = prefs.getString(KEY_LAST_SKIPPED_REASON, "").orEmpty(),
        )
    }

    // 同じ式で apply() を呼び、診断理由を確定する。
    @Suppress("AndroidLintCommitPrefEdits")
    internal fun markSkipped(
        context: Context,
        reason: String,
    ) {
        prefs(context).edit().putString(KEY_LAST_SKIPPED_REASON, reason).apply()
        Log.w(LogTags.TIS, "boot EPG 同期 drain を延期します reason=$reason")
    }

    // 境界呼出しの失敗を漏らさず扱い、既存の診断・解放・失敗伝播へ渡す。
    @Suppress("TooGenericExceptionCaught")
    private fun isTvProviderReady(context: Context): Boolean {
        return try {
            val cursor =
                context.contentResolver.query(
                    TvContract.Channels.CONTENT_URI,
                    arrayOf(TvContract.Channels._ID),
                    null,
                    null,
                    null,
                ) ?: return false
            cursor.close()
            true
        } catch (e: SecurityException) {
            Log.w(LogTags.TIS, "TvProvider readiness query failed", e)
            false
        } catch (e: IllegalStateException) {
            Log.w(LogTags.TIS, "TvProvider readiness query failed", e)
            false
        } catch (e: SQLiteException) {
            Log.w(LogTags.TIS, "TvProvider readiness query failed", e)
            false
        } catch (e: RuntimeException) {
            Log.w(LogTags.TIS, "TvProvider readiness query failed", e)
            false
        }
    }

    private fun prefs(context: Context) =
        context
            .createDeviceProtectedStorageContext()
            .getSharedPreferences(PREFS, Context.MODE_PRIVATE)
}
