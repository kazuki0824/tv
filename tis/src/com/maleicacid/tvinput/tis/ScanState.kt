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
    // 全物理チャンネルの走査が済み、結果を反映している間は選局対象がない。
    val candidate: ScanCandidate?,
)

sealed class ScanState {
    object Idle : ScanState()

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
        internal fun publishedSetupFor(expectedGeneration: Int?): Boolean =
            purpose == ScanPurpose.SETUP_SCAN && generation == expectedGeneration && result.published > 0
    }

    data class Failed(
        val message: String,
        val generation: Int,
        val purpose: ScanPurpose,
    ) : ScanState()

    data class Cancelled(
        val generation: Int,
        val purpose: ScanPurpose,
    ) : ScanState()
}
