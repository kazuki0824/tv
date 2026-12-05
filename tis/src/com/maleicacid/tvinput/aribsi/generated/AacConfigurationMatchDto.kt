package com.maleicacid.tvinput.aribsi.generated


sealed class AacConfigurationMatchDto {

    object Unknown : AacConfigurationMatchDto()

    object Mismatch : AacConfigurationMatchDto()

    object Match : AacConfigurationMatchDto()

    object Corrupt : AacConfigurationMatchDto()
}
