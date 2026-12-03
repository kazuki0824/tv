package com.maleicacid.tvinput.aribsi.generated


data class AacConfigurationProbeDto(
    val status: AacProbeStatusDto,
    val reason: String?,
    val configuration: AacAdtsConfigurationDto?,
    val disproved: Boolean,
    val unsupportedFrame: Boolean
)
