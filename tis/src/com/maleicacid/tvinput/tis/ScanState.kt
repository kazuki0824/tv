package com.maleicacid.tvinput.tis

enum class ScanPurpose {
    SETUP_SCAN,
    BOOT_EPG_SYNC,
    PERIODIC_EPG_REFRESH,
    BACKGROUND_MAINTENANCE,
}

data class SetupScanProgress(
    val completed: Int,
    val total: Int,
    // 結果の反映中と途中失敗による新規登録の取り消し中には選局対象がない。
    val candidate: ScanCandidate?,
    // 全件走査後でも初期可視化が失敗すると新規登録の取り消しに移る。
    val rollingBack: Boolean = false,
)

sealed class ScanState {
    // 待機へ戻っても、前回の待機中に押した開始操作を引き継がない。
    data class Idle(
        val generation: Int? = null,
    ) : ScanState()

    data class Running(
        val startedAtMillis: Long,
        val generation: Int,
        val purpose: ScanPurpose,
        val progress: SetupScanProgress? = null,
    ) : ScanState()

    data class Completed(
        val result: ChannelScanController.ScanResult,
        val generation: Int,
        val purpose: ScanPurpose,
    ) : ScanState() {
        internal fun publishedSetupFor(expectedGeneration: Int): Boolean =
            purpose == ScanPurpose.SETUP_SCAN && generation == expectedGeneration && result.published > 0
    }

    data class Failed(
        val message: String,
        val generation: Int,
        val purpose: ScanPurpose,
        val publicationFailures: List<TvProviderWriter.Diagnostic> = emptyList(),
        val finalizationDiagnostics: List<String> = emptyList(),
    ) : ScanState()

    data class Cancelled(
        val generation: Int,
        val purpose: ScanPurpose,
    ) : ScanState()
}

// 画面と実行中のタスクがこの要求だけを共有する。後続の走査からは参照しない。
internal class SetupScanRequest(
    private val generation: Int,
) {
    @Volatile var published = false
        private set

    fun record(completion: ScanState.Completed) {
        if (completion.publishedSetupFor(generation)) published = true
    }
}
