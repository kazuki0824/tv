package com.maleicacid.tvinput.tis

import android.content.AttributionSource
import android.content.ContentProviderOperation
import android.content.ContentUris
import android.content.ContentValues
import android.content.Context
import android.media.tv.TvContentRating
import android.media.tv.TvContract
import android.net.Uri
import android.os.IBinder
import android.os.Parcel
import android.util.Log
import com.maleicacid.tvinput.aribsi.AribRatingMapper
import com.maleicacid.tvinput.aribsi.EpgPublicationPolicy
import com.maleicacid.tvinput.aribsi.EpgSectionPolicy
import com.maleicacid.tvinput.aribsi.ProviderDataBridge
import com.maleicacid.tvinput.aribsi.SiParseStatus
import com.maleicacid.tvinput.common.LogTags
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.db.ChannelRecord
import com.maleicacid.tvinput.db.ProgramRecord
import java.util.concurrent.TimeUnit

// channel/program投影、setup visibility commit、rollbackは同一TvProvider transaction ownerで扱う。
// ownerを分割するとinsert/update/finalize間の部分成功を別objectへ跨がせるため、ここでは責務を分散しない。
@Suppress("TooManyFunctions", "LargeClass")
class TvProviderWriter private constructor(
    private val inputId: String,
    private val channelStore: ChannelStore,
    private val programWriteAllowed: () -> Boolean = { true },
) {
    constructor(
        context: Context,
        inputId: String,
        programWriteAllowed: () -> Boolean = { true },
    ) : this(inputId, AndroidTvProviderChannelStore(context, inputId, programWriteAllowed), programWriteAllowed)

    constructor(
        inputId: String,
        channelStore: ChannelStore,
        @Suppress("UNUSED_PARAMETER") testOnly: Boolean,
    ) : this(inputId, channelStore)

    data class Diagnostic(
        val serviceKey: ServiceKey?,
        val operation: String,
        val message: String,
    )

    data class GenreReadbackDiagnostic(
        val serviceKey: ServiceKey,
        val programId: Long,
        val directlySetCanonicalGenre: String?,
        val readBackCanonicalGenre: String?,
        val readFailure: String?,
    )

    data class UpsertResult(
        val inserted: Int,
        val updated: Int,
        val failures: List<Diagnostic>,
        val deleted: Int = 0,
        val skippedUnchanged: Int = 0,
        val succeededServiceKeys: Set<ServiceKey> = emptySet(),
        val genreDiagnostics: List<GenreReadbackDiagnostic> = emptyList(),
        val insertedChannelIds: Map<ServiceKey, Long> = emptyMap(),
        val initialBrowsablePendingChannelIds: Map<ServiceKey, Long> = emptyMap(),
        val succeededActualPfServiceKeys: Set<ServiceKey> = emptySet(),
        val storedActualScheduleServiceKeys: Set<ServiceKey> = emptySet(),
        val committedDeletionWindows: Set<ProgramPublishCoordinator.EpgUpdateWindow> = emptySet(),
    )

    data class ExistingProgramIndexEntry(
        val programId: Long,
        val startTimeMillis: Long,
        val endTimeMillis: Long,
        val values: ContentValues? = null,
        val sourceTableId: Int = -1,
    )

    data class ProgramUpsertRequest(
        val existingProgramId: Long?,
        val values: ContentValues,
    )

    data class ProgramUpsertOutcome(
        val programId: Long?,
    )

    interface ChannelStore {
        fun indexExistingChannelIds(
            keys: Set<ServiceKey>,
            satelliteServices: MutableSet<ServiceKey>? = null,
        ): Result<Map<ServiceKey, Long>>

        fun insertChannel(values: ContentValues): Result<Long?>

        fun updateChannel(
            channelId: Long,
            values: ContentValues,
        ): Result<Int>

        @Suppress("MaxLineLength")
        fun indexInitialBrowsablePendingChannelIds(keys: Set<ServiceKey>): Result<Map<ServiceKey, Long>> =
            Result.failure(UnsupportedOperationException("この store は channel初期可視化pending問い合わせに対応しません"))

        fun commitInitialBrowsable(channelIds: Set<Long>): Result<Int> =
            if (channelIds.isEmpty()) {
                Result.success(0)
            } else {
                Result.failure(UnsupportedOperationException("この store は channel初期可視化commitに対応しません"))
            }

        fun deleteChannels(channelIds: Set<Long>): Result<Int> =
            if (channelIds.isEmpty()) {
                Result.success(0)
            } else {
                Result.failure(UnsupportedOperationException("この store は channel rollback に対応しません"))
            }

        fun indexExistingProgramEntriesForWindow(
            channelId: Long,
            windowStartMs: Long,
            windowEndMs: Long,
        ): Result<Map<String, List<ExistingProgramIndexEntry>>> =
            Result.failure(
                UnsupportedOperationException(
                    "この store は時刻付き program index に対応しません",
                ),
            )

        /**
         * channel 全体の既存 Program row を stable programKey で引ける形で返す。
         * EPG 更新区間 より意図的に広く取得し、start / end time が現在 window の外へ
         * 移動した event も、duplicate insert ではなく stable ONID / TSID / SID / event identity で更新する。
         */
        fun indexExistingProgramsForService(channelId: Long): Result<Map<String, Long>> =
            Result.failure(UnsupportedOperationException("この store はサービス単位の必須Program照会に対応しません"))

        fun upsertProgramsBatch(requests: List<ProgramUpsertRequest>): Result<List<ProgramUpsertOutcome>> =
            Result.failure(UnsupportedOperationException("この store は program batch書込みに対応しません"))

        @Suppress("MaxLineLength")
        fun readCanonicalGenres(
            channelId: Long,
            programIds: Set<Long>,
        ): Result<Map<Long, String?>> = Result.failure(UnsupportedOperationException("この store はジャンル一括読戻しに対応しません"))

        fun deleteObsoletePrograms(
            channelId: Long,
            validProgramKeys: Set<String>,
            windowStartMs: Long,
            windowEndMs: Long,
        ): Result<Int> = Result.failure(UnsupportedOperationException("この store はobsolete program削除に対応しません"))

        fun listExistingChannels(): Result<List<ChannelRecord>> = Result.failure(UnsupportedOperationException("未実装です"))
    }

    // 同じ入力と資源寿命を扱う手順を一続きに確認できる形に保つ。
    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("LongMethod", "MaxLineLength", "NestedBlockDepth", "ReturnCount")
    fun upsertChannels(
        channels: List<ChannelRecord>,
        onChannelInserted: (Long) -> Unit = {},
    ): UpsertResult {
        var inserted = 0
        var updated = 0
        val failures = mutableListOf<Diagnostic>()
        val insertedChannelIds = linkedMapOf<ServiceKey, Long>()
        val successfulServiceKeys = linkedSetOf<ServiceKey>()
        val requestedServiceKeys = channels.mapTo(linkedSetOf()) { it.serviceKey }
        val existingIds =
            channelStore.indexExistingChannelIds(requestedServiceKeys).getOrElse { error ->
                return UpsertResult(
                    inserted = 0,
                    updated = 0,
                    failures = channels.map { Diagnostic(it.serviceKey, "query", error.message.orEmpty()) },
                )
            }
        val existingPendingIds =
            channelStore.indexInitialBrowsablePendingChannelIds(requestedServiceKeys).getOrElse { error ->
                return UpsertResult(
                    inserted = 0,
                    updated = 0,
                    failures = channels.map { Diagnostic(it.serviceKey, "channel-visibility-query", error.message.orEmpty()) },
                )
            }
        val pendingIds = linkedMapOf<ServiceKey, Long>()
        channels.forEach { channel ->
            val validation = validate(channel)
            if (validation != null) {
                failures += validation
                return@forEach
            }
            val providerData =
                when (val built = ProviderDataBridge.buildChannelProviderData(channel)) {
                    is ProviderDataBridge.Success -> {
                        built.bytes
                    }

                    is ProviderDataBridge.Failure -> {
                        failures += Diagnostic(channel.serviceKey, "provider-data", "${built.errorCode}: ${built.errorMessage}")
                        return@forEach
                    }
                }
            val values = channelValues(channel, providerData)
            val existingId = existingIds[channel.serviceKey]
            if (existingId == null) {
                // 新規rowはProvider既定値に依存せず非表示で開始する。
                // 初期可視化はsetup完了transactionだけが確定し、one-segは対象にしない。
                values.put(TvContract.Channels.COLUMN_BROWSABLE, 0)
                val insertedIdResult = channelStore.insertChannel(values)
                if (insertedIdResult.isFailure) {
                    failures +=
                        Diagnostic(channel.serviceKey, "insert", insertedIdResult.exceptionOrNull()?.message.orEmpty())
                    return@forEach
                }
                val insertedId = insertedIdResult.getOrNull()
                if (insertedId == null) {
                    failures += Diagnostic(channel.serviceKey, "insert", "provider が null URI を返しました")
                } else {
                    // 後続のSI/JNI/provider処理が失敗しても、scan所有のrollback集合へ行IDを先に渡す。
                    onChannelInserted(insertedId)
                    inserted++
                    insertedChannelIds[channel.serviceKey] = insertedId
                    successfulServiceKeys += channel.serviceKey
                    if (!channel.partialReception) {
                        pendingIds[channel.serviceKey] = insertedId
                    }
                }
            } else {
                values.remove(TvContract.Channels.COLUMN_TYPE)
                values.remove(TvContract.Channels.COLUMN_BROWSABLE)
                values.remove(TvContract.Channels.COLUMN_INTERNAL_PROVIDER_FLAG1)
                val updateResult = channelStore.updateChannel(existingId, values)
                if (updateResult.isFailure) {
                    failures += Diagnostic(channel.serviceKey, "update", updateResult.exceptionOrNull()?.message.orEmpty())
                    return@forEach
                }
                if (updateResult.getOrThrow() <= 0) {
                    failures += Diagnostic(channel.serviceKey, "update", "provider更新対象行なし id=$existingId")
                    return@forEach
                }
                updated++
                successfulServiceKeys += channel.serviceKey
                if (!channel.partialReception) {
                    existingPendingIds[channel.serviceKey]?.let { pendingIds[channel.serviceKey] = it }
                }
            }
        }
        Log.i(LogTags.TIS, "channel登録結果 inputId=$inputId inserted=$inserted updated=$updated failures=${failures.size}")
        return UpsertResult(
            inserted = inserted,
            updated = updated,
            failures = failures,
            insertedChannelIds = insertedChannelIds,
            initialBrowsablePendingChannelIds = pendingIds.filterKeys(successfulServiceKeys::contains),
        )
    }

    data class SetupFinalization(
        val commitFailure: Throwable? = null,
        val rollbackFailure: Throwable? = null,
    )

    // setup全体の成功/失敗と可視性commitを同じtransaction境界で早期終了させる。
    @Suppress("ReturnCount")
    fun finalizeSetupChannels(
        completed: Boolean,
        insertedChannelIds: Set<Long>,
        initialBrowsablePendingChannelIds: Set<Long>,
        onCommitFailure: () -> Unit = {},
    ): SetupFinalization {
        if (!completed) {
            val rollbackFailure = channelStore.deleteChannels(insertedChannelIds).exceptionOrNull()
            return SetupFinalization(rollbackFailure = rollbackFailure)
        }
        if (initialBrowsablePendingChannelIds.isEmpty()) {
            Log.i(LogTags.TIS, "setup channel初期可視化確定 inputId=$inputId pending=0 committed=0")
            return SetupFinalization()
        }
        val committed = channelStore.commitInitialBrowsable(initialBrowsablePendingChannelIds)
        if (committed.isSuccess) {
            Log.i(
                LogTags.TIS,
                "setup channel初期可視化確定 inputId=$inputId pending=${initialBrowsablePendingChannelIds.size} " +
                    "committed=${committed.getOrThrow()}",
            )
            return SetupFinalization()
        }
        val primary =
            committed.exceptionOrNull()
                ?: IllegalStateException("setup channel初期可視化に失敗しました")
        runCatching(onCommitFailure).onFailure {
            if (it !== primary) primary.addSuppressed(it)
        }
        val rollbackFailure = channelStore.deleteChannels(insertedChannelIds).exceptionOrNull()
        return SetupFinalization(commitFailure = primary, rollbackFailure = rollbackFailure)
    }

    fun upsertPrograms(programs: List<ProgramRecord>): UpsertResult =
        upsertProgramsForWindows(
            programs = programs,
            windows =
                programs.groupBy { it.serviceKey }.map { (key, values) ->
                    ProgramPublishCoordinator.EpgUpdateWindow(
                        serviceKey = key,
                        windowStartMs = values.minOf { it.startTimeMillis },
                        windowEndMs =
                            values.mapNotNull(::checkedProgramEndTimeMillis).maxOrNull()
                                ?: values.maxOf { it.startTimeMillis },
                        validProgramKeys = values.map { programIdentity(it) }.toSet(),
                        deletionAuthoritative = false,
                    )
                },
        )

    internal data class PreparedServicePrograms(
        val serviceKey: ServiceKey,
        val channelId: Long,
        val programs: List<Pair<ProgramRecord, ContentValues>>,
        val windows: List<ProgramPublishCoordinator.EpgUpdateWindow>,
        val verifiedEmptyActualPf: Boolean,
        val pfNotBroadcast: Boolean,
    )

    internal class PreparedProgramPublication(
        val services: List<PreparedServicePrograms>,
        val failures: List<Diagnostic>,
    )

    // 同じ公開入力の索引・妥当性確認・行投影を一つの準備処理に保つ。
    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("LongMethod", "MaxLineLength")
    internal fun prepareProgramPublication(
        programs: List<ProgramRecord>,
        windows: List<ProgramPublishCoordinator.EpgUpdateWindow>,
        verifiedEmptyServiceKeys: Set<ServiceKey> = emptySet(),
        indexedChannels: ExistingProgramChannelsResult.Success? = null,
        pfNotBroadcast: Set<ServiceKey> = emptySet(),
    ): PreparedProgramPublication {
        val failures = mutableListOf<Diagnostic>()
        val programsByService = programs.groupBy { it.serviceKey }
        val windowsByService = windows.groupBy { it.serviceKey }
        val targetKeys = programsByService.keys + windowsByService.keys + verifiedEmptyServiceKeys
        val indexed =
            indexedChannels ?: when (val result = existingProgramChannels(targetKeys, programs)) {
                is ExistingProgramChannelsResult.Success -> {
                    result
                }

                is ExistingProgramChannelsResult.Failure -> {
                    return PreparedProgramPublication(
                        emptyList(),
                        result.diagnostics.map { it.copy(operation = "program-channel-query") },
                    )
                }
            }
        val (channelIds, satelliteServices) = indexed
        val services =
            targetKeys.mapNotNull { key ->
                val channelId = channelIds[key]
                if (channelId == null) {
                    failures += Diagnostic(key, "program-channel-query", "program 登録対象 channel がありません")
                    return@mapNotNull null
                }
                val rows =
                    programsByService[key].orEmpty().mapNotNull row@{ source ->
                        val program = source.withRegisteredRatingProfile(satelliteServices)
                        validate(program)?.let {
                            failures += it
                            return@row null
                        }
                        val values =
                            programValues(
                                channelId,
                                program,
                                clearAbsentOptionalColumns =
                                    hasAuthoritativeOptionalColumnSnapshot(
                                        program,
                                        windowsByService[key].orEmpty(),
                                    ),
                            )
                        program to values
                    }
                if (failures.any { it.serviceKey == key }) {
                    null
                } else {
                    PreparedServicePrograms(
                        key,
                        channelId,
                        rows,
                        windowsByService[key].orEmpty(),
                        key in verifiedEmptyServiceKeys,
                        key in pfNotBroadcast,
                    )
                }
            }
        return PreparedProgramPublication(services, failures)
    }

    private fun ProgramRecord.hasOtherTransportRating(): Boolean =
        EpgSectionPolicy.isOtherTransport(source.tableId) && descriptors.parentalRatings.isNotEmpty()

    private fun ProgramRecord.withRegisteredRatingProfile(satelliteServices: Set<ServiceKey>): ProgramRecord {
        if (!hasOtherTransportRating()) return this
        val ratings =
            if (serviceKey in satelliteServices) {
                descriptors.parentalRatings.mapNotNull {
                    AribRatingMapper.toTvContentRatingString(
                        it,
                        AribRatingMapper.BroadcastProfile.BS_CS,
                    )
                }
            } else {
                emptyList()
            }
        return copy(contentRatings = ratings)
    }

    fun upsertProgramsForWindows(
        programs: List<ProgramRecord>,
        windows: List<ProgramPublishCoordinator.EpgUpdateWindow>,
    ): UpsertResult = upsertPreparedPrograms(prepareProgramPublication(programs, windows))

    internal fun upsertPreparedPrograms(
        publication: PreparedProgramPublication,
        videoOnly: Boolean = false,
    ): UpsertResult = synchronized(programWriteLock) { upsertPreparedProgramsLocked(publication, videoOnly) }

    // 同じ入力に対する分岐・項目写像を保持し、処理分割による状態の受け渡しを増やさない。
    // 同じ入力と資源寿命を扱う手順を一続きに確認できる形に保つ。
    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    // 候補の処理と入れ子の資源寿命を同じ手順内で確認できる構造を保つ。
    @Suppress("CyclomaticComplexMethod", "LongMethod", "MaxLineLength", "NestedBlockDepth")
    private fun upsertPreparedProgramsLocked(
        publication: PreparedProgramPublication,
        videoOnly: Boolean,
    ): UpsertResult {
        var inserted = 0
        var updated = 0
        var deleted = 0
        var skippedUnchanged = 0
        val failures = publication.failures.toMutableList()
        val genreDiagnostics = mutableListOf<GenreReadbackDiagnostic>()
        val succeededServiceKeys = linkedSetOf<ServiceKey>()
        val succeededActualPfServiceKeys = linkedSetOf<ServiceKey>()
        val storedActualScheduleServiceKeys = linkedSetOf<ServiceKey>()
        val committedDeletionWindows = linkedSetOf<ProgramPublishCoordinator.EpgUpdateWindow>()
        publication.services.forEach { service ->
            if (!programWriteAllowed()) return@forEach
            val serviceStartedAtNs = System.nanoTime()
            val serviceKey = service.serviceKey
            val channelId = service.channelId
            val failureCountBeforeService = failures.size
            val preparationFailed = publication.failures.any { it.serviceKey == serviceKey }
            var allProgramsStored = true
            var confirmedActualScheduleRows = 0
            val supplementalKeys = mutableSetOf<String>()
            val serviceWindows = service.windows
            if (!preparationFailed && service.programs.isEmpty() && serviceWindows.isEmpty()) {
                val existingPrograms = channelStore.indexExistingProgramsForService(channelId)
                if (existingPrograms.isFailure) {
                    failures += Diagnostic(serviceKey, "program-index-query", existingPrograms.exceptionOrNull()?.message.orEmpty())
                }
                // 完成した空EITでも区間を捏造しない。所有channelとProgram問い合わせだけを確認し、既存行を保持する。
            }
            val sortedPrograms = service.programs.sortedBy { it.first.startTimeMillis }
            val existingPrograms: Map<String, List<ExistingProgramIndexEntry>>? =
                if (sortedPrograms.isEmpty()) {
                    emptyMap()
                } else {
                    val guardStart =
                        sortedPrograms.minOf { (program, _) ->
                            reuseGuardStart(program.startTimeMillis)
                        }
                    val guardEnd =
                        sortedPrograms.maxOf { (program, _) ->
                            val programEnd = checkNotNull(checkedProgramEndTimeMillis(program))
                            reuseGuardEnd(programEnd)
                        }
                    val queryStartedAtNs = System.nanoTime()
                    val indexResult = channelStore.indexExistingProgramEntriesForWindow(channelId, guardStart, guardEnd)
                    val queryElapsedMs = TimeUnit.NANOSECONDS.toMillis(System.nanoTime() - queryStartedAtNs)
                    if (queryElapsedMs >= SLOW_PROVIDER_OPERATION_MS) {
                        Log.w(LogTags.TIS, "program index取得遅延 service=$serviceKey elapsedMs=$queryElapsedMs")
                    }
                    if (indexResult.isFailure) {
                        failures += Diagnostic(serviceKey, "program-index-query", indexResult.exceptionOrNull()?.message.orEmpty())
                        null
                    } else {
                        indexResult.getOrThrow()
                    }
                }
            if (existingPrograms != null) {
                data class PendingWrite(
                    val values: ContentValues,
                    val existingId: Long?,
                )
                val selection =
                    ProgramWriteSelection(sortedPrograms.map { it.first }, existingPrograms, serviceWindows, service.pfNotBroadcast)
                val publicationKeys = linkedSetOf<String>()
                val writes =
                    sortedPrograms.mapNotNull { (program, values) ->
                        val key = selection.keyOf(program)
                        if (!publicationKeys.add(key)) {
                            failures += Diagnostic(serviceKey, "program-batch", "同一publication内に重複program keyがあります key=$key")
                            return@mapNotNull null
                        }
                        val existingEntry = selection.matchingExistingEntry(program)
                        val sameOccurrence = existingEntry?.takeIf { it.startTimeMillis == program.startTimeMillis }
                        if (videoOnly) {
                            // 行の作成・削除はEIT公開が担う。映像属性だけで旧行を再生成しない。
                            val width = values.getAsInteger(TvContract.Programs.COLUMN_VIDEO_WIDTH)
                            val height = values.getAsInteger(TvContract.Programs.COLUMN_VIDEO_HEIGHT)
                            if (sameOccurrence == null || width == null || height == null) return@mapNotNull null
                            val video =
                                ContentValues().apply {
                                    put(TvContract.Programs.COLUMN_VIDEO_WIDTH, width)
                                    put(TvContract.Programs.COLUMN_VIDEO_HEIGHT, height)
                                }
                            if (sameOccurrence.values?.let { programValuesMatch(video, it) } == true) {
                                skippedUnchanged++
                                return@mapNotNull null
                            }
                            return@mapNotNull PendingWrite(video, sameOccurrence.programId)
                        }
                        val blocked = selection.blockedByPf(program, existingEntry)
                        val hasExtended =
                            program.descriptors.extendedTexts.isNotEmpty() || program.descriptors.extendedItems.isNotEmpty() ||
                                program.observedScheduleDetails.values.any {
                                    it.extendedTexts.isNotEmpty() || it.extendedItems.isNotEmpty()
                                }
                        val extendedSchedule = EpgSectionPolicy.isExtendedSchedule(program.source.tableId)
                        val detailOnly = blocked || extendedSchedule
                        if (blocked) allProgramsStored = false
                        val missingDetailTarget = sameOccurrence == null && (blocked || existingEntry != null)
                        val mayRemoveDetails = sameOccurrence != null && (extendedSchedule || program.observedScheduleDetails.isNotEmpty())
                        val skipDetail = detailOnly && ((!hasExtended && !mayRemoveDetails) || missingDetailTarget)
                        if (skipDetail) {
                            if (hasExtended || !extendedSchedule) allProgramsStored = false
                            return@mapNotNull null
                        }
                        val oldValues = sameOccurrence?.values
                        val oldData = oldValues?.getAsByteArray(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA)
                        val encoded =
                            when (
                                val result =
                                    ProviderDataBridge.buildProgramProviderData(
                                        program,
                                        oldData,
                                        updateOnlyExtended = detailOnly && oldData != null,
                                        retainMissingShortEvents =
                                            !values.containsKey(TvContract.Programs.COLUMN_TITLE) &&
                                                !values.containsKey(TvContract.Programs.COLUMN_SHORT_DESCRIPTION),
                                    )
                            ) {
                                is ProviderDataBridge.Success -> {
                                    result
                                }

                                is ProviderDataBridge.Failure -> {
                                    failures +=
                                        Diagnostic(serviceKey, "program-provider-data", "${result.errorCode}: ${result.errorMessage}")
                                    return@mapNotNull null
                                }
                            }
                        if (!blocked && program.source.tableId != EIT_PF_ACTUAL) supplementalKeys += key
                        val writeValues = if (oldData != null && detailOnly) ContentValues() else ContentValues(values)
                        writeValues.put(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA, encoded.bytes)
                        encoded.descriptionMerge
                            ?.render(oldValues?.getAsString(TvContract.Programs.COLUMN_LONG_DESCRIPTION))
                            ?.let {
                                if (it.isBlank()) {
                                    writeValues.putNull(TvContract.Programs.COLUMN_LONG_DESCRIPTION)
                                } else {
                                    writeValues.put(TvContract.Programs.COLUMN_LONG_DESCRIPTION, it)
                                }
                            }
                        if (!blocked && program.source.tableId == EpgSectionPolicy.SCHEDULE_ACTUAL_FIRST) {
                            confirmedActualScheduleRows++
                        }
                        // Provider通知後も実際の保存値が同じなら再書込みせず、自己通知の連鎖を止める。
                        if (existingEntry?.values?.let { programValuesMatch(writeValues, it) } == true) {
                            skippedUnchanged++
                            return@mapNotNull null
                        }
                        PendingWrite(writeValues, existingEntry?.programId)
                    }
                if (programWriteAllowed() && failures.size == failureCountBeforeService) {
                    val batchStartedAtNs = System.nanoTime()
                    val batch =
                        channelStore.upsertProgramsBatch(
                            writes.map { ProgramUpsertRequest(it.existingId, it.values) },
                        )
                    val batchElapsedMs = TimeUnit.NANOSECONDS.toMillis(System.nanoTime() - batchStartedAtNs)
                    if (batchElapsedMs >= SLOW_PROVIDER_OPERATION_MS) {
                        Log.w(LogTags.TIS, "program batch更新遅延 service=$serviceKey writes=${writes.size} elapsedMs=$batchElapsedMs")
                    }
                    if (batch.isFailure) {
                        val operation =
                            when {
                                writes.all { it.existingId == null } -> "program-insert"
                                writes.all { it.existingId != null } -> "program-update"
                                else -> "program-batch"
                            }
                        failures += Diagnostic(serviceKey, operation, batch.exceptionOrNull()?.message.orEmpty())
                    } else {
                        val outcomes = batch.getOrThrow()
                        if (outcomes.size != writes.size) {
                            failures += Diagnostic(serviceKey, "program-batch", "provider batch結果数が一致しません")
                        } else {
                            val genreTargets = linkedMapOf<Long, ContentValues>()
                            writes.zip(outcomes).forEach { (write, outcome) ->
                                val programId = outcome.programId
                                if (programId == null) {
                                    failures +=
                                        Diagnostic(
                                            serviceKey,
                                            if (write.existingId == null) "program-insert" else "program-update",
                                            "provider batchが対象rowを確定できませんでした",
                                        )
                                } else {
                                    if (write.existingId == null) {
                                        inserted++
                                    } else {
                                        updated++
                                    }
                                    if (!videoOnly) genreTargets[programId] = write.values
                                }
                            }
                            if (genreTargets.isNotEmpty() && programWriteAllowed()) {
                                val readback = channelStore.readCanonicalGenres(channelId, genreTargets.keys)
                                genreTargets.forEach { (programId, values) ->
                                    val directlySet = values.getAsString(TvContract.Programs.COLUMN_CANONICAL_GENRE)
                                    genreDiagnostics +=
                                        GenreReadbackDiagnostic(
                                            serviceKey,
                                            programId,
                                            directlySet,
                                            readback.getOrNull()?.get(programId),
                                            readback.exceptionOrNull()?.message,
                                        )
                                }
                            }
                        }
                    }
                }
            }
            if (!preparationFailed && failures.size == failureCountBeforeService) {
                serviceWindows.filter { it.deletionAuthoritative }.forEach windowLoop@{ window ->
                    if (!programWriteAllowed()) return@windowLoop
                    val deleteResult =
                        channelStore.deleteObsoletePrograms(
                            channelId,
                            window.validProgramKeys + supplementalKeys,
                            window.windowStartMs,
                            window.windowEndMs,
                        )
                    if (deleteResult.isFailure) {
                        failures += Diagnostic(serviceKey, "program-delete-obsolete", deleteResult.exceptionOrNull()?.message.orEmpty())
                    } else {
                        deleted += deleteResult.getOrNull() ?: 0
                        committedDeletionWindows += window
                    }
                }
            }
            if (programWriteAllowed() && !preparationFailed && failures.size == failureCountBeforeService) {
                if (allProgramsStored) succeededServiceKeys += serviceKey
                if (confirmedActualScheduleRows > 0 &&
                    confirmedActualScheduleRows ==
                    sortedPrograms.count { it.first.source.tableId == EpgSectionPolicy.SCHEDULE_ACTUAL_FIRST }
                ) {
                    storedActualScheduleServiceKeys += serviceKey
                }
                if (service.verifiedEmptyActualPf || serviceWindows.any { it.deletionAuthoritative } ||
                    sortedPrograms.any { it.first.source.tableId == EIT_PF_ACTUAL }
                ) {
                    succeededActualPfServiceKeys += serviceKey
                }
            }
            val serviceElapsedMs = TimeUnit.NANOSECONDS.toMillis(System.nanoTime() - serviceStartedAtNs)
            if (serviceElapsedMs >= SLOW_PROVIDER_OPERATION_MS) {
                Log.w(LogTags.TIS, "programサービス処理遅延 service=$serviceKey count=${service.programs.size} elapsedMs=$serviceElapsedMs")
            }
        }
        Log.i(LogTags.TIS, "program登録結果 inputId=$inputId inserted=$inserted updated=$updated deleted=$deleted failures=${failures.size}")
        return UpsertResult(
            inserted,
            updated,
            failures,
            deleted = deleted,
            skippedUnchanged = skippedUnchanged,
            succeededServiceKeys = succeededServiceKeys,
            succeededActualPfServiceKeys = succeededActualPfServiceKeys,
            storedActualScheduleServiceKeys = storedActualScheduleServiceKeys,
            genreDiagnostics = genreDiagnostics,
            committedDeletionWindows = committedDeletionWindows,
        )
    }

    sealed class ExistingProgramChannelsResult {
        data class Success(
            val channelIds: Map<ServiceKey, Long>,
            val satelliteServices: Set<ServiceKey>,
        ) : ExistingProgramChannelsResult()

        data class Failure(
            val diagnostics: List<Diagnostic>,
        ) : ExistingProgramChannelsResult()
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    internal fun existingProgramChannels(
        keys: Set<ServiceKey>,
        programs: List<ProgramRecord>,
    ): ExistingProgramChannelsResult {
        val satelliteServices = if (programs.any { it.hasOtherTransportRating() }) mutableSetOf<ServiceKey>() else null
        val indexed = channelStore.indexExistingChannelIds(keys, satelliteServices)
        return if (indexed.isSuccess) {
            ExistingProgramChannelsResult.Success(indexed.getOrThrow(), satelliteServices.orEmpty())
        } else {
            val message = indexed.exceptionOrNull()?.message.orEmpty()
            ExistingProgramChannelsResult.Failure(keys.map { key -> Diagnostic(key, "channel-query", message) })
        }
    }

    fun existingChannelsResult(): Result<List<ChannelRecord>> =
        channelStore
            .listExistingChannels()
            .onFailure { error -> Log.w(LogTags.TIS, "既存channel復元に失敗しました inputId=$inputId", error) }

    // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
    @Suppress("MagicNumber")
    private fun validate(channel: ChannelRecord): Diagnostic? {
        val key = channel.serviceKey
        return when {
            key.serviceId !in 1..0xffff -> {
                Diagnostic(key, "validate", "不正な service_id=${key.serviceId}")
            }

            key.transportStreamId !in 0..0xffff -> {
                Diagnostic(key, "validate", "不正な transport_stream_id=${key.transportStreamId}")
            }

            key.originalNetworkId !in 0..0xffff -> {
                Diagnostic(key, "validate", "不正な original_network_id=${key.originalNetworkId}")
            }

            channel.deliverySystem != ChannelRecord.DELIVERY_SYSTEM_ISDB_T &&
                channel.deliverySystem != ChannelRecord.DELIVERY_SYSTEM_ISDB_S -> {
                Diagnostic(
                    key,
                    "validate",
                    "対象外 deliverySystem=${channel.deliverySystem}",
                )
            }

            inputId.isBlank() -> {
                Diagnostic(key, "validate", "inputId が空です")
            }

            else -> {
                null
            }
        }
    }

    // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MagicNumber", "MaxLineLength")
    private fun validate(program: ProgramRecord): Diagnostic? =
        when {
            program.eventId !in 0..0xffff -> Diagnostic(program.serviceKey, "program-validate", "不正な eventId=${program.eventId}")
            program.startTimeMillis <= 0L -> Diagnostic(program.serviceKey, "program-validate", "不正な start=${program.startTimeMillis}")
            program.durationMillis <= 0L -> Diagnostic(program.serviceKey, "program-validate", "不正な duration=${program.durationMillis}")
            checkedProgramEndTimeMillis(program) == null -> Diagnostic(program.serviceKey, "program-validate", "番組時刻が overflow しました")
            else -> null
        }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    private fun channelValues(
        channel: ChannelRecord,
        providerData: ByteArray,
    ): ContentValues =
        ContentValues().apply {
            put(TvContract.Channels.COLUMN_INPUT_ID, inputId)
            put(TvContract.Channels.COLUMN_TYPE, channelType(channel))
            put(TvContract.Channels.COLUMN_SERVICE_TYPE, channel.serviceType.toString())
            put(TvContract.Channels.COLUMN_DISPLAY_NUMBER, channel.displayNumber.ifBlank { channel.serviceKey.serviceId.toString() })
            put(TvContract.Channels.COLUMN_DISPLAY_NAME, channel.displayName.ifBlank { fallbackName(channel.serviceKey) })
            put(TvContract.Channels.COLUMN_ORIGINAL_NETWORK_ID, channel.serviceKey.originalNetworkId)
            put(TvContract.Channels.COLUMN_TRANSPORT_STREAM_ID, channel.serviceKey.transportStreamId)
            put(TvContract.Channels.COLUMN_SERVICE_ID, channel.serviceKey.serviceId)
            put(TvContract.Channels.COLUMN_SEARCHABLE, 1)
            put(
                TvContract.Channels.COLUMN_INTERNAL_PROVIDER_FLAG1,
                if (channel.partialReception) 0L else INITIAL_BROWSABLE_PENDING,
            )
            put(TvContract.Channels.COLUMN_INTERNAL_PROVIDER_DATA, providerData)
        }

    // 同じ入力に対する分岐・項目写像を保持し、処理分割による状態の受け渡しを増やさない。
    // 同じ入力と資源寿命を扱う手順を一続きに確認できる形に保つ。
    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    // 動的な引数列を既存の可変長APIへ渡すため、一時配列のコピーを許容する。
    // 現行mapperの明示写像値をencodeする。未制約のProgramRecord値域は設計上の逸脱許可対象。
    @Suppress("AndroidLintWrongConstant", "CyclomaticComplexMethod", "LongMethod", "MaxLineLength", "SpreadOperator")
    internal fun programValues(
        channelId: Long,
        program: ProgramRecord,
        clearAbsentOptionalColumns: Boolean,
    ): ContentValues =
        ContentValues().apply {
            put(TvContract.Programs.COLUMN_CHANNEL_ID, channelId)
            // 短形式記述子が明示する空欄を反映し、未受信の列は部分更新で維持する。
            val shortEvent =
                program.descriptors.shortEvents
                    .firstOrNull()
                    ?.takeIf { it.parseStatus == SiParseStatus.OK }
            if (program.title.isBlank()) {
                if (clearAbsentOptionalColumns || shortEvent?.title?.isEmpty() == true) putNull(TvContract.Programs.COLUMN_TITLE)
            } else {
                put(TvContract.Programs.COLUMN_TITLE, program.title)
            }
            put(TvContract.Programs.COLUMN_EVENT_ID, program.eventId)
            put(TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS, program.startTimeMillis)
            put(TvContract.Programs.COLUMN_END_TIME_UTC_MILLIS, Math.addExact(program.startTimeMillis, program.durationMillis))
            if (program.shortDescription.isBlank()) {
                if (clearAbsentOptionalColumns || shortEvent?.text?.isEmpty() == true) putNull(TvContract.Programs.COLUMN_SHORT_DESCRIPTION)
            } else {
                put(TvContract.Programs.COLUMN_SHORT_DESCRIPTION, program.shortDescription)
            }
            if (program.description.isBlank()) {
                if (clearAbsentOptionalColumns) putNull(TvContract.Programs.COLUMN_LONG_DESCRIPTION)
            } else {
                put(TvContract.Programs.COLUMN_LONG_DESCRIPTION, program.description)
            }
            val videoWidth = program.videoWidth?.takeIf { it > 0 }
            val videoHeight = program.videoHeight?.takeIf { it > 0 }
            if (videoWidth != null && videoHeight != null) {
                put(TvContract.Programs.COLUMN_VIDEO_WIDTH, videoWidth)
                put(TvContract.Programs.COLUMN_VIDEO_HEIGHT, videoHeight)
            } else if (clearAbsentOptionalColumns) {
                putNull(TvContract.Programs.COLUMN_VIDEO_WIDTH)
                putNull(TvContract.Programs.COLUMN_VIDEO_HEIGHT)
            }
            val audioLanguages =
                program.descriptors.components.audio
                    .asSequence()
                    .flatMap { sequenceOf(it.language, it.secondLanguage) }
                    .mapNotNull(LanguageCodeNormalizer::normalizeForTvTrackLanguage)
                    .distinct()
                    .toList()
            if (audioLanguages.isEmpty() && clearAbsentOptionalColumns) {
                putNull(TvContract.Programs.COLUMN_AUDIO_LANGUAGE)
            } else if (audioLanguages.isNotEmpty()) {
                put(TvContract.Programs.COLUMN_AUDIO_LANGUAGE, audioLanguages.joinToString(","))
            }
            if (program.descriptors.broadcastGenre.isNullOrBlank()) {
                if (clearAbsentOptionalColumns) putNull(TvContract.Programs.COLUMN_BROADCAST_GENRE)
            } else {
                put(TvContract.Programs.COLUMN_BROADCAST_GENRE, TvContract.Programs.Genres.encode(program.descriptors.broadcastGenre))
            }
            val canonicalGenres = program.canonicalGenres.distinct().sorted()
            if (canonicalGenres.isEmpty()) {
                if (clearAbsentOptionalColumns) putNull(TvContract.Programs.COLUMN_CANONICAL_GENRE)
            } else {
                put(TvContract.Programs.COLUMN_CANONICAL_GENRE, TvContract.Programs.Genres.encode(*canonicalGenres.toTypedArray()))
            }
            if (program.contentRatings.isEmpty()) {
                if (clearAbsentOptionalColumns) putNull(TvContract.Programs.COLUMN_CONTENT_RATING)
            } else {
                put(
                    TvContract.Programs.COLUMN_CONTENT_RATING,
                    program.contentRatings
                        .distinct()
                        .sorted()
                        .joinToString(","),
                )
            }
            when (val scrambled = program.descriptors.scrambled) {
                null -> if (clearAbsentOptionalColumns) putNull(COLUMN_SCRAMBLED)
                else -> put(COLUMN_SCRAMBLED, if (scrambled) 1 else 0)
            }
            putSeriesColumns(program, clearAbsentOptionalColumns)
        }

    private fun ContentValues.putSeriesColumns(
        program: ProgramRecord,
        clearAbsentOptionalColumns: Boolean,
    ) {
        val candidateSeriesIds =
            program.descriptors.seriesCandidates
                .asSequence()
                .filter { it.parseStatus == SiParseStatus.OK }
                .mapNotNull { it.seriesId }
                .distinct()
                .toList()
        val singleSeriesId = program.descriptors.series?.seriesId ?: candidateSeriesIds.singleOrNull()
        when {
            candidateSeriesIds.size > 1 -> {
                if (clearAbsentOptionalColumns) putNull(COLUMN_SERIES_ID)
                put(COLUMN_MULTI_SERIES_ID, candidateSeriesIds.joinToString(","))
            }

            singleSeriesId != null -> {
                put(COLUMN_SERIES_ID, singleSeriesId)
                if (clearAbsentOptionalColumns) putNull(COLUMN_MULTI_SERIES_ID)
            }

            clearAbsentOptionalColumns -> {
                putNull(COLUMN_SERIES_ID)
                putNull(COLUMN_MULTI_SERIES_ID)
            }
        }

        val episodeNumber = program.descriptors.series?.episodeNumber
        if (episodeNumber == null || episodeNumber <= 0) {
            if (clearAbsentOptionalColumns) putNull(COLUMN_EPISODE_DISPLAY_NUMBER)
        } else {
            put(COLUMN_EPISODE_DISPLAY_NUMBER, episodeNumber.toString())
        }
    }

    // 公開処理と公開前の視聴制限判定で、同じProgram行選択・p/f優先規則を使う。
    private inner class ProgramWriteSelection(
        programs: List<ProgramRecord>,
        private val existingPrograms: Map<String, List<ExistingProgramIndexEntry>>,
        serviceWindows: List<ProgramPublishCoordinator.EpgUpdateWindow>,
        pfNotBroadcast: Boolean,
    ) {
        private val incomingPf =
            programs.filter { it.source.tableId in EIT_PF_ACTUAL..EpgSectionPolicy.PF_OTHER }
        private val pfKeys = incomingPf.associate { it.eventId to programIdentity(it) }

        fun matchingExistingEntry(program: ProgramRecord): ExistingProgramIndexEntry? {
            val programEnd = checkNotNull(checkedProgramEndTimeMillis(program))
            val guardStart = reuseGuardStart(program.startTimeMillis)
            val guardEnd = reuseGuardEnd(programEnd)
            return existingPrograms[keyOf(program)]
                .orEmpty()
                .filter { it.endTimeMillis > guardStart && it.startTimeMillis < guardEnd }
                .maxByOrNull { it.programId }
        }

        private val existingPfRows =
            existingPrograms.flatMap { (key, entries) ->
                entries.filter { entry ->
                    !pfNotBroadcast && entry.sourceTableId in EIT_PF_ACTUAL..EpgSectionPolicy.PF_OTHER &&
                        serviceWindows.none { window ->
                            window.deletionAuthoritative && key !in window.validProgramKeys &&
                                entry.startTimeMillis < window.windowEndMs && window.windowStartMs < entry.endTimeMillis
                        }
                }
            }

        private fun blockedByPf(
            program: ProgramRecord,
            existingEntry: ExistingProgramIndexEntry?,
            rows: List<ExistingProgramIndexEntry>,
        ): Boolean {
            val programEnd = checkNotNull(checkedProgramEndTimeMillis(program))
            return rows.any { row ->
                row.sourceTableId < program.source.tableId &&
                    (
                        row.programId == existingEntry?.programId ||
                            (row.startTimeMillis < programEnd && program.startTimeMillis < row.endTimeMillis)
                    )
            } ||
                incomingPf.any { other ->
                    other.source.tableId < program.source.tableId && other.startTimeMillis < programEnd &&
                        program.startTimeMillis < checkNotNull(checkedProgramEndTimeMillis(other))
                }
        }

        // 同じ公開で更新できる既存p/f行だけ、旧区間の保護から外す。上位p/fが妨げる行は保持する。
        private val replacedPfRowIds =
            incomingPf
                .mapNotNull { program ->
                    val entry = matchingExistingEntry(program) ?: return@mapNotNull null
                    entry
                        .takeIf {
                            it.sourceTableId in EIT_PF_ACTUAL..EpgSectionPolicy.PF_OTHER &&
                                !blockedByPf(program, entry, existingPfRows)
                        }?.programId
                }.toSet()
        private val pfRows = existingPfRows.filterNot { it.programId in replacedPfRowIds }

        fun keyOf(program: ProgramRecord): String = pfKeys[program.eventId] ?: programIdentity(program)

        fun blockedByPf(
            program: ProgramRecord,
            existingEntry: ExistingProgramIndexEntry?,
        ): Boolean = blockedByPf(program, existingEntry, pfRows)
    }

    internal data class ScheduleRatingPreview(
        val targetId: Long?,
        val ratings: List<TvContentRating>,
    )

    internal data class ScheduleUpdatePreview(
        val targetId: Long?,
        val successors: List<ScheduleRatingPreview?>,
    )

    // 視聴制御は対象候補とp/fの行選択だけを行い、番組のContentValues投影を実行しない。
    // 独立した既存入力を明示し、引数数だけを理由に別の状態保持型を導入しない。
    @Suppress("ReturnCount", "MaxLineLength", "LongParameterList")
    internal fun previewScheduleUpdate(
        channelId: Long,
        candidate: ProgramRecord,
        successors: List<ProgramRecord?>,
        programs: List<ProgramRecord>,
        windows: List<ProgramPublishCoordinator.EpgUpdateWindow>,
        pfNotBroadcast: Boolean,
    ): Result<ScheduleUpdatePreview> {
        val indexed = existingProgramChannels(setOf(candidate.serviceKey), programs)
        if (indexed is ExistingProgramChannelsResult.Failure) {
            return Result.failure(IllegalStateException(indexed.diagnostics.toString()))
        }
        val channels = indexed as ExistingProgramChannelsResult.Success
        if (channels.channelIds[candidate.serviceKey] != channelId || programs.any { validate(it) != null }) {
            return Result.success(ScheduleUpdatePreview(null, successors.map { null }))
        }
        val ranges =
            EpgPublicationPolicy.mergeAdjacentBounds(
                programs.map { reuseGuardStart(it.startTimeMillis) to reuseGuardEnd(checkNotNull(checkedProgramEndTimeMillis(it))) },
            )
        return runCatching {
            val existing =
                ranges
                    .flatMap { (start, end) ->
                        channelStore.indexExistingProgramEntriesForWindow(channelId, start, end).getOrThrow().entries
                    }.groupBy({ it.key }, { it.value })
                    .mapValues { (_, entries) -> entries.flatten().distinctBy { it.programId } }
            val selection = ProgramWriteSelection(programs, existing, windows, pfNotBroadcast)
            if (programs.distinctBy(selection::keyOf).size != programs.size) {
                ScheduleUpdatePreview(null, successors.map { null })
            } else {
                val target = selection.matchingExistingEntry(candidate)?.takeUnless { selection.blockedByPf(candidate, it) }
                val previews =
                    successors.map { successor ->
                        val entry = successor?.let(selection::matchingExistingEntry)
                        if (successor == null || selection.blockedByPf(successor, entry)) {
                            null
                        } else {
                            val registered = successor.withRegisteredRatingProfile(channels.satelliteServices)
                            val ratings =
                                effectiveProgramRatings(registered, entry, windows)
                            ScheduleRatingPreview(entry?.programId, ratings)
                        }
                    }
                ScheduleUpdatePreview(target?.programId, previews)
            }
        }
    }

    private fun effectiveProgramRatings(
        program: ProgramRecord,
        entry: ExistingProgramIndexEntry?,
        windows: List<ProgramPublishCoordinator.EpgUpdateWindow>,
    ): List<TvContentRating> =
        if (program.contentRatings.isNotEmpty() || hasAuthoritativeOptionalColumnSnapshot(program, windows)) {
            program.contentRatings.mapNotNull(AribRatingMapper::parseFlattened)
        } else {
            AribRatingMapper.parseFlattenedList(
                entry?.let { checkNotNull(it.values).getAsString(TvContract.Programs.COLUMN_CONTENT_RATING) },
            )
        }

    private fun hasAuthoritativeOptionalColumnSnapshot(
        program: ProgramRecord,
        windows: List<ProgramPublishCoordinator.EpgUpdateWindow>,
    ): Boolean {
        val programEnd = checkedProgramEndTimeMillis(program) ?: return false
        val key = programIdentity(program)
        return windows.any { it.authorizesProgram(key, program.startTimeMillis, programEnd) }
    }

    private fun programIdentity(program: ProgramRecord): String = ProviderDataBridge.buildProgramKey(program)

    private fun checkedProgramEndTimeMillis(program: ProgramRecord): Long? =
        runCatching { Math.addExact(program.startTimeMillis, program.durationMillis) }.getOrNull()

    // 同じ状態・境界を扱う操作群を一つの所有者に保つ。
    @Suppress("TooManyFunctions")
    companion object {
        // 同一プロセスの複数Writerで既存行照会からupsert・削除までを直列化する。
        private val programWriteLock = Any()
        private const val EIT_PF_ACTUAL = 0x4e
        private const val PROGRAM_PROVIDER_BATCH_SIZE = 64
        private const val SLOW_PROVIDER_OPERATION_MS = 5_000L

        // 公開推奨値は既にtransaction buffer上限より安全に小さいrequest予算である。
        // 実Binder容量・現在空き容量の取得値ではない。
        @Suppress("MagicNumber", "LongMethod")
        internal fun programOperationBatches(
            operations: List<ContentProviderOperation>,
            attributionSource: AttributionSource,
            suggestedMaxIpcSizeBytes: Int = IBinder.getSuggestedMaxIpcSizeBytes(),
        ): List<List<ContentProviderOperation>> {
            if (operations.isEmpty()) return emptyList()
            check(suggestedMaxIpcSizeBytes > 0) { "TvProviderの推奨IPCサイズが不正です suggested=$suggestedMaxIpcSizeBytes" }
            val parcel = Parcel.obtain()
            try {
                // Android 15 ContentProviderProxy.applyBatchと同じrequest envelopeを計測する。
                parcel.writeInterfaceToken("android.content.IContentProvider")
                attributionSource.writeToParcel(parcel, 0)
                parcel.writeString(TvContract.AUTHORITY)
                parcel.writeInt(0)
                val headerBytes = parcel.dataSize()
                val batches = mutableListOf<List<ContentProviderOperation>>()
                var batch = mutableListOf<ContentProviderOperation>()
                for (operation in operations) {
                    val previousBytes = parcel.dataSize()
                    operation.writeToParcel(parcel, 0)
                    val singleBytes = headerBytes.toLong() + parcel.dataSize() - previousBytes
                    check(singleBytes <= suggestedMaxIpcSizeBytes) {
                        "単一Program operationがIPC予算を超えます bytes=$singleBytes budget=$suggestedMaxIpcSizeBytes"
                    }
                    if (batch.isNotEmpty() &&
                        (batch.size == PROGRAM_PROVIDER_BATCH_SIZE || parcel.dataSize() > suggestedMaxIpcSizeBytes)
                    ) {
                        batches += batch
                        batch = mutableListOf()
                        parcel.setDataSize(headerBytes)
                        parcel.setDataPosition(headerBytes)
                        operation.writeToParcel(parcel, 0)
                    }
                    batch += operation
                }
                if (batch.isNotEmpty()) batches += batch
                return batches
            } finally {
                parcel.recycle()
            }
        }

        /**
         * テスト専用 assertion 用に維持する フィールド 名。本番 provider-data は
         * ProviderDataBridge / Rust だけが生成・正規化する。
         */
        const val PROGRAM_KEY_FIELD = "programKey"
        internal const val EVENT_ID_REUSE_GUARD_MS = 24L * 60L * 60L * 1_000L

        internal fun reuseGuardStart(start: Long): Long =
            runCatching { Math.subtractExact(start, EVENT_ID_REUSE_GUARD_MS) }.getOrDefault(Long.MIN_VALUE)

        internal fun reuseGuardEnd(end: Long): Long =
            runCatching { Math.addExact(end, EVENT_ID_REUSE_GUARD_MS) }.getOrDefault(Long.MAX_VALUE)

        private const val INITIAL_BROWSABLE_PENDING = 1L
        const val COLUMN_SCRAMBLED = "scrambled"
        const val COLUMN_SERIES_ID = "series_id"
        const val COLUMN_MULTI_SERIES_ID = "multi_series_id"
        const val COLUMN_EPISODE_DISPLAY_NUMBER = "episode_display_number"
        private val PROGRAM_VALUE_COLUMNS =
            listOf(
                TvContract.Programs.COLUMN_CHANNEL_ID,
                TvContract.Programs.COLUMN_TITLE,
                TvContract.Programs.COLUMN_EPISODE_TITLE,
                TvContract.Programs.COLUMN_EVENT_ID,
                TvContract.Programs.COLUMN_SHORT_DESCRIPTION,
                TvContract.Programs.COLUMN_LONG_DESCRIPTION,
                TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS,
                TvContract.Programs.COLUMN_END_TIME_UTC_MILLIS,
                TvContract.Programs.COLUMN_AUDIO_LANGUAGE,
                TvContract.Programs.COLUMN_VIDEO_WIDTH,
                TvContract.Programs.COLUMN_VIDEO_HEIGHT,
                TvContract.Programs.COLUMN_BROADCAST_GENRE,
                TvContract.Programs.COLUMN_CANONICAL_GENRE,
                TvContract.Programs.COLUMN_CONTENT_RATING,
                COLUMN_SCRAMBLED,
                COLUMN_SERIES_ID,
                COLUMN_MULTI_SERIES_ID,
                COLUMN_EPISODE_DISPLAY_NUMBER,
                TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA,
            )

        fun parseProgramKey(providerData: ByteArray?): String? = ProviderDataBridge.extractProgramKey(providerData)

        internal fun shouldDeleteOwnedObsoleteProgramRow(
            ownerPackage: String?,
            ownPackage: String,
            programKey: String?,
            validProgramKeys: Set<String>,
        ): Boolean = ownerPackage == ownPackage && (programKey == null || programKey !in validProgramKeys)

        internal fun programValuesMatch(
            expected: ContentValues,
            actual: ContentValues,
        ): Boolean =
            expected.keySet().all { column ->
                val value = expected.get(column)
                if (value is ByteArray) {
                    actual.getAsByteArray(column)?.contentEquals(value) == true
                } else {
                    expected.getAsString(column) == actual.getAsString(column)
                }
            }
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    private fun fallbackName(key: ServiceKey): String = "service-${key.originalNetworkId}-${key.transportStreamId}-${key.serviceId}"

    private fun channelType(channel: ChannelRecord): String =
        when {
            channel.deliverySystem == ChannelRecord.DELIVERY_SYSTEM_ISDB_T && channel.partialReception -> {
                TvContract.Channels.TYPE_1SEG
            }

            channel.deliverySystem == ChannelRecord.DELIVERY_SYSTEM_ISDB_T -> {
                TvContract.Channels.TYPE_ISDB_T
            }

            channel.deliverySystem == ChannelRecord.DELIVERY_SYSTEM_ISDB_S -> {
                TvContract.Channels.TYPE_ISDB_S
            }

            else -> {
                TvContract.Channels.TYPE_OTHER
            }
        }

    // 同じ状態・境界を扱う操作群を一つの所有者に保つ。
    @Suppress("TooManyFunctions")
    private class AndroidTvProviderChannelStore(
        private val context: Context,
        private val inputId: String,
        private val programWriteAllowed: () -> Boolean,
    ) : ChannelStore {
        private companion object {
            const val CHANNEL_ID_COLUMN_INDEX = 0
            const val ORIGINAL_NETWORK_ID_COLUMN_INDEX = 1
            const val TRANSPORT_STREAM_ID_COLUMN_INDEX = 2
            const val SERVICE_ID_COLUMN_INDEX = 3
            const val INITIAL_BROWSABLE_PENDING_COLUMN_INDEX = 4
            const val PROGRAM_ID_COLUMN_INDEX = 0
            const val PROGRAM_PROVIDER_DATA_COLUMN_INDEX = 1
            const val PROGRAM_START_TIME_COLUMN_INDEX = 2
            const val PROGRAM_END_TIME_COLUMN_INDEX = 3
        }

        override fun indexExistingChannelIds(
            keys: Set<ServiceKey>,
            satelliteServices: MutableSet<ServiceKey>?,
        ): Result<Map<ServiceKey, Long>> =
            runCatching {
                if (keys.isEmpty()) return@runCatching emptyMap()
                val projection =
                    arrayOf(
                        TvContract.Channels._ID,
                        TvContract.Channels.COLUMN_ORIGINAL_NETWORK_ID,
                        TvContract.Channels.COLUMN_TRANSPORT_STREAM_ID,
                        TvContract.Channels.COLUMN_SERVICE_ID,
                    ).let { if (satelliteServices == null) it else it + TvContract.Channels.COLUMN_TYPE }
                val wanted = keys.toHashSet()
                val out = linkedMapOf<ServiceKey, Long>()
                val cursor =
                    context.contentResolver.query(
                        TvContract.buildChannelsUriForInput(inputId),
                        projection,
                        null,
                        null,
                        null,
                    ) ?: error("TvProviderのチャンネル索引照会がnull cursorを返しました")
                cursor.use { rows ->
                    while (rows.moveToNext()) {
                        val key =
                            ServiceKey(
                                rows.getInt(ORIGINAL_NETWORK_ID_COLUMN_INDEX),
                                rows.getInt(TRANSPORT_STREAM_ID_COLUMN_INDEX),
                                rows.getInt(SERVICE_ID_COLUMN_INDEX),
                            )
                        if (key in wanted) {
                            out[key] = rows.getLong(CHANNEL_ID_COLUMN_INDEX)
                            if (satelliteServices != null &&
                                rows.getString(rows.getColumnIndexOrThrow(TvContract.Channels.COLUMN_TYPE)) ==
                                TvContract.Channels.TYPE_ISDB_S
                            ) {
                                satelliteServices.add(key)
                            }
                        }
                    }
                }
                out
            }

        override fun indexInitialBrowsablePendingChannelIds(keys: Set<ServiceKey>): Result<Map<ServiceKey, Long>> =
            runCatching {
                if (keys.isEmpty()) return@runCatching emptyMap()
                val projection =
                    arrayOf(
                        TvContract.Channels._ID,
                        TvContract.Channels.COLUMN_ORIGINAL_NETWORK_ID,
                        TvContract.Channels.COLUMN_TRANSPORT_STREAM_ID,
                        TvContract.Channels.COLUMN_SERVICE_ID,
                        TvContract.Channels.COLUMN_INTERNAL_PROVIDER_FLAG1,
                    )
                val wanted = keys.toHashSet()
                val out = linkedMapOf<ServiceKey, Long>()
                val cursor =
                    context.contentResolver.query(
                        TvContract.buildChannelsUriForInput(inputId),
                        projection,
                        null,
                        null,
                        null,
                    ) ?: error("TvProvider channel visibility queryがnull cursorを返しました")
                cursor.use { rows ->
                    while (rows.moveToNext()) {
                        val key =
                            ServiceKey(
                                rows.getInt(ORIGINAL_NETWORK_ID_COLUMN_INDEX),
                                rows.getInt(TRANSPORT_STREAM_ID_COLUMN_INDEX),
                                rows.getInt(SERVICE_ID_COLUMN_INDEX),
                            )
                        if (
                            key in wanted &&
                            rows.getLong(INITIAL_BROWSABLE_PENDING_COLUMN_INDEX) == INITIAL_BROWSABLE_PENDING
                        ) {
                            out[key] = rows.getLong(CHANNEL_ID_COLUMN_INDEX)
                        }
                    }
                }
                out
            }

        override fun insertChannel(values: ContentValues): Result<Long?> =
            runCatching {
                val uri: Uri? = context.contentResolver.insert(TvContract.Channels.CONTENT_URI, values)
                uri?.let { ContentUris.parseId(it) }
            }

        // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
        @Suppress("MaxLineLength")
        override fun updateChannel(
            channelId: Long,
            values: ContentValues,
        ): Result<Int> =
            runCatching {
                context.contentResolver.update(ContentUris.withAppendedId(TvContract.Channels.CONTENT_URI, channelId), values, null, null)
            }

        override fun commitInitialBrowsable(channelIds: Set<Long>): Result<Int> =
            runCatching {
                if (channelIds.isEmpty()) return@runCatching 0
                val values =
                    ContentValues().apply {
                        put(TvContract.Channels.COLUMN_BROWSABLE, 1)
                        put(TvContract.Channels.COLUMN_INTERNAL_PROVIDER_FLAG1, 0L)
                    }
                val operations =
                    channelIds.sorted().map { channelId ->
                        ContentProviderOperation
                            .newUpdate(ContentUris.withAppendedId(TvContract.Channels.CONTENT_URI, channelId))
                            .withValues(values)
                            .withExpectedCount(1)
                            .build()
                    }
                val results = context.contentResolver.applyBatch(TvContract.AUTHORITY, ArrayList(operations))
                check(results.size == operations.size) { "TvProvider初期可視化結果数が一致しません" }
                val updated = results.sumOf { it.count ?: 0 }
                check(updated == channelIds.size) {
                    "TvProvider初期可視化対象数が一致しません expected=${channelIds.size} actual=$updated"
                }
                updated
            }

        override fun deleteChannels(channelIds: Set<Long>): Result<Int> =
            runCatching {
                if (channelIds.isEmpty()) return@runCatching 0
                val operations =
                    channelIds.sorted().map { channelId ->
                        ContentProviderOperation
                            .newDelete(ContentUris.withAppendedId(TvContract.Channels.CONTENT_URI, channelId))
                            .build()
                    }
                val results = context.contentResolver.applyBatch(TvContract.AUTHORITY, ArrayList(operations))
                check(results.size == operations.size) { "TvProvider channel rollback結果数が一致しません" }
                val deleted = results.sumOf { it.count ?: 0 }
                check(deleted == channelIds.size) {
                    "TvProvider channel rollback対象数が一致しません expected=${channelIds.size} actual=$deleted"
                }
                deleted
            }

        // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
        @Suppress("MagicNumber")
        override fun listExistingChannels(): Result<List<ChannelRecord>> =
            runCatching {
                val projection =
                    arrayOf(
                        TvContract.Channels._ID,
                        TvContract.Channels.COLUMN_ORIGINAL_NETWORK_ID,
                        TvContract.Channels.COLUMN_TRANSPORT_STREAM_ID,
                        TvContract.Channels.COLUMN_SERVICE_ID,
                        TvContract.Channels.COLUMN_DISPLAY_NUMBER,
                        TvContract.Channels.COLUMN_DISPLAY_NAME,
                        TvContract.Channels.COLUMN_SERVICE_TYPE,
                        TvContract.Channels.COLUMN_TYPE,
                        TvContract.Channels.COLUMN_INTERNAL_PROVIDER_DATA,
                    )
                val out = mutableListOf<ChannelRecord>()
                val uri = TvContract.buildChannelsUriForInput(inputId)
                val cursor =
                    context.contentResolver.query(uri, projection, null, null, null)
                        ?: error("TvProviderのチャンネル一覧照会がnull cursorを返しました")
                cursor.use { cursor ->
                    while (cursor.moveToNext()) {
                        val stored = ProviderDataBridge.decodeChannelProviderData(providerDataBytes(cursor, 8))
                        val serviceType = cursor.getString(6)?.toIntOrNull()?.takeIf { it in 0..0xff }
                        val partialReception = cursor.getString(7) == TvContract.Channels.TYPE_1SEG
                        val rowServiceKey = ServiceKey(cursor.getInt(1), cursor.getInt(2), cursor.getInt(3))
                        if (stored == null || stored.serviceKey != rowServiceKey || serviceType == null) {
                            error("既存 channel の物理選局情報を復元できません id=${cursor.getLong(0)}")
                        } else {
                            out +=
                                ChannelRecord(
                                    serviceKey = rowServiceKey,
                                    serviceType = serviceType,
                                    displayNumber = cursor.getString(4).orEmpty(),
                                    displayName =
                                        cursor.getString(5).orEmpty().ifBlank {
                                            "service-${rowServiceKey.originalNetworkId}-" +
                                                "${rowServiceKey.transportStreamId}-${rowServiceKey.serviceId}"
                                        },
                                    frequencyHz = stored.tune.frequencyHz,
                                    tvProviderChannelId = cursor.getLong(0),
                                    deliverySystem = stored.tune.deliverySystem,
                                    streamSelector = stored.tune.streamSelector,
                                    physicalChannel = stored.tune.physicalChannel,
                                    satelliteBand = stored.tune.satelliteBand,
                                    remoteControlKeyId = stored.tune.remoteControlKeyId,
                                    requiresCas = stored.requiresCas,
                                    partialReception = partialReception,
                                )
                        }
                    }
                }
                out
            }

        override fun indexExistingProgramEntriesForWindow(
            channelId: Long,
            windowStartMs: Long,
            windowEndMs: Long,
        ): Result<Map<String, List<ExistingProgramIndexEntry>>> =
            runCatching {
                val projection =
                    (
                        listOf(
                            TvContract.Programs._ID,
                            TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA,
                            TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS,
                            TvContract.Programs.COLUMN_END_TIME_UTC_MILLIS,
                            TvContract.Programs.COLUMN_PACKAGE_NAME,
                        ) + PROGRAM_VALUE_COLUMNS
                    ).distinct().toTypedArray()
                val uri = TvContract.buildProgramsUriForChannel(channelId, windowStartMs, windowEndMs)
                val cursor =
                    context.contentResolver.query(
                        uri,
                        projection,
                        null,
                        null,
                        "${TvContract.Programs._ID} DESC",
                    ) ?: error("TvProvider program index queryがnull cursorを返しました")
                val out = linkedMapOf<String, MutableList<ExistingProgramIndexEntry>>()
                cursor.use { rows ->
                    val ownerIndex = rows.getColumnIndexOrThrow(TvContract.Programs.COLUMN_PACKAGE_NAME)
                    while (rows.moveToNext()) {
                        val key =
                            if (rows.getString(ownerIndex) == context.packageName) {
                                val data = providerDataBytes(rows, PROGRAM_PROVIDER_DATA_COLUMN_INDEX)
                                ProviderDataBridge.extractProgramKeyResult(data)
                            } else {
                                null
                            }
                        if (key == null) continue
                        val hasDefinedTiming =
                            !rows.isNull(PROGRAM_START_TIME_COLUMN_INDEX) &&
                                !rows.isNull(PROGRAM_END_TIME_COLUMN_INDEX)
                        check(hasDefinedTiming) {
                            "TvProvider program index rowの時刻が未定義です " +
                                "id=${rows.getLong(PROGRAM_ID_COLUMN_INDEX)}"
                        }
                        out.getOrPut(key.key) { mutableListOf() } +=
                            ExistingProgramIndexEntry(
                                programId = rows.getLong(PROGRAM_ID_COLUMN_INDEX),
                                sourceTableId = key.tableId,
                                startTimeMillis = rows.getLong(PROGRAM_START_TIME_COLUMN_INDEX),
                                endTimeMillis = rows.getLong(PROGRAM_END_TIME_COLUMN_INDEX),
                                values =
                                    ContentValues().also { values ->
                                        android.database.DatabaseUtils.cursorRowToContentValues(rows, values)
                                    },
                            )
                    }
                }
                out
            }

        override fun indexExistingProgramsForService(channelId: Long): Result<Map<String, Long>> =
            runCatching {
                val projection = arrayOf(TvContract.Programs._ID, TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA)
                val uri = TvContract.buildProgramsUriForChannel(channelId)
                val cursor =
                    context.contentResolver.query(
                        uri,
                        projection,
                        null,
                        null,
                        "${TvContract.Programs._ID} DESC",
                    ) ?: error("TvProvider service program index queryがnull cursorを返しました")
                val out = linkedMapOf<String, Long>()
                cursor.use { c ->
                    while (c.moveToNext()) {
                        val data = providerDataBytes(c, 1)
                        val key = parseProgramKey(data)
                        if (key != null && key !in out) out[key] = c.getLong(0)
                    }
                }
                out
            }

        private fun providerDataBytes(
            cursor: android.database.Cursor,
            index: Int,
        ): ByteArray? = cursor.getBlob(index)

        override fun upsertProgramsBatch(requests: List<ProgramUpsertRequest>): Result<List<ProgramUpsertOutcome>> =
            runCatching {
                if (requests.isEmpty()) return@runCatching emptyList()
                val outcomes = mutableListOf<ProgramUpsertOutcome>()
                val operations =
                    requests.map { request ->
                        val existingId = request.existingProgramId
                        if (existingId == null) {
                            ContentProviderOperation
                                .newInsert(TvContract.Programs.CONTENT_URI)
                                .withValues(request.values)
                                .build()
                        } else {
                            ContentProviderOperation
                                .newUpdate(ContentUris.withAppendedId(TvContract.Programs.CONTENT_URI, existingId))
                                .withValues(request.values)
                                .build()
                        }
                    }
                var nextRequest = 0
                programOperationBatches(operations, context.attributionSource).forEach { batch ->
                    val chunk = requests.subList(nextRequest, nextRequest + batch.size)
                    nextRequest += batch.size
                    check(programWriteAllowed()) { "EPG公開世代が失効しました" }
                    val results =
                        context.contentResolver.applyBatch(
                            TvContract.AUTHORITY,
                            ArrayList(batch),
                        )
                    check(results.size == chunk.size) { "TvProvider program batch結果数が一致しません" }
                    chunk.zip(results).forEach { (request, result) ->
                        outcomes +=
                            if (request.existingProgramId == null) {
                                ProgramUpsertOutcome(
                                    result.uri?.let { uri -> ContentUris.parseId(uri) },
                                )
                            } else {
                                ProgramUpsertOutcome(
                                    request.existingProgramId.takeIf { (result.count ?: 0) > 0 },
                                )
                            }
                    }
                }
                outcomes
            }

        // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
        @Suppress("MaxLineLength")
        override fun readCanonicalGenres(
            channelId: Long,
            programIds: Set<Long>,
        ): Result<Map<Long, String?>> =
            runCatching {
                if (programIds.isEmpty()) return@runCatching emptyMap()
                val wanted = programIds.toHashSet()
                val out = linkedMapOf<Long, String?>()
                val cursor =
                    context.contentResolver.query(
                        TvContract.buildProgramsUriForChannel(channelId),
                        arrayOf(TvContract.Programs._ID, TvContract.Programs.COLUMN_CANONICAL_GENRE),
                        null,
                        null,
                        null,
                    ) ?: error("TvProvider ジャンル一括読戻しが null cursor を返しました")
                cursor.use { rows ->
                    while (rows.moveToNext()) {
                        val id = rows.getLong(0)
                        if (id in wanted) out[id] = rows.getString(1)
                    }
                }
                out
            }

        // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
        @Suppress("MaxLineLength")
        override fun deleteObsoletePrograms(
            channelId: Long,
            validProgramKeys: Set<String>,
            windowStartMs: Long,
            windowEndMs: Long,
        ): Result<Int> =
            runCatching {
                var deleted = 0
                val projection =
                    arrayOf(
                        TvContract.Programs._ID,
                        TvContract.Programs.COLUMN_PACKAGE_NAME,
                        TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA,
                    )
                val uri = TvContract.buildProgramsUriForChannel(channelId, windowStartMs, windowEndMs)
                val cursor =
                    context.contentResolver.query(uri, projection, null, null, null)
                        ?: error("TvProvider obsolete program queryがnull cursorを返しました")
                val deleteIds = mutableListOf<Long>()
                cursor.use { cursor ->
                    while (cursor.moveToNext()) {
                        val id = cursor.getLong(0)
                        val ownerPackage = cursor.getString(1)
                        val key = parseProgramKey(providerDataBytes(cursor, 2))
                        if (shouldDeleteOwnedObsoleteProgramRow(
                                ownerPackage,
                                context.packageName,
                                key,
                                validProgramKeys,
                            )
                        ) {
                            deleteIds += id
                        } else if (key == null) {
                            Log.w(
                                LogTags.TIS,
                                "所有元を確認できないProgram provider-data破損行は保持します id=$id owner=$ownerPackage",
                            )
                        }
                    }
                }
                val operations =
                    deleteIds.map { id ->
                        ContentProviderOperation
                            .newDelete(ContentUris.withAppendedId(TvContract.Programs.CONTENT_URI, id))
                            .build()
                    }
                programOperationBatches(operations, context.attributionSource).forEach { batch ->
                    check(programWriteAllowed()) { "EPG公開世代が失効しました" }
                    val results =
                        context.contentResolver.applyBatch(
                            TvContract.AUTHORITY,
                            ArrayList(batch),
                        )
                    deleted += results.sumOf { it.count ?: 0 }
                }
                deleted
            }
    }
}
