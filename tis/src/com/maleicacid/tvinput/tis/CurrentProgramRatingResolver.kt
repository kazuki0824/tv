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
            AribEvent?,
            ProgramPublishSnapshot,
            AribRatingMapper.BroadcastProfile,
        ) -> Result<TvProviderWriter.ScheduleUpdatePreview>
    )? = null,
    private val queryPrograms: (Uri, Array<String>, String?, Array<String>?, String?) -> android.database.Cursor?,
) {
    constructor(context: Context, inputId: String) : this(
        { uri, event, successor, snapshot, profile ->
            val records =
                EventModelMapper().toProgramRecords(
                    events =
                        snapshot.events.filter {
                            it.serviceKey == event.serviceKey &&
                                (
                                    it.eventId == event.eventId || it.eventId == successor?.eventId ||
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
                Result.success(TvProviderWriter.ScheduleUpdatePreview(null, false))
            } else {
                TvProviderWriter(context, inputId).previewScheduleUpdate(
                    ContentUris.parseId(uri),
                    candidate,
                    recordFor(successor),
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

    // 同一p/f優先度でのProvider sortOrderを時刻訂正後にも使う。
    data class ProviderRowOrder(
        val start: Long,
        val end: Long,
        val id: Long,
    ) {
        fun precedes(other: ProviderRowOrder): Boolean =
            when {
                start != other.start -> start > other.start
                end != other.end -> end < other.end
                else -> id > other.id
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

        // 同一番組の時刻・再利用範囲と競合行の順位を一続きに照合する。
        @Suppress("CyclomaticComplexMethod")
        internal fun changesCurrentSelection(
            events: List<AribEvent>,
            nowMillis: Long,
        ): AribEvent? {
            val previousStart = startTimeMillis
            val previousEnd = endTimeMillis
            val storedBasicSchedule =
                source == Source.TV_PROVIDER_CURRENT_PROGRAM && providerTableId?.let(::isBasicSchedule) == true
            if (!storedBasicSchedule || previousStart == null || previousEnd == null) return null
            return events.firstOrNull { event ->
                val sameKey = event.serviceKey == serviceKey && event.eventId == eventId
                if (!sameKey || !isBasicSchedule(event.source.tableId)) {
                    return@firstOrNull false
                }
                if (event.timingState != EitTimingState.DEFINED || event.durationMillis <= 0L) return@firstOrNull false
                val end =
                    runCatching { Math.addExact(event.startTimeMillis, event.durationMillis) }.getOrNull()
                        ?: return@firstOrNull false
                val revisedOrder = providerProgramId?.let { ProviderRowOrder(event.startTimeMillis, end, it) }
                val losesPriority = revisedOrder != null && competingProviderRow?.precedes(revisedOrder) == true
                nowMillis in previousStart until previousEnd &&
                    (nowMillis !in event.startTimeMillis until end || losesPriority) &&
                    previousEnd > TvProviderWriter.reuseGuardStart(event.startTimeMillis) &&
                    previousStart < TvProviderWriter.reuseGuardEnd(end)
            }
        }

        internal fun needsSchedulePublication(scheduled: CurrentProgramRatingSet): Boolean {
            val changedRating = scheduled.ratingsForBlocking().toSet() != ratingsForBlocking().toSet()
            if (!sameOccurrence(scheduled)) return hasCurrentRowSelection() || changedRating
            return changedRating && scheduled.ratings.isNotEmpty()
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
                competingProviderRow = competing?.let { ProviderRowOrder(it.start, it.end, it.programId) },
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
            while (current.moveToNext()) {
                val candidate =
                    candidateFromCurrentRow(current, serviceKey, nowMillis)
                        ?.takeUnless {
                            pfNotBroadcast && it.sourceTableId in 0x4e..EpgSectionPolicy.PF_OTHER
                        } ?: continue
                if (candidate.sourceTableId == 0x4e) return candidate to null
                val otherPresent = candidate.sourceTableId == EpgSectionPolicy.PF_OTHER
                if (preferred == null || (otherPresent && preferred.sourceTableId != EpgSectionPolicy.PF_OTHER)) {
                    preferred = candidate
                    competing = null
                } else if (competing == null) {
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
        if (key.serviceKey != serviceKey || cursor.isNull(EVENT_ID_COLUMN) ||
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
                latestEitCandidate(current.serviceKey, programs.events, nowMillis) { it == EpgSectionPolicy.PF_OTHER }
            } else {
                null
            }
        val basic = latestEitCandidate(current.serviceKey, programs.events, nowMillis, ::isBasicSchedule)
        val scheduledEvent = pfOther ?: basic
        val scheduled = scheduledEvent?.let { ratingFromEvent(it, ratingProfile) }
        val moved = current.changesCurrentSelection(programs.events, nowMillis)
        // 同時刻の別番組はWriterの更新先IDが分からないとProviderの順位を決定できない。
        val tiedSchedule =
            basic?.takeIf {
                moved == null && pfOther == null && current.providerProgramId != null &&
                    current.providerTableId?.let(::isBasicSchedule) == true &&
                    current.eventId != it.eventId && current.startTimeMillis == it.startTimeMillis &&
                    current.endTimeMillis == scheduled?.endTimeMillis
            }
        val previewEvent = moved ?: pfOther ?: tiedSchedule
        val previewTarget = previewScheduleTarget
        val result =
            if (previewEvent != null && channelUri != null && previewTarget != null) {
                runCatching { previewTarget(channelUri, previewEvent, scheduledEvent, programs, ratingProfile) }
                    .getOrElse { Result.failure(it) }
                    .getOrElse {
                        android.util.Log.w(com.maleicacid.tvinput.common.LogTags.TIS, "現在番組の更新先照会に失敗しました", it)
                        return PendingScheduleRating.AwaitPublication
                    }
            } else {
                null
            }
        if (moved != null && result?.targetId != null && result.targetId == current.providerProgramId) {
            // 別の保存現在行や複数の受信現在候補がある場合は、書込み後の選択が確定するまで許可しない。
            val multipleIncoming =
                programs.events.any { event ->
                    val eligible =
                        isBasicSchedule(event.source.tableId) ||
                            (
                                authority == EitAuthority.Unconfirmed &&
                                    event.source.tableId == EpgSectionPolicy.PF_OTHER
                            )
                    event != moved && event != scheduledEvent && event.serviceKey == current.serviceKey &&
                        eligible && coversTime(event, nowMillis)
                }
            if (current.competingProviderRow != null || multipleIncoming || result.successorAccepted == null) {
                return PendingScheduleRating.AwaitPublication
            }
            val next =
                scheduled?.takeIf { result.successorAccepted }
                    ?: unresolvedRatingFallback(current.serviceKey)
            return PendingScheduleRating.Known(next)
        }
        if (pfOther != null && result != null) {
            val accepted = result.successorAccepted ?: return PendingScheduleRating.AwaitPublication
            if (accepted) {
                return scheduled?.takeIf(current::needsSchedulePublication)?.let { PendingScheduleRating.Known(it) }
            }
        }
        if (tiedSchedule != null && result != null) {
            val target = result.targetId
            val currentId = current.providerProgramId
            val lowerPriority = target != null && currentId != null && target < currentId
            if (result.successorAccepted == false || lowerPriority) {
                return null
            }
        }
        return basic
            ?.let { ratingFromEvent(it, ratingProfile) }
            ?.takeIf { !current.takesPrecedenceOverSchedule(it) && current.needsSchedulePublication(it) }
            ?.let { PendingScheduleRating.Known(it) }
    }

    private fun coversTime(
        event: AribEvent,
        nowMillis: Long,
    ): Boolean =
        event.timingState == EitTimingState.DEFINED &&
            runCatching { Math.addExact(event.startTimeMillis, event.durationMillis) }.getOrNull()?.let {
                nowMillis in event.startTimeMillis until it
            } == true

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

    @Suppress("MagicNumber", "MaxLineLength", "ReturnCount")
    private fun latestEitCandidate(
        serviceKey: ServiceKey?,
        latestEvents: List<AribEvent>,
        nowMillis: Long,
        tableAllowed: (Int) -> Boolean,
    ): AribEvent? {
        val key = serviceKey ?: return null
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
                ).firstOrNull() ?: return null
        return selected.first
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
