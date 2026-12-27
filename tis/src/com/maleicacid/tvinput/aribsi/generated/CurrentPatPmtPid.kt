package com.maleicacid.tvinput.aribsi.generated


sealed class CurrentPatPmtPid {

    object IgnoredOlderVersion : CurrentPatPmtPid()

    object IgnoredNonConformingPat : CurrentPatPmtPid()

    data class Current(
        val pid: Int?
    ) : CurrentPatPmtPid()
}
