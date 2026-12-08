package com.maleicacid.tvinput.aribsi

import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.common.TsPid

/** 番組公開に使う表とsectionの選択。SI解析器の受理範囲は変更しない。 */
internal object EpgSectionPolicy {
    // TR-B14 第4分冊 表13-4。拡張可能な組合せでは、宣言した最後の種が基本送出種。
    @Suppress("MagicNumber")
    fun terrestrialPids(flags: Int): List<TsPid> =
        buildList {
            if (flags and 4 != 0) add(TsPid.EIT)
            if (flags and 2 != 0) add(TsPid.M_EIT)
            if (flags and 1 != 0) add(TsPid.L_EIT)
        }

    fun basicTerrestrialPid(flags: Int?): TsPid? = flags?.let(::terrestrialPids)?.lastOrNull()

    @Suppress("MagicNumber")
    fun presentSource(
        instances: List<EitInstanceState>,
        key: ServiceKey,
        basicPid: TsPid?,
        declaredPids: List<TsPid>? = null,
    ): EitInstanceState? =
        instances
            .filter {
                it.serviceKey == key && it.tableId == 0x4e && it.currentNextIndicator && !it.inconsistent &&
                    (declaredPids == null || it.pid in declaredPids) &&
                    0 in it.receivedSections && 0 in it.safeSections && 0 !in it.missingSections
            }.minWithOrNull(compareBy<EitInstanceState> { it.pid != basicPid }.thenBy { it.pid })

    // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
    @Suppress("MagicNumber")
    fun accepts(
        profile: Int,
        tableId: Int,
        sectionNumber: Int,
    ): Boolean = (tableId in 0x4e..0x4f && (profile == 0 || sectionNumber in 0..1)) || isSchedule(tableId)

    @Suppress("MagicNumber")
    fun isSchedule(tableId: Int): Boolean = tableId in 0x50..0x6f

    @Suppress("MagicNumber")
    fun isOtherTransport(tableId: Int): Boolean = tableId == PF_OTHER || tableId in 0x60..0x6f

    const val PF_OTHER = 0x4f

    @Suppress("MagicNumber")
    fun isExtendedSchedule(tableId: Int): Boolean = tableId in 0x58..0x5f || tableId in 0x68..0x6f

    @Suppress("MagicNumber")
    fun coversOtherTransport(instances: List<EitInstanceState>): Boolean {
        val safe = instances.filter(::isCompleteAndSafe)
        return safe.any { it.tableId == PF_OTHER } && safe.any { it.tableId == 0x60 }
    }

    fun isCompleteAndSafe(instance: EitInstanceState): Boolean =
        instance.currentNextIndicator && instance.complete && !instance.inconsistent &&
            instance.safeSections.containsAll(instance.receivedSections)

    @Suppress("MagicNumber")
    fun hasCompleteActualPf(
        profile: Int,
        instances: List<EitInstanceState>,
        key: ServiceKey,
        eitLayerFlags: Int?,
    ): Boolean {
        val expected =
            when (profile) {
                SiDiscoveryProfile.ISDB_T -> terrestrialPids(eitLayerFlags ?: 0)
                else -> listOf(TsPid.EIT)
            }
        val current =
            instances.filter {
                it.serviceKey == key && it.tableId == 0x4e && it.currentNextIndicator && it.pid in expected
            }
        return expected.isNotEmpty() && expected.all { pid -> current.any { it.pid == pid } } &&
            current.all { isComplete(profile, it) }
    }

    // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
    @Suppress("MagicNumber")
    fun isComplete(
        profile: Int,
        instance: EitInstanceState,
    ): Boolean {
        val last = instance.lastSectionNumber
        val requiredLast = if (profile == SiDiscoveryProfile.ISDB_T) last else minOf(1, last)
        return instance.tableId == 0x4e && instance.currentNextIndicator && !instance.inconsistent &&
            (0..requiredLast).all { it in instance.receivedSections && it in instance.safeSections }
    }
}
