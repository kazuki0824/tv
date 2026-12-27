package com.maleicacid.tvinput.aribsi.generated


data class EitInstanceDto(
    val pid: Int,
    val originalNetworkId: Int,
    val transportStreamId: Int,
    val serviceId: Int,
    val tableId: Int,
    val version: Int,
    val acquisitionSequence: Long,
    val versionSequence: Long,
    val currentNextIndicator: Boolean,
    val lastSectionNumber: Int,
    val receivedSections: List<Int>,
    val missingSections: List<Int>,
    val safeSections: List<Int>,
    val complete: Boolean,
    val inconsistent: Boolean
)
