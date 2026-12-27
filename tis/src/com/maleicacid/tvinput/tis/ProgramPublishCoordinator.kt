package com.maleicacid.tvinput.tis

import com.maleicacid.tvinput.aribsi.ProviderDataBridge
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.db.ProgramRecord

// 同じ状態・境界を扱う操作群を一つの所有者に保つ。

/**
 * TvProvider Programs への反映を公開modeごとに制御する。
 * ライブ更新では既存channelだけを対象にし、同一内容の連続EITは過剰upsertしない。
 */
@Suppress("TooManyFunctions")
class ProgramPublishCoordinator(
    private val tvProviderWriter: TvProviderWriter,
    private val nowMillis: () -> Long = System::currentTimeMillis,
) {
    data class EpgUpdateWindow(
        val serviceKey: ServiceKey,
        val windowStartMs: Long,
        val windowEndMs: Long,
        val validProgramKeys: Set<String>,
        val deletionAuthoritative: Boolean = false,
    ) {
        internal fun authorizesProgram(
            key: String,
            start: Long,
            end: Long,
        ): Boolean = deletionAuthoritative && key in validProgramKeys && start < windowEndMs && end > windowStartMs

        constructor(window: com.maleicacid.tvinput.aribsi.AribEpgUpdateWindow) : this(
            window.serviceKey,
            window.windowStartMillis,
            window.windowEndMillis,
            window.validProgramStableIdentities.toSet(),
            window.deletionAuthoritative,
        )
    }

    data class ProgramPublishResult(
        val inserted: Int,
        val updated: Int,
        val deleted: Int = 0,
        val skippedUnchanged: Int = 0,
        val skippedNoChannel: Int = 0,
        val failures: List<TvProviderWriter.Diagnostic> = emptyList(),
        val eligibleTargetCount: Int = 0,
        val committedServiceCount: Int = 0,
        val committedServiceKeys: Set<ServiceKey> = emptySet(),
        val committedActualPfServiceKeys: Set<ServiceKey> = emptySet(),
        val committedActualScheduleServiceKeys: Set<ServiceKey> = emptySet(),
        val committedDeletionWindows: Set<EpgUpdateWindow> = emptySet(),
    ) {
        val changed: Int get() = inserted + updated + deleted
        val hasCommittedTarget: Boolean
            get() = eligibleTargetCount > 0 && committedServiceCount > 0 && failures.isEmpty()
    }

    private data class DirtyWindowKey(
        val serviceKey: ServiceKey,
        val windowStartMs: Long,
        val windowEndMs: Long,
    )

    private data class DirtyWindow(
        val notBeforeMs: Long,
        val failureClass: String,
    )

    object FailureClass {
        const val REQUIRED_QUERY_FAILED = "REQUIRED_QUERY_FAILED"
        const val PROGRAM_INSERT_FAILED = "PROGRAM_INSERT_FAILED"
        const val PROGRAM_UPDATE_FAILED = "PROGRAM_UPDATE_FAILED"
        const val OBSOLETE_DELETE_FAILED = "OBSOLETE_DELETE_FAILED"
        const val PROGRAM_PREPARATION_FAILED = "PROGRAM_PREPARATION_FAILED"
        const val PROVIDER_UNAVAILABLE = "PROVIDER_UNAVAILABLE"
    }

    private data class LivePublication(
        val channelIds: Map<ServiceKey, Long>,
        val satelliteServices: Set<ServiceKey>,
        val programs: List<ProgramRecord>,
        val windows: List<EpgUpdateWindow>,
        val verifiedEmptyServiceKeys: Set<ServiceKey>,
        val pfNotBroadcast: Set<ServiceKey>,
        val videoOnly: Boolean,
    )

    private var lastLivePublication: Pair<LivePublication, Set<EpgUpdateWindow>>? = null
    private val dirtyWindows = linkedMapOf<DirtyWindowKey, DirtyWindow>()

    fun reset() {
        invalidateProviderState()
        dirtyWindows.clear()
    }

    // Provider変更は前回のライブ公開入力を失効させ、失敗済み区間の再試行義務は残す。
    fun invalidateProviderState() {
        lastLivePublication = null
    }

    fun publish(
        mode: ChannelScanController.PublishMode,
        allPrograms: List<ProgramRecord>,
        allowedServiceKeys: Set<ServiceKey>?,
    ): ProgramPublishResult =
        publishWithUpdates(
            mode = mode,
            allPrograms = allPrograms,
            updateWindows = windowsFromPrograms(allPrograms),
            allowedServiceKeys = allowedServiceKeys,
        )

    // 同じ入力に対する分岐・項目写像を保持し、処理分割による状態の受け渡しを増やさない。
    // 同じ入力と資源寿命を扱う手順を一続きに確認できる形に保つ。
    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    // 正常空の根拠と現SDTの非送出は、同じ公開に対する別の受信事実として受け取る。
    @Suppress("CyclomaticComplexMethod", "LongMethod", "LongParameterList", "MaxLineLength", "ReturnCount")
    fun publishWithUpdates(
        mode: ChannelScanController.PublishMode,
        allPrograms: List<ProgramRecord>,
        updateWindows: List<EpgUpdateWindow>,
        allowedServiceKeys: Set<ServiceKey>?,
        verifiedEmptyServiceKeys: Set<ServiceKey> = emptySet(),
        pfNotBroadcast: Set<ServiceKey> = emptySet(),
        videoOnly: Boolean = false,
    ): ProgramPublishResult {
        if (mode == ChannelScanController.PublishMode.DIAGNOSTIC_ONLY) {
            return ProgramPublishResult(0, 0, skippedUnchanged = allPrograms.size)
        }
        // 再試行区間は公開入口入力の一部である。
        // これを確認する前に早期returnしてはならない。
        // provider失敗後の再検証要求を通常公開の省略で失うことを防ぐ。
        val retryServiceKeys = dirtyWindows.keys.map { it.serviceKey }
        val allServiceKeys =
            (
                allPrograms.map { it.serviceKey } + updateWindows.map { it.serviceKey } + retryServiceKeys +
                    verifiedEmptyServiceKeys
            ).toSet()
        val noPublicationWork =
            allPrograms.isEmpty() && updateWindows.isEmpty() && dirtyWindows.isEmpty() && verifiedEmptyServiceKeys.isEmpty()
        if (noPublicationWork) {
            return ProgramPublishResult(0, 0, skippedUnchanged = 0)
        }
        val live = mode == ChannelScanController.PublishMode.LIVE_TUNE_REFRESH
        val indexedChannels =
            if (mode == ChannelScanController.PublishMode.SETUP_SCAN) {
                null
            } else {
                when (val result = tvProviderWriter.existingProgramChannels(allServiceKeys, allPrograms)) {
                    is TvProviderWriter.ExistingProgramChannelsResult.Success -> {
                        result
                    }

                    is TvProviderWriter.ExistingProgramChannelsResult.Failure -> {
                        enqueueRetryWindows(updateWindows, failureClass = FailureClass.REQUIRED_QUERY_FAILED)
                        return ProgramPublishResult(0, 0, failures = result.diagnostics)
                    }
                }
            }
        val allowed = filterServiceKeysForMode(mode, allServiceKeys, indexedChannels?.channelIds.orEmpty().keys, allowedServiceKeys)
        val verifiedEmptyForAllowed = verifiedEmptyServiceKeys.intersect(allowed)
        val pfNotBroadcastForAllowed = pfNotBroadcast.intersect(allowed)
        val retryForAllowed = revalidateRetryWindows(allowed, updateWindows)
        val programs =
            allPrograms
                .filter { it.serviceKey in allowed }
        val windows =
            (updateWindows + retryForAllowed)
                .distinctBy {
                    DirtyWindowKey(it.serviceKey, it.windowStartMs, it.windowEndMs)
                }.filter { it.serviceKey in allowed && it.windowEndMs > it.windowStartMs }
        if (programs.isEmpty() && windows.isEmpty() &&
            verifiedEmptyForAllowed.isEmpty()
        ) {
            return ProgramPublishResult(0, 0, skippedNoChannel = allServiceKeys.size)
        }
        val authoritativeWindows = windows.filter { it.deletionAuthoritative }
        val eligibleTargetCount = programs.size + authoritativeWindows.size + verifiedEmptyForAllowed.size
        val eligibleTargetServiceKeys =
            (
                programs.map { it.serviceKey } + authoritativeWindows.map { it.serviceKey } +
                    verifiedEmptyForAllowed
            ).toSet()

        val livePublication =
            if (live) {
                LivePublication(
                    indexedChannels?.channelIds.orEmpty().filterKeys { it in allowed },
                    indexedChannels?.satelliteServices.orEmpty().intersect(allowed),
                    programs,
                    windows,
                    verifiedEmptyForAllowed,
                    pfNotBroadcastForAllowed,
                    videoOnly,
                )
            } else {
                null
            }
        val last = lastLivePublication
        if (last != null && dirtyWindows.isEmpty() && livePublication == last.first) {
            return ProgramPublishResult(
                0,
                0,
                skippedUnchanged = allServiceKeys.size,
                committedDeletionWindows = last.second,
            )
        }
        val publication =
            runCatching {
                tvProviderWriter.prepareProgramPublication(
                    programs,
                    windows,
                    verifiedEmptyForAllowed,
                    indexedChannels,
                    pfNotBroadcastForAllowed,
                )
            }.getOrElse { error ->
                enqueueRetryWindows(windows, failureClass = FailureClass.PROGRAM_PREPARATION_FAILED)
                return ProgramPublishResult(
                    0,
                    0,
                    failures = listOf(TvProviderWriter.Diagnostic(null, "program-prepare", error.message.orEmpty())),
                )
            }
        val result = tvProviderWriter.upsertPreparedPrograms(publication, videoOnly)
        val failedServiceKeys = result.failures.mapNotNull { it.serviceKey }.toSet()
        val failedWindows =
            if (result.failures.any { it.serviceKey == null }) {
                windows
            } else {
                windows.filter { it.serviceKey in failedServiceKeys }
            }
        // 通常upsertの成功だけでは、旧要求の廃止行削除が完了したとはいえない。
        val committedActualPfServiceKeys =
            if (result.failures.any { it.serviceKey == null }) {
                emptySet()
            } else {
                result.succeededActualPfServiceKeys.intersect(eligibleTargetServiceKeys) - failedServiceKeys
            }
        val succeededWindows = result.committedDeletionWindows
        val committedEligibleServiceKeys =
            if (result.failures.any { it.serviceKey == null }) {
                emptySet()
            } else {
                result.succeededServiceKeys.filterTo(linkedSetOf()) {
                    it in eligibleTargetServiceKeys && it !in failedServiceKeys
                }
            }
        val committedActualScheduleServiceKeys =
            if (result.failures.any { it.serviceKey == null }) {
                emptySet()
            } else {
                result.storedActualScheduleServiceKeys.intersect(eligibleTargetServiceKeys) - failedServiceKeys
            }
        val committedTargets = committedEligibleServiceKeys + committedActualPfServiceKeys + committedActualScheduleServiceKeys
        removeRetryWindows(succeededWindows)
        // 優先度によるLIVEの保存省略も正常評価とする。起動時取得の完了は実際に確定した対象だけを数える。
        if (livePublication != null) {
            lastLivePublication = (livePublication to succeededWindows).takeIf { result.failures.isEmpty() }
        }
        if (result.failures.isNotEmpty()) enqueueFailedWindows(failedWindows - succeededWindows, result.failures)
        return ProgramPublishResult(
            inserted = result.inserted,
            updated = result.updated,
            deleted = result.deleted,
            skippedUnchanged = result.skippedUnchanged,
            failures = result.failures,
            eligibleTargetCount = eligibleTargetCount,
            committedServiceCount = committedTargets.size,
            committedServiceKeys = committedEligibleServiceKeys,
            committedActualPfServiceKeys = committedActualPfServiceKeys,
            committedActualScheduleServiceKeys = committedActualScheduleServiceKeys,
            committedDeletionWindows = result.committedDeletionWindows,
        )
    }

    /** 旧要求区間の全体を現在のauthoritative区間が覆う場合だけ、現在のキーで再試行する。 */
    private fun revalidateRetryWindows(
        allowed: Set<ServiceKey>,
        currentWindows: List<EpgUpdateWindow>,
    ): List<EpgUpdateWindow> {
        val now = nowMillis()
        return dirtyWindows.mapNotNull { (key, request) ->
            if (key.serviceKey !in allowed || request.notBeforeMs > now) return@mapNotNull null
            val current =
                currentWindows.firstOrNull { window ->
                    window.deletionAuthoritative && window.serviceKey == key.serviceKey &&
                        window.windowStartMs <= key.windowStartMs && window.windowEndMs >= key.windowEndMs
                } ?: return@mapNotNull null
            EpgUpdateWindow(key.serviceKey, key.windowStartMs, key.windowEndMs, current.validProgramKeys, true)
        }
    }

    private fun removeRetryWindows(windows: Iterable<EpgUpdateWindow>) {
        windows.forEach { window ->
            dirtyWindows.remove(DirtyWindowKey(window.serviceKey, window.windowStartMs, window.windowEndMs))
        }
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    private fun enqueueFailedWindows(
        windows: List<EpgUpdateWindow>,
        failures: List<TvProviderWriter.Diagnostic>,
    ) {
        val byService = failures.groupBy { it.serviceKey }
        windows.forEach { window ->
            val serviceFailures = byService[window.serviceKey].orEmpty() + byService[null].orEmpty()
            val failureClass =
                serviceFailures.firstOrNull()?.operation?.let(::failureClassForOperation) ?: FailureClass.PROVIDER_UNAVAILABLE
            enqueueRetryWindows(listOf(window), failureClass = failureClass)
        }
    }

    private fun failureClassForOperation(operation: String): String =
        when (operation) {
            "program-insert" -> FailureClass.PROGRAM_INSERT_FAILED
            "program-update" -> FailureClass.PROGRAM_UPDATE_FAILED
            "program-delete-obsolete" -> FailureClass.OBSOLETE_DELETE_FAILED
            "program-channel-query", "program-index-query", "channel-query" -> FailureClass.REQUIRED_QUERY_FAILED
            "program-prepare" -> FailureClass.PROGRAM_PREPARATION_FAILED
            else -> FailureClass.PROVIDER_UNAVAILABLE
        }

    private fun enqueueRetryWindows(
        windows: List<EpgUpdateWindow>,
        failureClass: String = FailureClass.PROVIDER_UNAVAILABLE,
    ) {
        val now = nowMillis()
        windows
            .sortedWith(
                compareBy<EpgUpdateWindow> {
                    it.serviceKey.originalNetworkId
                }.thenBy {
                    it.serviceKey.transportStreamId
                }.thenBy { it.serviceKey.serviceId }
                    .thenBy { it.windowStartMs }
                    .thenBy { it.windowEndMs },
            ).forEach { window ->
                if (!window.deletionAuthoritative && failureClass == FailureClass.OBSOLETE_DELETE_FAILED) return@forEach
                val key = DirtyWindowKey(window.serviceKey, window.windowStartMs, window.windowEndMs)
                dirtyWindows.remove(key)
                dirtyWindows[key] =
                    DirtyWindow(
                        notBeforeMs = now + RETRY_COOLDOWN_MS,
                        failureClass = failureClass,
                    )
                trimDirtyWindows()
            }
    }

    private fun trimDirtyWindows() {
        while (dirtyWindows.size > MAX_DIRTY_WINDOWS) {
            val oldest = dirtyWindows.keys.firstOrNull() ?: return
            dirtyWindows.remove(oldest)
        }
    }

    private fun windowsFromPrograms(programs: List<ProgramRecord>): List<EpgUpdateWindow> =
        programs.groupBy { it.serviceKey }.map { (key, values) ->
            EpgUpdateWindow(
                serviceKey = key,
                windowStartMs = values.minOf { it.startTimeMillis },
                windowEndMs =
                    values
                        .mapNotNull { program ->
                            runCatching { Math.addExact(program.startTimeMillis, program.durationMillis) }.getOrNull()
                        }.maxOrNull() ?: values.maxOf { it.startTimeMillis },
                validProgramKeys = values.map { programIdentityForCoordinator(it) }.toSet(),
            )
        }

    companion object {
        private const val RETRY_COOLDOWN_MS: Long = 60_000L
        internal const val MAX_DIRTY_WINDOWS: Int = 512

        fun filterServiceKeysForMode(
            mode: ChannelScanController.PublishMode,
            allServiceKeys: Iterable<ServiceKey>,
            existingServiceKeys: Set<ServiceKey>,
            allowedServiceKeys: Set<ServiceKey>?,
        ): Set<ServiceKey> =
            when (mode) {
                ChannelScanController.PublishMode.SETUP_SCAN -> {
                    allServiceKeys.filter { allowedServiceKeys == null || it in allowedServiceKeys }.toSet()
                }

                ChannelScanController.PublishMode.LIVE_TUNE_REFRESH,
                ChannelScanController.PublishMode.BOOT_EPG_SYNC,
                ChannelScanController.PublishMode.BACKGROUND_CHANNEL_MAINTENANCE,
                -> {
                    allServiceKeys
                        .filter {
                            it in existingServiceKeys &&
                                (allowedServiceKeys == null || it in allowedServiceKeys)
                        }.toSet()
                }

                ChannelScanController.PublishMode.DIAGNOSTIC_ONLY -> {
                    emptySet()
                }
            }

        // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
        @Suppress("MaxLineLength")
        private fun programIdentityForCoordinator(program: ProgramRecord): String = ProviderDataBridge.buildProgramKey(program)
    }
}
