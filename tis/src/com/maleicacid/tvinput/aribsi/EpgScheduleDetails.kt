package com.maleicacid.tvinput.aribsi

import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.common.TsPid
import java.util.concurrent.TimeUnit

/** 確定した番組行に、同じ放送回の拡張scheduleと掲載終了の情報を反映する。 */
internal object EpgScheduleDetails {
    fun merge(
        basics: List<AribEvent>,
        selected: List<AribEvent>,
        instances: List<EitInstanceState>,
    ): List<AribEvent> {
        val occurrences = selected.groupBy { Triple(it.serviceKey, it.eventId, it.startTimeMillis) }
        val completeSchedules =
            instances
                .filter { EpgSectionPolicy.isExtendedSchedule(it.tableId) && it.isCompleteAndSafe() }
                .associateBy { Triple(it.serviceKey, it.tableId, it.pid) }
        val detailTableDays =
            selected
                .filter { EpgSectionPolicy.isExtendedSchedule(it.source.tableId) }
                .groupBy({ Triple(it.serviceKey, it.source.tableId, it.source.pid) }, ::scheduleFirstDay)
                .mapValues { (_, days) -> days.toSet() }
        return basics.map { basic ->
            val sameOccurrence = occurrences[Triple(basic.serviceKey, basic.eventId, basic.startTimeMillis)].orEmpty()
            val timedBasics = sameOccurrence.filter(::isTimedBasicSchedule)
            val absent = absentScheduleDetails(sameOccurrence, timedBasics, completeSchedules, detailTableDays)
            val observations =
                sameOccurrence
                    .filter {
                        EpgSectionPolicy.isExtendedSchedule(it.source.tableId) ||
                            it.descriptors.extendedTexts.isNotEmpty() ||
                            it.descriptors.extendedItems.isNotEmpty()
                    }.associate { event ->
                        val source = event.source
                        val table = completeSchedules[Triple(basic.serviceKey, source.tableId, source.pid)]
                        val tableComplete = table?.version == source.version
                        source to event.descriptors.scheduleDetailObservation(tableComplete = tableComplete)
                    }
            basic.copy(observedScheduleDetails = absent + observations)
        }
    }

    @Suppress("MagicNumber")
    private fun isTimedBasicSchedule(event: AribEvent): Boolean =
        event.timingState == EitTimingState.DEFINED &&
            (event.source.tableId in 0x50..0x57 || event.source.tableId in 0x60..0x67)

    // 取得済み番組から掲載初日を照合できる完全表だけで欠落を通知する。
    @Suppress("MagicNumber", "DestructuringDeclaration")
    private fun absentScheduleDetails(
        sameOccurrence: List<AribEvent>,
        timedBasics: List<AribEvent>,
        completeSchedules: Map<Triple<ServiceKey, Int, TsPid>, EitInstanceState>,
        detailTableDays: Map<Triple<ServiceKey, Int, TsPid>, Set<Long?>>,
    ): Map<AribProgramSource, AribScheduleDetailObservation> {
        val observed = sameOccurrence.mapTo(hashSetOf()) { it.source.pid to it.source.tableId }
        return timedBasics
            .mapNotNull { event ->
                val source = event.source
                val detailTableId = source.tableId + 8
                if (source.pid to detailTableId in observed) return@mapNotNull null
                val key = Triple(event.serviceKey, detailTableId, source.pid)
                val detail = completeSchedules[key] ?: return@mapNotNull null
                val firstDay = scheduleFirstDay(event) ?: return@mapNotNull null
                val days = detailTableDays[key]
                if (days != setOf(firstDay)) return@mapNotNull null
                source.copy(tableId = detail.tableId, version = detail.version) to
                    AribScheduleDetailObservation(complete = true, tableComplete = true)
            }.toMap()
    }

    // TR-B15 表13-9。JSTの開始日と4日表内の64-sectionごとの日欄から表の掲載初日を求める。
    @Suppress("MagicNumber")
    private fun scheduleFirstDay(event: AribEvent): Long? =
        if (event.timingState == EitTimingState.DEFINED) {
            Math.floorDiv(event.startTimeMillis + TimeUnit.HOURS.toMillis(9), TimeUnit.DAYS.toMillis(1)) -
                event.source.sectionNumber / 64
        } else {
            null
        }
}

internal fun AribEventDescriptors.scheduleDetailObservation(tableComplete: Boolean = false) =
    AribScheduleDetailObservation(
        complete = diagnostics.truncatedDescriptorLoop == null,
        extendedTexts = extendedTexts,
        extendedItems = extendedItems,
        tableComplete = tableComplete,
        incompleteLanguages = incompleteExtendedLanguages,
        languageCoverageIncomplete = !extendedLanguagesComplete,
    )
