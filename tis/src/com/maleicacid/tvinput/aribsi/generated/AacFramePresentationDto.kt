package com.maleicacid.tvinput.aribsi.generated


data class AacFramePresentationDto(
    val status: AacProbeStatusDto,
    val configuration: AdtsConfigurationDto?,
    val dualMono: Boolean?,
    val frontPair: AacFrontPairDto?,
    val elementOrder: Int?,
    val hasProgramConfig: Boolean,
    val fixedAdtsConfiguration: Boolean,
    val verifiedProgramConfig: Boolean,
    val inBandConfiguration: AacAdtsConfigurationDto?
)
