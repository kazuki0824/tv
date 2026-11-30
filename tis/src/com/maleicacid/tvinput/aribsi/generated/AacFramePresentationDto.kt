package com.maleicacid.tvinput.aribsi.generated


data class AacFramePresentationDto(
    val status: AacProbeStatusDto,
    val reason: String?,
    val configuration: AdtsConfigurationDto?,
    val dualMono: Boolean?,
    val frontPair: AacFrontPairDto?,
    val elementOrder: Int?,
    val hasProgramConfig: Boolean,
    val fixedAdtsConfiguration: Boolean
)
