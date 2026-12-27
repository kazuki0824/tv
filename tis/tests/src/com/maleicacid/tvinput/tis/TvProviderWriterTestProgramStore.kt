// test fixtureのbatch境界を独立した具体値で照合する。
@file:Suppress("MagicNumber")

package com.maleicacid.tvinput.tis

import android.content.ContentValues
import android.media.tv.TvContract
import com.maleicacid.tvinput.aribsi.ProviderDataBridge

/** 全fixtureで同じ時刻境界、保存形式、送出元の索引を返す。 */
internal fun testIndexExistingProgramEntriesForWindow(
    rows: Map<Long, ContentValues>,
    channelId: Long,
    windowStartMs: Long,
    windowEndMs: Long,
): TvProviderWriter.ExistingProgramIndex {
    val out = linkedMapOf<String, MutableList<TvProviderWriter.ExistingProgramIndexEntry>>()
    val invalidRows = mutableListOf<TvProviderWriter.InvalidProgramRow>()
    rows.forEach { (id, values) ->
        if (values.getAsLong(TvContract.Programs.COLUMN_CHANNEL_ID) != channelId) return@forEach
        val start = values.getAsLong(TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS)
        val end = values.getAsLong(TvContract.Programs.COLUMN_END_TIME_UTC_MILLIS)
        if (end <= windowStartMs || start >= windowEndMs) return@forEach
        val key =
            ProviderDataBridge.extractProgramKeyResult(
                values.getAsByteArray(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA),
            )
        if (key == null) {
            values.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID)?.let {
                invalidRows += TvProviderWriter.InvalidProgramRow(id, it, start)
            }
            return@forEach
        }
        out.getOrPut(key.key) { mutableListOf() } +=
            TvProviderWriter.ExistingProgramIndexEntry(id, start, end, ContentValues(values), key.tableId)
    }
    return TvProviderWriter.ExistingProgramIndex(out, invalidRows)
}

/** fixtureも64操作単位のbatchをstageし、当該batchの成功後にだけrowをcommitする。 */
internal fun testUpsertProgramsBatch(
    rows: MutableMap<Long, ContentValues>,
    requests: List<TvProviderWriter.ProgramUpsertRequest>,
    allocateId: () -> Long,
): Result<List<TvProviderWriter.ProgramUpsertOutcome>> =
    runCatching {
        val outcomes = mutableListOf<TvProviderWriter.ProgramUpsertOutcome>()
        for (batch in requests.chunked(64)) {
            val staged = rows.mapValues { ContentValues(it.value) }.toMutableMap()
            val batchOutcomes =
                batch.map { request ->
                    val existingId = request.existingProgramId
                    if (existingId == null) {
                        val id = allocateId()
                        staged[id] = ContentValues(request.values)
                        TvProviderWriter.ProgramUpsertOutcome(id)
                    } else {
                        val current = staged[existingId]
                        current?.putAll(request.values)
                        val affected = current != null
                        TvProviderWriter.ProgramUpsertOutcome(existingId.takeIf { affected })
                    }
                }
            rows.clear()
            rows.putAll(staged)
            outcomes += batchOutcomes
        }
        outcomes
    }

internal fun testDeleteObsoletePrograms(
    rows: MutableMap<Long, ContentValues>,
    channelId: Long,
    validKeys: Set<String>,
    startMs: Long,
    endMs: Long,
): Result<Int> =
    runCatching {
        val obsolete =
            rows
                .filterValues { values ->
                    val start = values.getAsLong(android.media.tv.TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS)
                    val end = values.getAsLong(android.media.tv.TvContract.Programs.COLUMN_END_TIME_UTC_MILLIS)
                    val key =
                        TvProviderWriter.parseProgramKey(
                            values.getAsByteArray(android.media.tv.TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA),
                        )
                    values.getAsLong(android.media.tv.TvContract.Programs.COLUMN_CHANNEL_ID) == channelId &&
                        end > startMs && start < endMs && key !in validKeys
                }.keys
                .toList()
        obsolete.forEach(rows::remove)
        obsolete.size
    }
