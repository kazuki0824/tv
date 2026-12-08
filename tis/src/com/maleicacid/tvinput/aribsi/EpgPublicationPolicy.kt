package com.maleicacid.tvinput.aribsi

import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.common.TsPid

/** 現在の収集に属する放送事実から、Program公開と削除の根拠を作る唯一のowner。 */
internal class EpgPublicationPolicy {
    data class Publication(
        val events: List<AribEvent>,
        val windows: List<AribEpgUpdateWindow>,
        val authoritativeProgramKeysByService: Map<ServiceKey, Set<String>>,
        val excludedEvents: List<AribEvent>,
    )

    private var collection: Pair<Int, Long>? = null

    private data class VersionBounds(
        val versions: Map<TsPid, Int>,
        val current: Pair<Long, Long>?,
        val previous: Pair<Long, Long>?,
    )

    private val observedBounds = linkedMapOf<ServiceKey, VersionBounds>()

    fun project(
        profile: Int,
        generation: Long,
        events: List<AribEvent>,
        instances: List<EitInstanceState>,
        pfLayerFlags: Map<ServiceKey, Int?> = emptyMap(),
    ): Publication {
        if (collection != (profile to generation)) {
            observedBounds.clear()
            collection = profile to generation
        }
        // SDT更新後の旧送出元は、解析器の保持期間内でも公開・完成判定から除く。
        val currentInstances = instances.filter { isDeclaredSource(profile, it, pfLayerFlags[it.serviceKey]) }
        val selected = resolvePfSources(safeEvents(profile, events, currentInstances), currentInstances, pfLayerFlags)
        val presentFollowing = selected.filter { it.source.tableId == EIT_PRESENT_FOLLOWING_ACTUAL_TABLE_ID }
        val byService = presentFollowing.groupBy { it.serviceKey }
        val authoritative = linkedMapOf<ServiceKey, Set<String>>()
        val windows = mutableListOf<AribEpgUpdateWindow>()
        currentInstances.filter(::isActualPresentFollowing).groupBy { it.serviceKey }.forEach { (key, tables) ->
            val current = byService[key].orEmpty()
            val complete = EpgSectionPolicy.hasCompleteActualPf(profile, tables, key, pfLayerFlags[key])
            val safe = complete && current.all(::preservesIdentity)
            val versions = tables.associate { it.pid to it.version }
            val keys = current.filter(::preservesIdentity).map { identity(it) }.toSet()
            if (safe) authoritative[key] = keys
            val observed = observedBounds[key]
            val currentBounds = mergedBounds(profile, current, null)
            val previousBounds =
                when {
                    observed == null || observed.versions.keys != versions.keys -> null
                    observed.versions == versions -> observed.previous
                    else -> observed.current
                }
            val bounds = mergedBounds(profile, current, previousBounds)
            // 直前完成版だけを保持する。同じ版の再投影でもold/new区間を変えない。
            if (safe) {
                observedBounds[key] = VersionBounds(versions, currentBounds, previousBounds)
            }
            if (complete && bounds != null) {
                windows +=
                    AribEpgUpdateWindow(
                        serviceKey = key,
                        windowStartMillis = bounds.first,
                        windowEndMillis = bounds.second,
                        validProgramStableIdentities = keys.toList().sorted(),
                        deletionAuthoritative = safe,
                    )
            }
        }
        val accepted = presentFollowing + supplementalEvents(profile, selected, presentFollowing)
        // 記述子の補完前に、元のeventを採否の判定に使う。
        val acceptedSources = accepted.toHashSet()
        return Publication(
            mergeExtended(accepted, selected, currentInstances),
            windows,
            authoritative,
            events.filterNot(acceptedSources::contains),
        )
    }

    private fun supplementalEvents(
        profile: Int,
        selected: List<AribEvent>,
        actual: List<AribEvent>,
    ): List<AribEvent> {
        val occupied = actual.mapTo(hashSetOf()) { it.serviceKey to it.eventId }
        val pfByService = actual.groupBy { it.serviceKey }.mapValues { it.value.toMutableList() }.toMutableMap()
        val candidates =
            selected.filter {
                it.source.tableId != EIT_PRESENT_FOLLOWING_ACTUAL_TABLE_ID && isProgramRow(profile, it)
            }
        val priority = compareBy<AribEvent> { EpgSectionPolicy.isExtendedSchedule(it.source.tableId) }
        val sorted = candidates.sortedWith(priority.thenBy { it.source.tableId })
        return sorted.filter { event ->
            val overlaps =
                pfByService[event.serviceKey].orEmpty().any { pf ->
                    pf.startTimeMillis < event.startTimeMillis + event.durationMillis &&
                        event.startTimeMillis < pf.startTimeMillis + pf.durationMillis
                }
            val accept = !overlaps && occupied.add(event.serviceKey to event.eventId)
            if (accept && event.source.tableId == EpgSectionPolicy.PF_OTHER) {
                pfByService.getOrPut(event.serviceKey) { mutableListOf() }.add(event)
            }
            accept
        }
    }

    private fun mergeExtended(
        basics: List<AribEvent>,
        selected: List<AribEvent>,
        instances: List<EitInstanceState>,
    ): List<AribEvent> {
        val occurrences = selected.groupBy { Triple(it.serviceKey, it.eventId, it.startTimeMillis) }
        val completeSchedules =
            instances
                .filter {
                    it.currentNextIndicator && it.complete && !it.inconsistent &&
                        EpgSectionPolicy.isExtendedSchedule(it.tableId)
                }.associateBy { Triple(it.serviceKey, it.tableId, it.pid) }
        return basics.map { basic ->
            val sameOccurrence = occurrences[Triple(basic.serviceKey, basic.eventId, basic.startTimeMillis)].orEmpty()
            val candidates =
                sameOccurrence
                    .filter { hasExtended(it) || EpgSectionPolicy.isExtendedSchedule(it.source.tableId) }
                    .sortedBy { EpgSectionPolicy.isExtendedSchedule(it.source.tableId) }
                    .asReversed()
            val merged =
                if (candidates.isEmpty() || candidates.singleOrNull() === basic) {
                    basic
                } else {
                    mergeExtendedLanguages(basic, candidates)
                }
            val absent = absentScheduleDetails(basic.serviceKey, sameOccurrence, completeSchedules)
            if (absent.isEmpty()) {
                merged
            } else {
                merged.copy(observedScheduleDetails = absent + merged.observedScheduleDetails)
            }
        }
    }

    // 対応する基本scheduleが同じ放送回の掲載範囲を示し、詳細表の全sectionが受理された場合だけ欠落を通知する。
    @Suppress("MagicNumber")
    private fun absentScheduleDetails(
        serviceKey: ServiceKey,
        sameOccurrence: List<AribEvent>,
        completeSchedules: Map<Triple<ServiceKey, Int, TsPid>, EitInstanceState>,
    ): Map<AribProgramSource, AribScheduleDetailObservation> {
        val observed = sameOccurrence.mapTo(hashSetOf()) { it.source.pid to it.source.tableId }
        return sameOccurrence
            .map(AribEvent::source)
            .filter { it.tableId in 0x50..0x57 || it.tableId in 0x60..0x67 }
            .mapNotNull { (pid, tableId) ->
                val detailTableId = tableId + 8
                if (pid to detailTableId in observed) return@mapNotNull null
                val detail = completeSchedules[Triple(serviceKey, detailTableId, pid)] ?: return@mapNotNull null
                AribProgramSource(pid = detail.pid, tableId = detail.tableId, version = detail.version) to
                    AribScheduleDetailObservation(emptySet(), complete = true)
            }.toMap()
    }

    // AribEventの多数の位置引数を飛ばす分解代入を避け、送出元と記述子を名前で参照する。
    @Suppress("DestructuringDeclaration")
    private fun mergeExtendedLanguages(
        basic: AribEvent,
        candidates: List<AribEvent>,
    ): AribEvent {
        val texts = mutableListOf<AribExtendedEventText>()
        val items = mutableListOf<AribExtendedItem>()
        val seenLanguages = mutableSetOf<String>()
        val observedScheduleDetails = linkedMapOf<AribProgramSource, AribScheduleDetailObservation>()
        for (candidate in candidates) {
            val (_, candidateTexts, candidateItems) = candidate.descriptors
            // 同じ言語の本文と項目は同じ記述子群から採り、別言語は残す。
            val selectedTexts = candidateTexts.filterNot { it.languageCode in seenLanguages }
            val selectedItems = candidateItems.filterNot { it.languageCode in seenLanguages }
            texts += selectedTexts
            items += selectedItems
            val languages = selectedTexts.map { it.languageCode }.toMutableSet()
            selectedItems.mapTo(languages) { it.languageCode }
            seenLanguages += languages
            if (EpgSectionPolicy.isExtendedSchedule(candidate.source.tableId)) {
                observedScheduleDetails[candidate.source] = candidate.descriptors.scheduleDetailObservation(languages)
            }
        }
        return basic.copy(
            descriptors = basic.descriptors.copy(extendedItems = items, extendedTexts = texts),
            observedScheduleDetails = observedScheduleDetails,
        )
    }

    private fun isDeclaredSource(
        profile: Int,
        instance: EitInstanceState,
        flags: Int?,
    ): Boolean =
        profile != SiDiscoveryProfile.ISDB_T || !isActualPresentFollowing(instance) || flags == null ||
            instance.pid in EpgSectionPolicy.terrestrialPids(flags)

    private fun safeEvents(
        profile: Int,
        events: List<AribEvent>,
        instances: List<EitInstanceState>,
    ): List<AribEvent> {
        val active =
            instances
                .filter { it.currentNextIndicator && !it.inconsistent }
                .associateBy { Triple(it.serviceKey, it.tableId, it.pid) }
        return events.filter { event ->
            val source = event.source
            val table = active[Triple(event.serviceKey, source.tableId, source.pid)]
            table != null && source.version == table.version && source.sectionNumber in table.safeSections &&
                EpgSectionPolicy.accepts(profile, source.tableId, source.sectionNumber)
        }
    }

    private fun resolvePfSources(
        safe: List<AribEvent>,
        instances: List<EitInstanceState>,
        pfLayerFlags: Map<ServiceKey, Int?>,
    ): List<AribEvent> {
        val layers = instances.filter(::isActualPresentFollowing).groupBy { it.serviceKey }.filterValues { it.size > 1 }
        if (layers.isEmpty()) return safe
        val pf =
            safe.filter {
                it.source.tableId == EIT_PRESENT_FOLLOWING_ACTUAL_TABLE_ID && it.serviceKey in layers &&
                    preservesIdentity(it)
            }
        val sourceByEvent = mutableMapOf<Pair<ServiceKey, Int>, TsPid>()
        for ((key, serviceEvents) in pf.groupBy { it.serviceKey }) {
            val basicPid = EpgSectionPolicy.basicTerrestrialPid(pfLayerFlags[key])
            val presentPid = EpgSectionPolicy.presentSource(layers.getValue(key), key, basicPid)?.pid
            for ((id, copies) in serviceEvents.groupBy { it.eventId }) {
                // 現在欄の送出元に合わせ、他の重複番組も基本送出種を優先する。
                sourceByEvent[key to id] =
                    copies.firstOrNull { it.source.pid == presentPid && it.source.sectionNumber == 0 }?.source?.pid
                        ?: copies.firstOrNull { it.source.pid == basicPid }?.source?.pid
                        ?: copies.minOf { it.source.pid }
            }
        }
        return safe.filter {
            it.source.tableId != EIT_PRESENT_FOLLOWING_ACTUAL_TABLE_ID || !preservesIdentity(it) ||
                it.source.pid == (sourceByEvent[it.serviceKey to it.eventId] ?: it.source.pid)
        }
    }

    private fun mergedBounds(
        profile: Int,
        current: List<AribEvent>,
        previous: Pair<Long, Long>?,
    ): Pair<Long, Long>? {
        val timed =
            current.filter { isProgramRow(profile, it) }.mapNotNull { event ->
                runCatching { Math.addExact(event.startTimeMillis, event.durationMillis) }
                    .getOrNull()
                    ?.takeIf { event.startTimeMillis in 1L until it }
                    ?.let { event.startTimeMillis to it }
            }
        return (timed + listOfNotNull(previous)).takeIf { it.isNotEmpty() }?.let { ranges ->
            ranges.minOf { it.first } to ranges.maxOf { it.second }
        }
    }

    companion object {
        private const val EIT_PRESENT_FOLLOWING_ACTUAL_TABLE_ID = 0x4e

        private fun hasExtended(event: AribEvent): Boolean =
            event.descriptors.extendedItems.isNotEmpty() || event.descriptors.extendedTexts.isNotEmpty()

        private fun isActualPresentFollowing(instance: EitInstanceState): Boolean =
            instance.tableId == EIT_PRESENT_FOLLOWING_ACTUAL_TABLE_ID && instance.currentNextIndicator

        // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
        @Suppress("MaxLineLength")
        fun isProgramRow(
            profile: Int,
            event: AribEvent,
        ): Boolean =
            EpgSectionPolicy.accepts(
                profile,
                event.source.tableId,
                event.source.sectionNumber,
            ) &&
                event.timingState == EitTimingState.DEFINED

        // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
        @Suppress("MaxLineLength")
        private fun preservesIdentity(event: AribEvent): Boolean =
            event.timingState == EitTimingState.DEFINED ||
                event.timingState == EitTimingState.UNDEFINED_TIME

        // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
        @Suppress("MaxLineLength")
        private fun identity(event: AribEvent): String = ProviderDataBridge.buildProgramKey(event.serviceKey, event.eventId)
    }
}

@Suppress("MagicNumber")
internal fun AribEventDescriptors.scheduleDetailObservation(languages: Set<String>): AribScheduleDetailObservation =
    AribScheduleDetailObservation(
        languages,
        diagnostics.truncatedDescriptorLoop == null &&
            diagnostics.descriptorDiagnostics.none { it.descriptor.tag == 0x4e },
    )
