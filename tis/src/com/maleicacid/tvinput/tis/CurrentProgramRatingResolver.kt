package com.maleicacid.tvinput.tis

import android.content.ContentUris
import android.content.Context
import android.media.tv.TvContentRating
import android.media.tv.TvContract
import android.net.Uri
import com.maleicacid.tvinput.aribsi.AribEvent
import com.maleicacid.tvinput.aribsi.AribRatingMapper
import com.maleicacid.tvinput.aribsi.EitTimingState
import com.maleicacid.tvinput.aribsi.EpgSectionPolicy
import com.maleicacid.tvinput.aribsi.EventModelMapper
import com.maleicacid.tvinput.aribsi.ProgramPublishSnapshot
import com.maleicacid.tvinput.aribsi.ProviderDataBridge
import com.maleicacid.tvinput.aribsi.SiDiscoveryProfile
import com.maleicacid.tvinput.common.ServiceKey

// 現在番組の選択・公開前の視聴制限判定を同じownerに保持する。
@Suppress("TooManyFunctions")
class CurrentProgramRatingResolver internal constructor(
    private val previewScheduleTarget: (
        (
            Uri,
            AribEvent,
            List<AribEvent>,
            ProgramPublishSnapshot,
            AribRatingMapper.BroadcastProfile,
        ) -> Result<TvProviderWriter.ScheduleUpdatePreview>
    )? = null,
    private val queryPrograms: (Uri, Array<String>, String?, Array<String>?, String?) -> android.database.Cursor?,
) {
    constructor(context: Context, inputId: String) : this(
        { uri, event, successors, snapshot, profile ->
            val candidateIds = successors.mapTo(mutableSetOf(event.eventId)) { it.eventId }
            val records =
                EventModelMapper().toProgramRecords(
                    events =
                        snapshot.events.filter {
                            it.serviceKey == event.serviceKey &&
                                (
                                    it.eventId in candidateIds ||
                                        it.source.tableId in EIT_PF_ACTUAL..EpgSectionPolicy.PF_OTHER
                                )
                        },
                    profile = snapshot.discoveryProfile,
                    semanticFactsByServiceKey = snapshot.semanticFactsByServiceKey,
                    malformedCaDescriptorCountByServiceKey = snapshot.malformedCaDescriptorCountByServiceKey,
                    ratingProfileByServiceKey = mapOf(event.serviceKey to profile),
                )

            fun recordFor(event: AribEvent?) =
                records.firstOrNull {
                    event != null && it.eventId == event.eventId && it.startTimeMillis == event.startTimeMillis &&
                        it.source == event.source
                }
            val candidate = recordFor(event)
            if (candidate == null) {
                Result.success(TvProviderWriter.ScheduleUpdatePreview(null, successors.map { null }))
            } else {
                TvProviderWriter(context, inputId).previewScheduleUpdate(
                    ContentUris.parseId(uri),
                    candidate,
                    successors.map(::recordFor),
                    records,
                    snapshot.updateWindows
                        .filter { it.serviceKey == event.serviceKey }
                        .map(ProgramPublishCoordinator::EpgUpdateWindow),
                    snapshot.semanticFactsByServiceKey[event.serviceKey]?.eitPresentFollowing == false,
                )
            }
        },
        { uri, projection, selection, args, order ->
            val startedNs = System.nanoTime()
            try {
                context.contentResolver.query(uri, projection, selection, args, order)
            } finally {
                val elapsedNs = System.nanoTime() - startedNs
                val tag = com.maleicacid.tvinput.common.LogTags.TIS
                if (android.util.Log.isLoggable(tag, android.util.Log.DEBUG)) {
                    android.util.Log.d(tag, "RATING_PROVIDER_QUERY queryNs=$elapsedNs")
                }
            }
        },
    )

    enum class Source { TV_PROVIDER_CURRENT_PROGRAM, LATEST_EIT_CACHE, UNRATED_FALLBACK }

    sealed class ResolveResult {
        data class Ratings(
            val ratingSet: CurrentProgramRatingSet,
        ) : ResolveResult()

        data class ProviderQueryFailed(
            val channelUriString: String,
            val serviceKey: ServiceKey?,
            val reason: String,
        ) : ResolveResult()
    }

    private sealed class TvProviderLookupResult {
        data class Success(
            val ratingSet: CurrentProgramRatingSet?,
        ) : TvProviderLookupResult()

        data class QueryFailed(
            val reason: String,
        ) : TvProviderLookupResult()
    }

    private data class Candidate(
        val programId: Long,
        val eventId: Int,
        val start: Long,
        val end: Long,
        val flattenedRatings: String?,
        val sourceTableId: Int,
    )

    // p/f優先度とProvider sortOrderを時刻訂正後にも使う。
    data class ProviderRowOrder(
        val start: Long,
        val end: Long,
        val id: Long,
        val tableId: Int,
    ) {
        fun precedes(
            otherTableId: Int,
            otherStart: Long,
            otherEnd: Long,
            otherId: Long?,
        ): Boolean {
            val rank = priorityTable(tableId).compareTo(priorityTable(otherTableId))
            return when {
                rank != 0 -> rank < 0
                start != otherStart -> start > otherStart
                end != otherEnd -> end < otherEnd
                else -> otherId != null && id > otherId
            }
        }
    }

    data class CurrentProgramRatingSet(
        val ratings: List<TvContentRating>,
        val source: Source,
        val serviceKey: ServiceKey?,
        val eventId: Int?,
        val startTimeMillis: Long?,
        val endTimeMillis: Long?,
        val providerTableId: Int? = null,
        val providerProgramId: Long? = null,
        val competingProviderRow: ProviderRowOrder? = null,
    ) {
        fun sameOccurrence(other: CurrentProgramRatingSet): Boolean =
            hasCurrentRowSelection() &&
                serviceKey == other.serviceKey && eventId == other.eventId && startTimeMillis == other.startTimeMillis

        internal fun takesPrecedenceOverSchedule(scheduled: CurrentProgramRatingSet): Boolean {
            val oldStart = startTimeMillis ?: return false
            val newStart = checkNotNull(scheduled.startTimeMillis)
            return when {
                providerTableId?.let { it in EIT_PF_ACTUAL..EpgSectionPolicy.PF_OTHER } == true -> true
                eventId == scheduled.eventId -> false
                oldStart != newStart -> oldStart > newStart
                else -> checkNotNull(endTimeMillis) < checkNotNull(scheduled.endTimeMillis)
            }
        }

        internal fun requiresCandidatePreview(scheduled: CurrentProgramRatingSet): Boolean {
            // 別放送回で保存現在行を置換し得る候補は、評価の有無や候補件数にかかわらずWriterの採否を確認する。
            val mayReplaceStoredCurrent =
                source == Source.TV_PROVIDER_CURRENT_PROGRAM && !sameOccurrence(scheduled)
            return !takesPrecedenceOverSchedule(scheduled) && (mayReplaceStoredCurrent || scheduled.ratings.isEmpty())
        }

        internal fun precedesCandidate(
            scheduled: CurrentProgramRatingSet,
            targetId: Long?,
            pfOther: Boolean,
        ): Boolean {
            val currentId = providerProgramId ?: return false
            val currentTable = checkNotNull(providerTableId)
            val candidateTable = if (pfOther) EpgSectionPolicy.PF_OTHER else EpgSectionPolicy.SCHEDULE_ACTUAL_FIRST
            val oldStart = checkNotNull(startTimeMillis)
            val oldEnd = checkNotNull(endTimeMillis)
            val newStart = checkNotNull(scheduled.startTimeMillis)
            val newEnd = checkNotNull(scheduled.endTimeMillis)
            return when {
                targetId == currentId -> {
                    false
                }

                else -> {
                    ProviderRowOrder(oldStart, oldEnd, currentId, currentTable)
                        .precedes(candidateTable, newStart, newEnd, targetId)
                }
            }
        }

        // 同一番組の時刻・再利用範囲と競合行の順位を一続きに照合する。
        @Suppress("CyclomaticComplexMethod")
        internal fun changesCurrentSelection(
            events: List<AribEvent>,
            nowMillis: Long,
            allowPf: Boolean = true,
            incomingCandidates: List<AribEvent> = emptyList(),
        ): AribEvent? {
            val previousStart = startTimeMillis
            val previousEnd = endTimeMillis
            val storedBasicSchedule =
                source == Source.TV_PROVIDER_CURRENT_PROGRAM && providerTableId?.let(::isBasicSchedule) == true
            val storedCurrent = source == Source.TV_PROVIDER_CURRENT_PROGRAM
            if (!storedCurrent || previousStart == null || previousEnd == null) return null
            return events.firstOrNull { event ->
                val sameKey = event.serviceKey == serviceKey && event.eventId == eventId
                val basicCorrection = storedBasicSchedule && isBasicSchedule(event.source.tableId)
                val pfCorrection = allowPf && event.source.tableId in EIT_PF_ACTUAL..EpgSectionPolicy.PF_OTHER
                if (!sameKey || (!basicCorrection && !pfCorrection)) {
                    return@firstOrNull false
                }
                if (event.timingState != EitTimingState.DEFINED || event.durationMillis <= 0L) return@firstOrNull false
                val end =
                    runCatching { Math.addExact(event.startTimeMillis, event.durationMillis) }.getOrNull()
                        ?: return@firstOrNull false
                val losesPriority =
                    providerProgramId != null &&
                        competingProviderRow?.precedes(
                            event.source.tableId,
                            event.startTimeMillis,
                            end,
                            providerProgramId,
                        ) == true
                val timingChanged = event.startTimeMillis != previousStart || end != previousEnd
                val competesWithIncoming =
                    timingChanged && correctedOrderMayLoseToIncoming(event, end, incomingCandidates)
                nowMillis in previousStart until previousEnd &&
                    (nowMillis !in event.startTimeMillis until end || losesPriority || competesWithIncoming) &&
                    previousEnd > TvProviderWriter.reuseGuardStart(event.startTimeMillis) &&
                    previousStart < TvProviderWriter.reuseGuardEnd(end)
            }
        }

        private fun correctedOrderMayLoseToIncoming(
            corrected: AribEvent,
            correctedEnd: Long,
            incomingCandidates: List<AribEvent>,
        ): Boolean {
            val id = providerProgramId ?: return false
            val order = ProviderRowOrder(corrected.startTimeMillis, correctedEnd, id, corrected.source.tableId)
            return incomingCandidates.any { other ->
                val competing = other.eventId != eventId
                val otherEnd = runCatching { Math.addExact(other.startTimeMillis, other.durationMillis) }.getOrNull()
                competing && otherEnd != null &&
                    !order.precedes(other.source.tableId, other.startTimeMillis, otherEnd, null)
            }
        }

        internal fun needsSchedulePublication(
            scheduled: CurrentProgramRatingSet,
            previewed: Boolean = false,
        ): Boolean {
            val changedRating = scheduled.ratingsForBlocking().toSet() != ratingsForBlocking().toSet()
            if (!sameOccurrence(scheduled)) return hasCurrentRowSelection() || changedRating
            return changedRating && (previewed || scheduled.ratings.isNotEmpty())
        }

        fun ratingsForBlocking(): List<TvContentRating> = ratings.ifEmpty { listOf(AribRatingMapper.unrated()) }

        fun hasCurrentRowSelection(): Boolean = eventId != null && startTimeMillis != null && endTimeMillis != null

        fun acceptsTemporaryUnblock(rating: TvContentRating): Boolean =
            serviceKey != null && hasCurrentRowSelection() && rating in ratingsForBlocking()
    }

    sealed class EitAuthority {
        object Unconfirmed : EitAuthority()

        object PfNotBroadcast : EitAuthority()

        object AuthoritativeEmpty : EitAuthority()

        data class PresentObserved(
            val event: AribEvent?,
        ) : EitAuthority()
    }

    // 同じ入力に対する分岐・項目写像を保持し、処理分割による状態の受け渡しを増やさない。
    // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("CyclomaticComplexMethod", "MagicNumber", "MaxLineLength", "ReturnCount")
    fun eitAuthority(
        snapshot: ProgramPublishSnapshot?,
        key: ServiceKey?,
    ): EitAuthority {
        if (snapshot == null || key == null) return EitAuthority.Unconfirmed
        val facts = snapshot.semanticFactsByServiceKey[key]
        if (facts?.eitPresentFollowing == false) return EitAuthority.PfNotBroadcast
        val flags = facts?.eitLayerFlags
        val basicPid = EpgSectionPolicy.basicTerrestrialPid(flags)
        val declaredPids = flags?.takeIf { snapshot.discoveryProfile == SiDiscoveryProfile.ISDB_T }?.let(EpgSectionPolicy::terrestrialPids)
        val present = EpgSectionPolicy.presentSource(snapshot.eitInstances, key, basicPid, declaredPids) ?: return EitAuthority.Unconfirmed

        // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
        @Suppress("MagicNumber")
        fun isPresent(source: com.maleicacid.tvinput.aribsi.AribProgramSource): Boolean =
            source.pid == present.pid && source.tableId == 0x4e && source.version == present.version && source.sectionNumber == 0
        val events = snapshot.events.filter { it.serviceKey == key && isPresent(it.source) }
        val excluded = snapshot.excludedEventDescriptorFacts.any { it.serviceKey == key && isPresent(it.source) }
        if (events.isEmpty() && !excluded) return EitAuthority.AuthoritativeEmpty
        // 診断専用eventや複数presentから現在番組を推測しないが、欠測にも戻さない。
        return EitAuthority.PresentObserved(
            events.singleOrNull()?.takeIf {
                !excluded && (it.timingState == EitTimingState.DEFINED || it.timingState == EitTimingState.UNDEFINED_TIME)
            },
        )
    }

    /** 開始時刻が未定義の場合も、受信済みのp/f actualの現在イベントを優先する。 */
    @Suppress("MagicNumber", "MaxLineLength")
    fun currentEvent(
        snapshot: ProgramPublishSnapshot?,
        key: ServiceKey,
        nowMillis: Long,
    ): AribEvent? =
        when (val authority = eitAuthority(snapshot, key)) {
            is EitAuthority.PresentObserved -> {
                authority.event
            }

            EitAuthority.AuthoritativeEmpty, EitAuthority.PfNotBroadcast -> {
                null
            }

            EitAuthority.Unconfirmed -> {
                snapshot
                    ?.events
                    .orEmpty()
                    .asSequence()
                    .filter { event ->
                        event.serviceKey == key && event.source.tableId == 0x4e &&
                            event.source.sectionNumber == 0 && event.durationMillis > 0L
                    }.filter { event -> nowMillis >= event.startTimeMillis && nowMillis < event.startTimeMillis + event.durationMillis }
                    .minByOrNull { it.startTimeMillis }
            }
        }

    // 独立した既存入力を明示し、引数数だけを理由に別の状態保持型を導入しない。
    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("LongParameterList", "ReturnCount")
    fun resolveDetailed(
        channelUri: Uri?,
        serviceKey: ServiceKey?,
        latestEvents: List<AribEvent>,
        ratingProfile: AribRatingMapper.BroadcastProfile,
        nowMillis: Long = System.currentTimeMillis(),
        eitAuthority: EitAuthority = EitAuthority.Unconfirmed,
    ): ResolveResult {
        if (eitAuthority == EitAuthority.AuthoritativeEmpty) {
            return ResolveResult.Ratings(unresolvedRatingFallback(serviceKey))
        }
        if (eitAuthority is EitAuthority.PresentObserved) {
            val event = eitAuthority.event?.takeIf { it.serviceKey == serviceKey }
            return ResolveResult.Ratings(
                event?.let { ratingFromEvent(it, ratingProfile) }
                    ?: unresolvedRatingFallback(serviceKey),
            )
        }
        val pfNotBroadcast = eitAuthority == EitAuthority.PfNotBroadcast
        val latestEit = fromLatestEit(serviceKey, latestEvents, ratingProfile, nowMillis, pfNotBroadcast)
        if (latestEit != null) {
            return ResolveResult.Ratings(latestEit)
        }
        return when (val tvProvider = fromTvProvider(channelUri, serviceKey, nowMillis, pfNotBroadcast)) {
            is TvProviderLookupResult.Success -> {
                val selection = selectCurrentRating(tvProvider.ratingSet, latestEit)
                ResolveResult.Ratings(selection ?: unresolvedRatingFallback(serviceKey))
            }

            is TvProviderLookupResult.QueryFailed -> {
                ResolveResult.ProviderQueryFailed(
                    channelUriString = channelUri?.toString().orEmpty(),
                    serviceKey = serviceKey,
                    reason = tvProvider.reason,
                )
            }
        }
    }

    private fun unresolvedRatingFallback(serviceKey: ServiceKey?): CurrentProgramRatingSet =
        CurrentProgramRatingSet(
            ratings = listOf(AribRatingMapper.unrated()),
            source = Source.UNRATED_FALLBACK,
            serviceKey = serviceKey,
            eventId = null,
            startTimeMillis = null,
            endTimeMillis = null,
        )

    // 同じ入力と資源寿命を扱う手順を一続きに確認できる形に保つ。
    // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    // 境界呼出しの失敗を漏らさず扱い、既存の診断・解放・失敗伝播へ渡す。
    @Suppress("LongMethod", "MagicNumber", "MaxLineLength", "ReturnCount", "TooGenericExceptionCaught")
    private fun fromTvProvider(
        channelUri: Uri?,
        serviceKey: ServiceKey?,
        nowMillis: Long,
        pfNotBroadcast: Boolean,
    ): TvProviderLookupResult {
        if (channelUri == null || serviceKey == null) return TvProviderLookupResult.Success(null)
        val projection =
            arrayOf(
                TvContract.Programs._ID,
                TvContract.Programs.COLUMN_EVENT_ID,
                TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS,
                TvContract.Programs.COLUMN_END_TIME_UTC_MILLIS,
                TvContract.Programs.COLUMN_CONTENT_RATING,
                TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA,
            )
        val sortOrder =
            "${TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS} DESC, " +
                "${TvContract.Programs.COLUMN_END_TIME_UTC_MILLIS} ASC, " +
                "${TvContract.Programs._ID} DESC"

        val cursor =
            try {
                val queryEndMillis = Math.addExact(nowMillis, 1L)
                val uri = TvContract.buildProgramsUriForChannel(channelUri, nowMillis, queryEndMillis)
                queryPrograms(uri, projection, null, null, sortOrder)
            } catch (e: RuntimeException) {
                return TvProviderLookupResult.QueryFailed(e.message ?: e.javaClass.name)
            } ?: return TvProviderLookupResult.QueryFailed("QUERY_RETURNED_NULL_CURSOR")
        val (selected, competing) =
            try {
                preferredMatchingCandidate(cursor, serviceKey, nowMillis, pfNotBroadcast)
            } catch (e: RuntimeException) {
                return TvProviderLookupResult.QueryFailed(e.message ?: e.javaClass.name)
            } ?: return TvProviderLookupResult.Success(null)
        val ratingSet =
            CurrentProgramRatingSet(
                ratings = AribRatingMapper.parseFlattenedList(selected.flattenedRatings),
                source = Source.TV_PROVIDER_CURRENT_PROGRAM,
                serviceKey = serviceKey,
                eventId = selected.eventId,
                startTimeMillis = selected.start,
                endTimeMillis = selected.end,
                providerTableId = selected.sourceTableId,
                providerProgramId = selected.programId,
                competingProviderRow = competing?.let { ProviderRowOrder(it.start, it.end, it.programId, it.sourceTableId) },
            )
        return TvProviderLookupResult.Success(ratingSet)
    }

    // 同じEIT優先度内ではTvProviderのsortOrderを維持し、cursorは必ず閉じる。
    @Suppress("MagicNumber")
    private fun preferredMatchingCandidate(
        cursor: android.database.Cursor,
        serviceKey: ServiceKey,
        nowMillis: Long,
        pfNotBroadcast: Boolean,
    ): Pair<Candidate, Candidate?>? {
        cursor.use { current ->
            var preferred: Candidate? = null
            var competing: Candidate? = null
            while (competing?.sourceTableId != EIT_PF_ACTUAL && current.moveToNext()) {
                val candidate =
                    candidateFromCurrentRow(current, serviceKey, nowMillis)
                        ?.takeUnless {
                            pfNotBroadcast && it.sourceTableId in 0x4e..EpgSectionPolicy.PF_OTHER
                        } ?: continue
                val priority = priorityTable(candidate.sourceTableId)
                if (preferred == null || priority < priorityTable(preferred.sourceTableId)) {
                    competing = preferred
                    preferred = candidate
                } else if (competing == null || priority < priorityTable(competing.sourceTableId)) {
                    competing = candidate
                }
            }
            return preferred?.let { it to competing }
        }
    }

    @Suppress("ReturnCount")
    private fun candidateFromCurrentRow(
        cursor: android.database.Cursor,
        serviceKey: ServiceKey,
        nowMillis: Long,
    ): Candidate? {
        val key = ProviderDataBridge.extractProgramKeyResult(cursor.getBlob(PROVIDER_DATA_COLUMN)) ?: return null
        // 独立した拡張schedule行は番組詳細だけを補い、視聴制限の根拠には使わない。
        if (EpgSectionPolicy.isExtendedSchedule(key.tableId)) return null
        val numericEventId = cursor.getType(EVENT_ID_COLUMN) == android.database.Cursor.FIELD_TYPE_INTEGER
        if (key.serviceKey != serviceKey || !numericEventId ||
            cursor.getLong(EVENT_ID_COLUMN) != key.eventId.toLong()
        ) {
            return null
        }
        if (cursor.isNull(START_TIME_COLUMN) || cursor.isNull(END_TIME_COLUMN)) return null
        val start = cursor.getLong(START_TIME_COLUMN)
        val end = cursor.getLong(END_TIME_COLUMN)
        if (nowMillis !in start until end) return null
        return Candidate(
            cursor.getLong(0),
            key.eventId,
            start,
            end,
            cursor.getString(CONTENT_RATING_COLUMN),
            key.tableId,
        )
    }

    internal sealed class PendingScheduleRating {
        data class Known(
            val ratingSet: CurrentProgramRatingSet,
        ) : PendingScheduleRating()

        object AwaitPublication : PendingScheduleRating()
    }

    // 同じ保存行の時刻訂正と通常の受信候補を一続きに判定する。
    @Suppress("ReturnCount", "LongMethod", "CyclomaticComplexMethod")
    internal fun unpublishedScheduleRating(
        current: CurrentProgramRatingSet,
        programs: ProgramPublishSnapshot,
        ratingProfile: AribRatingMapper.BroadcastProfile,
        authority: EitAuthority = EitAuthority.Unconfirmed,
        channelUri: Uri? = null,
    ): PendingScheduleRating? {
        val mayAwaitSchedule =
            authority == EitAuthority.Unconfirmed ||
                (authority == EitAuthority.PfNotBroadcast && current.source == Source.TV_PROVIDER_CURRENT_PROGRAM)
        if (!mayAwaitSchedule) return null
        val nowMillis = System.currentTimeMillis()
        val pfOther =
            if (authority == EitAuthority.Unconfirmed) {
                latestEitCandidates(current.serviceKey, programs.events, nowMillis) { it == EpgSectionPolicy.PF_OTHER }
            } else {
                emptyList()
            }
        val basic = latestEitCandidates(current.serviceKey, programs.events, nowMillis, ::isBasicSchedule)
        val scheduled = (pfOther.ifEmpty { basic }).firstOrNull()?.let { ratingFromEvent(it, ratingProfile) }
        val moved =
            current.changesCurrentSelection(
                programs.events,
                nowMillis,
                authority == EitAuthority.Unconfirmed,
                pfOther.ifEmpty { basic },
            )
        val multiplePossible = basic.size > 1 && scheduled?.let { !current.takesPrecedenceOverSchedule(it) } == true
        val previewEvent =
            moved ?: pfOther.firstOrNull()
                ?: basic.firstOrNull()?.takeIf {
                    multiplePossible || scheduled?.let(current::requiresCandidatePreview) == true
                }
        val previewTarget = previewScheduleTarget
        if (previewEvent == null || channelUri == null || previewTarget == null) {
            return scheduled
                ?.takeIf { !current.takesPrecedenceOverSchedule(it) && current.needsSchedulePublication(it) }
                ?.let { PendingScheduleRating.Known(it) }
        }
        val candidates = pfOther + basic
        val result =
            runCatching { previewTarget(channelUri, previewEvent, candidates, programs, ratingProfile) }
                .getOrElse { Result.failure(it) }
                .getOrElse {
                    android.util.Log.w(com.maleicacid.tvinput.common.LogTags.TIS, "現在番組の更新先照会に失敗しました", it)
                    return PendingScheduleRating.AwaitPublication
                }
        val accepted = candidates.zip(result.successors).filter { it.second != null }
        val acceptedPf = accepted.filter { (event, _) -> event in pfOther }
        val ranked =
            acceptedPf.ifEmpty { accepted }.ifEmpty {
                // 保存現在行も公開可能な候補もない場合は、受信した現在評価をUNRATEDだけに置き換えない。
                if (current.hasCurrentRowSelection()) emptyList() else pfOther.ifEmpty { basic }.map { it to null }
            }
        val highest = ranked.firstOrNull()?.first
        val preferred =
            ranked
                .takeWhile { (event, _) ->
                    highest != null && event.startTimeMillis == highest.startTimeMillis &&
                        event.durationMillis == highest.durationMillis
                }.map { (event, preview) ->
                    val rating = ratingFromEvent(event, ratingProfile)
                    (preview?.let { rating.copy(ratings = it.ratings) } ?: rating) to preview?.targetId
                }
        val movesCurrent = moved != null && result.targetId != null && result.targetId == current.providerProgramId
        if (movesCurrent) {
            if (current.competingProviderRow != null || preferred.size > 1) {
                return PendingScheduleRating.AwaitPublication
            }
            val next = preferred.singleOrNull()?.first ?: unresolvedRatingFallback(current.serviceKey)
            return PendingScheduleRating.Known(next)
        }
        val possible =
            preferred.filter { (rating, targetId) ->
                val isPf = acceptedPf.isNotEmpty()
                !current.precedesCandidate(rating, targetId, isPf)
            }
        val possibleNew = possible.filter { it.second == null }
        val highestExisting = possible.filter { it.second != null }.maxByOrNull { checkNotNull(it.second) }
        val winners = possibleNew.map { it.first } + listOfNotNull(highestExisting?.first)
        return when {
            winners.isEmpty() -> {
                // 別放送回の下位行が保存されても、現在行が変わらなければ同一放送回の受信評価は失効しない。
                candidates
                    .filter { event ->
                        current.providerTableId?.let { priorityTable(it) < priorityTable(event.source.tableId) } != true
                    }.map { ratingFromEvent(it, ratingProfile) }
                    .firstOrNull {
                        current.sameOccurrence(it) && current.needsSchedulePublication(it)
                    }?.let { PendingScheduleRating.Known(it) }
            }

            winners.size == 1 -> {
                winners
                    .single()
                    .takeIf { current.needsSchedulePublication(it, previewed = accepted.isNotEmpty()) }
                    ?.let { PendingScheduleRating.Known(it) }
            }

            else -> {
                val ratings = winners.flatMap { it.ratingsForBlocking() }.distinct()
                PendingScheduleRating.Known(unresolvedRatingFallback(current.serviceKey).copy(ratings = ratings))
            }
        }
    }

    private fun fromLatestEit(
        serviceKey: ServiceKey?,
        latestEvents: List<AribEvent>,
        ratingProfile: AribRatingMapper.BroadcastProfile,
        nowMillis: Long,
        pfNotBroadcast: Boolean,
    ): CurrentProgramRatingSet? =
        latestEitCandidate(serviceKey, latestEvents, nowMillis) {
            if (pfNotBroadcast) isBasicSchedule(it) else it == EIT_PF_ACTUAL
        }?.let { ratingFromEvent(it, ratingProfile) }

    private fun latestEitCandidate(
        serviceKey: ServiceKey?,
        latestEvents: List<AribEvent>,
        nowMillis: Long,
        tableAllowed: (Int) -> Boolean,
    ): AribEvent? = latestEitCandidates(serviceKey, latestEvents, nowMillis, tableAllowed).firstOrNull()

    @Suppress("MagicNumber", "MaxLineLength", "ReturnCount")
    private fun latestEitCandidates(
        serviceKey: ServiceKey?,
        latestEvents: List<AribEvent>,
        nowMillis: Long,
        tableAllowed: (Int) -> Boolean,
    ): List<AribEvent> {
        val key = serviceKey ?: return emptyList()
        val selected =
            latestEvents
                .mapNotNull { event ->
                    if (!tableAllowed(event.source.tableId) || event.timingState != EitTimingState.DEFINED) return@mapNotNull null
                    val end =
                        runCatching { Math.addExact(event.startTimeMillis, event.durationMillis) }.getOrNull()
                            ?: return@mapNotNull null
                    (event to end).takeIf { event.serviceKey == key && nowMillis >= event.startTimeMillis && nowMillis < end }
                }.sortedWith(
                    compareByDescending<Pair<AribEvent, Long>> { it.first.startTimeMillis }
                        .thenBy { it.second }
                        .thenByDescending { it.first.eventId },
                )
        return selected.map { it.first }
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    private fun ratingFromEvent(
        event: AribEvent,
        ratingProfile: AribRatingMapper.BroadcastProfile,
    ): CurrentProgramRatingSet {
        val end =
            if (event.timingState == EitTimingState.DEFINED && event.durationMillis > 0L) {
                runCatching { Math.addExact(event.startTimeMillis, event.durationMillis) }.getOrNull()
            } else {
                null
            }
        return CurrentProgramRatingSet(
            ratings = event.descriptors.parentalRatings.mapNotNull { AribRatingMapper.toTvContentRating(it, ratingProfile) },
            source = Source.LATEST_EIT_CACHE,
            serviceKey = event.serviceKey,
            eventId = event.eventId,
            startTimeMillis = event.startTimeMillis.takeIf { end != null },
            endTimeMillis = end,
        )
    }

    companion object {
        private const val EIT_PF_ACTUAL = 0x4e

        private fun priorityTable(tableId: Int): Int =
            if (tableId in EIT_PF_ACTUAL..EpgSectionPolicy.PF_OTHER) tableId else EpgSectionPolicy.SCHEDULE_ACTUAL_FIRST

        private fun isBasicSchedule(tableId: Int): Boolean =
            EpgSectionPolicy.isSchedule(tableId) && !EpgSectionPolicy.isExtendedSchedule(tableId)

        private const val EVENT_ID_COLUMN = 1
        private const val START_TIME_COLUMN = 2
        private const val END_TIME_COLUMN = 3
        private const val CONTENT_RATING_COLUMN = 4
        private const val PROVIDER_DATA_COLUMN = 5

        /**
         * `latestEit` は現在のtune generationへboundされているため、永続Provider rowより
         * 後の受信観測である。同一event/同一時刻ならrating refresh、同一eventの時刻変更
         * またはevent変更なら旧row失効として、いずれもEITを優先する。
         */
        internal fun selectCurrentRating(
            provider: CurrentProgramRatingSet?,
            latestEit: CurrentProgramRatingSet?,
        ): CurrentProgramRatingSet? = latestEit ?: provider
    }
}
