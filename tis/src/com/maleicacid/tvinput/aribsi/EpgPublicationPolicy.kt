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
        val instances: List<EitInstanceState>,
    )

    private var observedProfile: Int? = null

    private data class VersionBounds(
        val version: Int,
        val acquisitionSequence: Long,
        val versionSequence: Long,
        val current: Pair<Long, Long>?,
        val previous: Pair<Long, Long>?,
    )

    private val observedBounds = linkedMapOf<ServiceKey, Map<TsPid, VersionBounds>>()

    fun project(
        profile: Int,
        events: List<AribEvent>,
        instances: List<EitInstanceState>,
        serviceFacts: Map<ServiceKey, ServiceSemanticFacts> = emptyMap(),
    ): Publication {
        if (observedProfile != profile) {
            observedBounds.clear()
            observedProfile = profile
        }
        val currentInstances =
            instances.filter { instance ->
                val key = instance.serviceKey
                isDeclaredSource(profile, instance, serviceFacts[key])
            }
        val facts = safeEvents(profile, events, currentInstances)
        val selected = resolvePfSources(facts, currentInstances, serviceFacts)
        val presentFollowing = selected.filter { it.source.tableId == EIT_PRESENT_FOLLOWING_ACTUAL_TABLE_ID }
        val byService =
            facts
                .filter { it.source.tableId == EIT_PRESENT_FOLLOWING_ACTUAL_TABLE_ID }
                .groupBy { it.serviceKey }
        val tablesByService = currentInstances.filter(::isActualPresentFollowing).groupBy { it.serviceKey }
        observedBounds.keys.retainAll(tablesByService.keys)
        val authoritative = linkedMapOf<ServiceKey, Set<String>>()
        val windows = mutableListOf<AribEpgUpdateWindow>()
        tablesByService.forEach { (key, tables) ->
            val current = byService[key].orEmpty()
            val bySource = updateVersionBounds(profile, current, tables, observedBounds[key].orEmpty())
            observedBounds[key] = bySource
            val complete = EpgSectionPolicy.hasCompleteActualPf(profile, tables, key, serviceFacts[key]?.eitLayerFlags)
            if (!complete || !current.all(::preservesIdentity)) return@forEach
            val keys = current.map(::identity).toSet()
            authoritative[key] = keys
            windows += deletionWindows(key, keys, bySource)
        }
        val accepted = presentFollowing + supplementalEvents(profile, selected, presentFollowing)
        // 記述子の補完前に、元のeventを採否の判定に使う。
        val acceptedSources = accepted.toHashSet()
        return Publication(
            EpgScheduleDetails.merge(accepted, selected, currentInstances),
            windows,
            authoritative,
            events.filterNot(acceptedSources::contains),
            currentInstances,
        )
    }

    private fun deletionWindows(
        key: ServiceKey,
        keys: Set<String>,
        bySource: Map<TsPid, VersionBounds>,
    ): List<AribEpgUpdateWindow> {
        val ranges = bySource.values.flatMap { listOfNotNull(it.current, it.previous) }
        return mergeAdjacentBounds(ranges).map { (startMillis, endMillis) ->
            val currentByPid =
                bySource
                    .mapValues { (_, source) ->
                        listOfNotNull(source.current).filter { it.first >= startMillis && it.second <= endMillis }
                    }.filterValues { it.isNotEmpty() }
            val previousByPid =
                bySource
                    .mapValues { (_, source) ->
                        listOfNotNull(source.previous).filter { it.first >= startMillis && it.second <= endMillis }
                    }.filterValues { it.isNotEmpty() }
            AribEpgUpdateWindow(
                serviceKey = key,
                windowStartMillis = startMillis,
                windowEndMillis = endMillis,
                validProgramStableIdentities = keys.toList().sorted(),
                deletionAuthoritative = true,
                currentVersionBoundsByPid = currentByPid,
                previousVersionBoundsByPid = previousByPid,
            )
        }
    }

    private fun supplementalEvents(
        profile: Int,
        selected: List<AribEvent>,
        actual: List<AribEvent>,
    ): List<AribEvent> {
        val occupied = actual.filter { it.stableIdentity != null }.mapTo(hashSetOf()) { it.serviceKey to it.eventId }
        val pfByService =
            actual
                .mapNotNull { event ->
                    timedInterval(profile, event)?.let { event.serviceKey to it }
                }.groupBy({ it.first }, { it.second })
                .mapValues { it.value.toMutableList() }
                .toMutableMap()
        val candidates =
            selected.filter {
                it.source.tableId != EIT_PRESENT_FOLLOWING_ACTUAL_TABLE_ID && it.stableIdentity != null
            }
        val priority = compareBy<AribEvent> { EpgSectionPolicy.isExtendedSchedule(it.source.tableId) }
        val sorted = candidates.sortedWith(priority.thenBy { it.source.tableId })
        return sorted.filter { event ->
            val (start, end) = timedInterval(profile, event) ?: return@filter false
            val overlaps =
                pfByService[event.serviceKey].orEmpty().any { (pfStart, pfEnd) -> pfStart < end && start < pfEnd }
            val accept = !overlaps && occupied.add(event.serviceKey to event.eventId)
            if (accept && event.source.tableId == EpgSectionPolicy.PF_OTHER) {
                pfByService.getOrPut(event.serviceKey) { mutableListOf() }.add(start to end)
            }
            accept
        }
    }

    private fun isDeclaredSource(
        profile: Int,
        instance: EitInstanceState,
        facts: ServiceSemanticFacts?,
    ): Boolean {
        val flags = facts?.eitLayerFlags
        return when {
            isActualPresentFollowing(instance) -> {
                val declaredPids = flags?.let(EpgSectionPolicy::terrestrialPids)
                facts?.eitPresentFollowing != false &&
                    (profile != SiDiscoveryProfile.ISDB_T || declaredPids == null || instance.pid in declaredPids)
            }

            instance.tableId == EpgSectionPolicy.PF_OTHER -> {
                facts?.eitPresentFollowing != false
            }

            EpgSectionPolicy.isSchedule(instance.tableId) -> {
                facts?.eitSchedule != false
            }

            else -> {
                true
            }
        }
    }

    private fun timedInterval(
        profile: Int,
        event: AribEvent,
    ): Pair<Long, Long>? {
        if (!isProgramRow(profile, event)) return null
        return runCatching { Math.addExact(event.startTimeMillis, event.durationMillis) }
            .getOrNull()
            ?.takeIf { event.startTimeMillis in 1L until it }
            ?.let { event.startTimeMillis to it }
    }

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
        serviceFacts: Map<ServiceKey, ServiceSemanticFacts>,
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
            val basicPid = EpgSectionPolicy.basicTerrestrialPid(serviceFacts[key]?.eitLayerFlags)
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

    private fun updateVersionBounds(
        profile: Int,
        current: List<AribEvent>,
        tables: List<EitInstanceState>,
        observed: Map<TsPid, VersionBounds>,
    ): Map<TsPid, VersionBounds> {
        val byPid = current.groupBy { it.source.pid }
        return tables
            .mapNotNull { table ->
                val prior =
                    observed[table.pid]?.takeIf {
                        !table.inconsistent && it.acquisitionSequence == table.acquisitionSequence
                    }
                val events = byPid[table.pid].orEmpty()
                if (!EpgSectionPolicy.isComplete(profile, table) || !events.all(::preservesIdentity)) {
                    return@mapNotNull prior?.let { table.pid to it }
                }
                val previous =
                    prior?.let {
                        if (it.version == table.version && it.versionSequence == table.versionSequence) {
                            it.previous
                        } else {
                            it.current
                        }
                    }
                val bounds = unionBounds(events.mapNotNull { timedInterval(profile, it) })
                table.pid to
                    VersionBounds(table.version, table.acquisitionSequence, table.versionSequence, bounds, previous)
            }.toMap()
    }

    private fun unionBounds(ranges: List<Pair<Long, Long>>): Pair<Long, Long>? =
        ranges.takeIf { it.isNotEmpty() }?.let {
            it.minOf { range -> range.first } to it.maxOf { range -> range.second }
        }

    companion object {
        private const val EIT_PRESENT_FOLLOWING_ACTUAL_TABLE_ID = 0x4e

        // 版ごとの確定区間は、重なりまたは隣接するときだけ結合する。
        internal fun mergeAdjacentBounds(ranges: List<Pair<Long, Long>>): List<Pair<Long, Long>> {
            val merged = mutableListOf<Pair<Long, Long>>()
            for (range in ranges.sortedBy { it.first }) {
                val prior = merged.lastOrNull()
                if (prior != null && range.first <= prior.second) {
                    merged[merged.lastIndex] = prior.first to maxOf(prior.second, range.second)
                } else {
                    merged += range
                }
            }
            return merged
        }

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
