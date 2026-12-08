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
        val latestBasicCycles =
            selected
                .filter(::isTimedBasicSchedule)
                .groupingBy { it.serviceKey to scheduleFamily(it.source) }
                .fold(Long.MIN_VALUE) { latest, event -> maxOf(latest, scheduleCycleStart(event)) }
        return basics.map { basic ->
            val sameOccurrence = occurrences[Triple(basic.serviceKey, basic.eventId, basic.startTimeMillis)].orEmpty()
            val preferredBasics =
                sameOccurrence.filter {
                    isTimedBasicSchedule(it) &&
                        scheduleCycleStart(it) == latestBasicCycles[it.serviceKey to scheduleFamily(it.source)]
                }
            val absent = absentScheduleDetails(sameOccurrence, preferredBasics, completeSchedules, detailTableDays)
            val absentCycles =
                preferredBasics
                    .filter { basis -> absent.keys.any { matchesBasicTable(it, basis.source) } }
                    .associate { scheduleFamily(it.source) to scheduleCycleStart(it) }
            val candidates =
                detailCandidates(sameOccurrence, absentCycles)
                    .sortedWith(
                        compareBy<AribEvent> { EpgSectionPolicy.isExtendedSchedule(it.source.tableId) }
                            .thenBy {
                                if (EpgSectionPolicy.isExtendedSchedule(it.source.tableId)) {
                                    scheduleCycleStart(it)
                                } else {
                                    Long.MIN_VALUE
                                }
                            }.thenBy { matchesBasicSchedule(it, preferredBasics) },
                    ).asReversed()
            val merged =
                if (candidates.isEmpty() || candidates.singleOrNull() === basic) {
                    basic
                } else {
                    mergeExtendedLanguages(basic, candidates)
                }
            if (absent.isEmpty()) {
                merged
            } else {
                merged.copy(observedScheduleDetails = absent + merged.observedScheduleDetails)
            }
        }
    }

    private fun detailCandidates(
        events: List<AribEvent>,
        absentCycles: Map<Pair<TsPid, Int>, Long>,
    ): List<AribEvent> {
        // 同じ放送回の新しい表だけを使う。不完全な新版からは既存行の削除を確定しない。
        val latestCycles = absentCycles.toMutableMap()
        events
            .filter { EpgSectionPolicy.isExtendedSchedule(it.source.tableId) }
            .forEach { event ->
                latestCycles.merge(scheduleFamily(event.source), scheduleCycleStart(event), ::maxOf)
            }
        return events.filter {
            if (EpgSectionPolicy.isExtendedSchedule(it.source.tableId)) {
                scheduleCycleStart(it) == latestCycles[scheduleFamily(it.source)]
            } else {
                it.descriptors.extendedItems.isNotEmpty() || it.descriptors.extendedTexts.isNotEmpty()
            }
        }
    }

    @Suppress("MagicNumber")
    private fun scheduleFamily(source: AribProgramSource): Pair<TsPid, Int> = source.pid to (source.tableId shr 4)

    @Suppress("MagicNumber")
    private fun isTimedBasicSchedule(event: AribEvent): Boolean =
        event.timingState == EitTimingState.DEFINED &&
            (event.source.tableId in 0x50..0x57 || event.source.tableId in 0x60..0x67)

    @Suppress("MagicNumber")
    private fun matchesBasicTable(
        detail: AribProgramSource,
        basic: AribProgramSource,
    ): Boolean = detail.pid == basic.pid && detail.tableId == basic.tableId + 8

    private fun matchesBasicSchedule(
        event: AribEvent,
        basics: List<AribEvent>,
    ): Boolean =
        basics.any {
            matchesBasicTable(event.source, it.source) && scheduleFirstDay(it) == scheduleFirstDay(event)
        }

    // 表の掲載初日が一致したとき、または空表が保存済み詳細と同じ掲載日欄を表すときに欠落を通知する。
    @Suppress("MagicNumber", "DestructuringDeclaration")
    private fun absentScheduleDetails(
        sameOccurrence: List<AribEvent>,
        preferredBasics: List<AribEvent>,
        completeSchedules: Map<Triple<ServiceKey, Int, TsPid>, EitInstanceState>,
        detailTableDays: Map<Triple<ServiceKey, Int, TsPid>, Set<Long?>>,
    ): Map<AribProgramSource, AribScheduleDetailObservation> {
        val observed = sameOccurrence.mapTo(hashSetOf()) { it.source.pid to it.source.tableId }
        return preferredBasics
            .mapNotNull { event ->
                val source = event.source
                val detailTableId = source.tableId + 8
                if (source.pid to detailTableId in observed) return@mapNotNull null
                val key = Triple(event.serviceKey, detailTableId, source.pid)
                val detail = completeSchedules[key] ?: return@mapNotNull null
                val firstDay = scheduleFirstDay(event) ?: return@mapNotNull null
                val days = detailTableDays[key]
                if (days != null && days != setOf(firstDay)) return@mapNotNull null
                source.copy(tableId = detail.tableId, version = detail.version) to
                    AribScheduleDetailObservation(emptySet(), complete = true, requiresSameSectionDay = days == null)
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

    @Suppress("MagicNumber")
    private fun scheduleCycleStart(event: AribEvent): Long =
        scheduleFirstDay(event)?.minus((event.source.tableId and 7) * 4) ?: Long.MIN_VALUE

    // AribEventの多数の位置引数を飛ばす分解代入を避け、送出元と記述子を名前で参照する。
    @Suppress("DestructuringDeclaration")
    private fun mergeExtendedLanguages(
        basic: AribEvent,
        candidates: List<AribEvent>,
    ): AribEvent {
        val texts = mutableListOf<AribExtendedEventText>()
        val items = mutableListOf<AribExtendedItem>()
        val seenLanguages = mutableSetOf<String>()
        val incompleteScheduleLanguages = mutableSetOf<String>()
        val observedScheduleDetails = linkedMapOf<AribProgramSource, AribScheduleDetailObservation>()
        for (candidate in candidates) {
            val (_, candidateTexts, candidateItems) = candidate.descriptors
            // 同じ言語の本文と項目は同じ記述子群から採り、別言語は残す。
            val schedule = EpgSectionPolicy.isExtendedSchedule(candidate.source.tableId)
            val excluded = if (schedule) seenLanguages + incompleteScheduleLanguages else seenLanguages
            val selectedTexts = candidateTexts.filterNot { it.languageCode in excluded }
            val selectedItems = candidateItems.filterNot { it.languageCode in excluded }
            texts += selectedTexts
            items += selectedItems
            val languages = selectedTexts.map { it.languageCode }.toMutableSet()
            selectedItems.mapTo(languages) { it.languageCode }
            seenLanguages += languages
            if (schedule) {
                val observation = candidate.descriptors.scheduleDetailObservation(languages)
                val unselectedLanguages =
                    excluded.filterTo(mutableSetOf()) { language ->
                        candidateTexts.any { it.languageCode == language } ||
                            candidateItems.any { it.languageCode == language }
                    }
                observedScheduleDetails[candidate.source] =
                    observation.copy(incompleteLanguages = observation.incompleteLanguages + unselectedLanguages)
                incompleteScheduleLanguages += observation.incompleteLanguages
            }
        }
        return basic.copy(
            descriptors = basic.descriptors.copy(extendedItems = items, extendedTexts = texts),
            observedScheduleDetails = observedScheduleDetails,
        )
    }
}

@Suppress("MagicNumber")
internal fun AribEventDescriptors.scheduleDetailObservation(languages: Set<String>): AribScheduleDetailObservation {
    val unparsedLanguages =
        diagnostics.descriptorDiagnostics
            .filter { it.descriptor.tag == 0x4e || it.descriptor.tag == 0xff }
            .map { it.descriptor.takeIf { descriptor -> descriptor.tag == 0x4e }?.extendedEventLanguage() }
            .toSet()
    return AribScheduleDetailObservation(
        languages,
        diagnostics.truncatedDescriptorLoop == null && null !in unparsedLanguages,
        incompleteLanguages = unparsedLanguages.filterNotNull().toSet(),
    )
}

// STD-B10: tag・length・descriptor_number欄に続くISO 639の3バイトを診断の生prefixから取得する。
@Suppress("MagicNumber", "ReturnCount")
private fun DescriptorDiagnosticDescriptor.extendedEventLanguage(): String? {
    val prefix = rawPrefixHex.takeIf { it.length >= 12 } ?: return null
    val language = prefix.substring(6, 12).chunked(2).map { it.toIntOrNull(16)?.toChar() ?: return null }
    return language.takeIf { it.all { letter -> letter in 'a'..'z' || letter in 'A'..'Z' } }?.joinToString("")
}
