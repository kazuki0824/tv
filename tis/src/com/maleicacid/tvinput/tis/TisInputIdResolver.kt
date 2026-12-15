package com.maleicacid.tvinput.tis

import android.content.ComponentName
import android.content.Context
import android.media.tv.TvInputManager
import android.util.Log
import com.maleicacid.tvinput.common.LogTags

/**
 * 自TISの TvInputInfo.id を framework 登録情報から解決する。
 *
 * r51 では setup / boot / unlock drain のいずれも、固定文字列や package 名だけを
 * inputId として扱わず、TvInputManager が公開した実際の inputId を使う。
 */
object TisInputIdResolver {
    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    // TvInputManagerはBinderの失敗をRuntimeExceptionで呼出元へ返す。
    @Suppress("ReturnCount", "TooGenericExceptionCaught")
    fun resolveOwnInputId(context: Context): String? {
        val ownComponent = ComponentName(context, MaleicacidTvInputService::class.java)
        val inputs =
            try {
                // Android 15ではサービスの初回取得時もコンストラクターが入力一覧を照会する。
                val manager = context.getSystemService(TvInputManager::class.java)
                if (manager == null) {
                    Log.w(LogTags.TIS, "TvInputManager が取得できないため自TIS inputIdを解決できません")
                    return null
                }
                manager.tvInputList
            } catch (error: RuntimeException) {
                Log.w(LogTags.TIS, "TV入力一覧を取得できません", error)
                return null
            }
        val matches =
            inputs.filter { info ->
                isOwnInputInfo(
                    infoId = info.id,
                    servicePackageName = info.serviceInfo.packageName,
                    serviceName = info.serviceInfo.name,
                    ownPackageName = ownComponent.packageName,
                    ownClassName = ownComponent.className,
                )
            }
        if (matches.size != 1) {
            Log.w(LogTags.TIS, "自TIS inputId が一意に解決できません matches=${matches.map { it.id }}")
            return null
        }
        return matches.single().id
    }

    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("ReturnCount")
    fun isOwnInputId(
        context: Context,
        candidate: String?,
    ): Boolean {
        val id = candidate?.takeIf { it.isNotBlank() } ?: return false
        return resolveOwnInputId(context) == id
    }

    fun isOwnInputInfo(
        infoId: String?,
        servicePackageName: String?,
        serviceName: String?,
        ownPackageName: String,
        ownClassName: String,
    ): Boolean =
        !infoId.isNullOrBlank() &&
            servicePackageName == ownPackageName &&
            serviceName == ownClassName
}
