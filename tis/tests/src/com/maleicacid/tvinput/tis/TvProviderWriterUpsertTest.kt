// テストの入力・期待値を本体の定数と独立した具体値で記述する。
@file:Suppress("MagicNumber")

package com.maleicacid.tvinput.tis

import android.content.ContentValues
import android.media.tv.TvContract
import com.maleicacid.tvinput.common.FrequencyHz
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.db.ChannelRecord
import org.junit.Test

/**
 * AndroidJUnitRunner から実行する TvProviderWriter チャンネル更新テスト。
 * channel更新・pending復帰・commit拒否を同じstore契約群で検証する。
 */
@Suppress("TooManyFunctions")
class TvProviderWriterUpsertTest {
    private val key = ServiceKey(originalNetworkId = 4, transportStreamId = 16625, serviceId = 101)

    @Test
    fun missingChannelQueryImplementationFailsClosedBeforeWrites() {
        var writes = 0
        val store =
            object : TvProviderWriter.ChannelStore {
                override fun indexExistingChannelIds(
                    keys: Set<ServiceKey>,
                    satelliteServices: MutableSet<ServiceKey>?,
                ): Result<Map<ServiceKey, Long>> = Result.success(keys.associateWith { 1L })

                override fun insertChannel(values: ContentValues): Result<Long?> {
                    writes++
                    return Result.success(2L)
                }

                override fun updateChannel(
                    channelId: Long,
                    values: ContentValues,
                ): Result<Int> {
                    writes++
                    return Result.success(1)
                }
            }
        val pendingFailure = store.indexInitialBrowsablePendingChannelIds(setOf(key)).exceptionOrNull()
        check(pendingFailure is UnsupportedOperationException)
        val writer = TvProviderWriter("input.test", store, testOnly = true)
        check(writer.existingChannelsResult().exceptionOrNull() is UnsupportedOperationException)
        val channel =
            ChannelRecord(
                key,
                0x01,
                "101",
                "NHK",
                FrequencyHz(473_142_857L),
                casFactsCanonicalJson = testCasFacts(false),
            )
        val result = writer.upsertChannels(listOf(channel))
        check(result.inserted == 0 && result.updated == 0 && writes == 0)
        check(result.failures.single().operation == "channel-visibility-query")
        val implementedStore =
            object : TvProviderWriter.ChannelStore by store {
                override fun listExistingChannels(): Result<List<ChannelRecord>> = Result.success(listOf(channel))
            }
        val implementedWriter = TvProviderWriter("input.test", implementedStore, testOnly = true)
        check(implementedWriter.existingChannelsResult().getOrThrow() == listOf(channel))
    }

    @Test
    fun partialUpsertExceptionRetainsInsertedIdsForExistingRollback() {
        val store = FakeChannelStore()
        var calls = 0
        val failingStore =
            object : TvProviderWriter.ChannelStore by store {
                override fun insertChannel(values: ContentValues): Result<Long?> {
                    calls++
                    check(calls == 1) { "後続channel処理の例外" }
                    return store.insertChannel(values)
                }
            }
        val writer = TvProviderWriter("input.test", failingStore, testOnly = true)
        val channel =
            ChannelRecord(
                key,
                0x01,
                "101",
                "NHK",
                FrequencyHz(473_142_857L),
                casFactsCanonicalJson = testCasFacts(false),
            )
        val rollbackIds = linkedSetOf<Long>()
        val failure =
            runCatching {
                writer.upsertChannels(
                    listOf(channel, channel.copy(serviceKey = ServiceKey(4, 16625, 102))),
                    onChannelInserted = { rollbackIds += it },
                )
            }.exceptionOrNull()
        check(failure is IllegalStateException && calls == 2)
        check(rollbackIds == setOf(1L) && store.rows.keys == rollbackIds)
        check(writer.finalizeSetupChannels(false, rollbackIds, emptySet()) == TvProviderWriter.SetupFinalization())
        check(store.rows.isEmpty())
    }

    @Test fun insertNewChannel() {
        val store = FakeChannelStore()
        val writer = TvProviderWriter("input.test", store, testOnly = true)
        val result =
            writer.upsertChannels(
                listOf(
                    ChannelRecord(
                        key,
                        serviceType = 0x01,
                        displayNumber = "101",
                        displayName = "NHK",
                        frequencyHz = FrequencyHz(473_142_857L),
                        casFactsCanonicalJson =
                            com.maleicacid.tvinput.tis
                                .testCasFacts(false),
                    ),
                ),
            )
        check(result.inserted == 1) { result.toString() }
        check(result.updated == 0)
        check(result.failures.isEmpty())
        check(store.rows.size == 1)
        check(
            store.rows.values
                .single()
                .getAsInteger(TvContract.Channels.COLUMN_BROWSABLE) == 0,
        )
        check(
            store.rows.values
                .single()
                .getAsInteger(TvContract.Channels.COLUMN_SEARCHABLE) == 1,
        )
    }

    @Test fun updateExistingChannel() {
        val store = FakeChannelStore()
        val writer = TvProviderWriter("input.test", store, testOnly = true)
        writer.upsertChannels(
            listOf(
                ChannelRecord(
                    key,
                    serviceType = 0x01,
                    displayNumber = "101",
                    displayName = "NHK",
                    frequencyHz = FrequencyHz(473_142_857L),
                    casFactsCanonicalJson =
                        com.maleicacid.tvinput.tis
                            .testCasFacts(false),
                ),
            ),
        )
        val result =
            writer.upsertChannels(
                listOf(
                    ChannelRecord(
                        key,
                        serviceType = 0x01,
                        displayNumber = "101",
                        displayName = "NHK G",
                        frequencyHz = FrequencyHz(473_142_857L),
                        casFactsCanonicalJson =
                            com.maleicacid.tvinput.tis
                                .testCasFacts(false),
                    ),
                ),
            )
        check(result.inserted == 0) { result.toString() }
        check(result.updated == 1)
        check(store.rows.size == 1)
        check(
            store.rows.values
                .single()
                .getAsString(TvContract.Channels.COLUMN_DISPLAY_NAME) == "NHK G",
        )
    }

    @Test fun setupCompletionMarksOnlyNewNonOneSegBrowsable() {
        val store = FakeChannelStore()
        val writer = TvProviderWriter("input.test", store, testOnly = true)
        val oneSegKey = ServiceKey(originalNetworkId = 4, transportStreamId = 16625, serviceId = 102)
        val result =
            writer.upsertChannels(
                listOf(
                    ChannelRecord(
                        key,
                        serviceType = 0x01,
                        displayNumber = "101",
                        displayName = "NHK",
                        frequencyHz = FrequencyHz(473_142_857L),
                        casFactsCanonicalJson = testCasFacts(false),
                    ),
                    ChannelRecord(
                        oneSegKey,
                        serviceType = 0xc0,
                        displayNumber = "102",
                        displayName = "1seg",
                        frequencyHz = FrequencyHz(473_142_857L),
                        casFactsCanonicalJson = testCasFacts(false),
                        partialReception = true,
                    ),
                ),
            )
        val normalId = requireNotNull(result.insertedChannelIds[key])
        val oneSegId = requireNotNull(result.insertedChannelIds[oneSegKey])
        check(
            writer
                .finalizeSetupChannels(
                    completed = true,
                    insertedChannelIds = setOf(normalId, oneSegId),
                    initialBrowsablePendingChannelIds = result.initialBrowsablePendingChannelIds.values.toSet(),
                ) == TvProviderWriter.SetupFinalization(),
        )
        check(store.rows.getValue(normalId).getAsInteger(TvContract.Channels.COLUMN_BROWSABLE) == 1)
        check(store.rows.getValue(oneSegId).getAsInteger(TvContract.Channels.COLUMN_BROWSABLE) == 0)
    }

    @Test fun rescanPreservesExistingHiddenChannel() {
        val store = FakeChannelStore()
        val writer = TvProviderWriter("input.test", store, testOnly = true)
        val first =
            writer.upsertChannels(
                listOf(
                    ChannelRecord(
                        key,
                        serviceType = 0x01,
                        displayNumber = "101",
                        displayName = "NHK",
                        frequencyHz = FrequencyHz(473_142_857L),
                        casFactsCanonicalJson = testCasFacts(false),
                    ),
                ),
            )
        val channelId = requireNotNull(first.insertedChannelIds[key])
        check(
            writer
                .finalizeSetupChannels(
                    completed = true,
                    insertedChannelIds = setOf(channelId),
                    initialBrowsablePendingChannelIds = first.initialBrowsablePendingChannelIds.values.toSet(),
                ) == TvProviderWriter.SetupFinalization(),
        )
        store.rows.getValue(channelId).put(TvContract.Channels.COLUMN_BROWSABLE, 0)

        val rescan =
            writer.upsertChannels(
                listOf(
                    ChannelRecord(
                        key,
                        serviceType = 0x01,
                        displayNumber = "101",
                        displayName = "NHK G",
                        frequencyHz = FrequencyHz(473_142_857L),
                        casFactsCanonicalJson = testCasFacts(false),
                    ),
                ),
            )
        check(rescan.insertedChannelIds.isEmpty())
        check(
            writer
                .finalizeSetupChannels(
                    completed = true,
                    insertedChannelIds = emptySet(),
                    initialBrowsablePendingChannelIds = rescan.initialBrowsablePendingChannelIds.values.toSet(),
                ) == TvProviderWriter.SetupFinalization(),
        )
        check(store.rows.getValue(channelId).getAsInteger(TvContract.Channels.COLUMN_BROWSABLE) == 0)
        check(store.rows.getValue(channelId).getAsString(TvContract.Channels.COLUMN_DISPLAY_NAME) == "NHK G")
    }

    @Test fun browsableCommitFailureIsReportedWithoutExposingChannel() {
        val store = FakeChannelStore(failBrowsable = true)
        val writer = TvProviderWriter("input.test", store, testOnly = true)
        val result =
            writer.upsertChannels(
                listOf(
                    ChannelRecord(
                        key,
                        serviceType = 0x01,
                        displayNumber = "101",
                        displayName = "NHK",
                        frequencyHz = FrequencyHz(473_142_857L),
                        casFactsCanonicalJson = testCasFacts(false),
                    ),
                ),
            )
        val insertedId = requireNotNull(result.insertedChannelIds[key])
        val pending = result.initialBrowsablePendingChannelIds.values.toSet()
        val notification = IllegalStateException("通知失敗")
        val failure = writer.finalizeSetupChannels(true, setOf(insertedId), pending) { throw notification }
        val primary = checkNotNull(failure.commitFailure)
        check(primary.message == "browsable更新失敗" && primary.suppressed.single() === notification)
        check(failure.rollbackFailure == null && !store.rows.containsKey(insertedId))

        val failedStore = FakeChannelStore(failBrowsable = true, failDelete = true)
        val failedWriter = TvProviderWriter("input.test", failedStore, testOnly = true)
        val both = failedWriter.finalizeSetupChannels(true, setOf(insertedId), pending) { throw notification }
        val error = checkNotNull(both.commitFailure)
        check(error.message == "browsable更新失敗")
        check(error.suppressed.single() === notification)
        check(both.rollbackFailure?.message == "削除失敗")
        val rollbackOnly = failedWriter.finalizeSetupChannels(false, setOf(insertedId), emptySet())
        check(rollbackOnly.commitFailure == null && rollbackOnly.rollbackFailure?.message == "削除失敗")
    }

    @Test fun unfinishedSetupPendingChannelIsRecoveredByNextSuccessfulScan() {
        val store = FakeChannelStore()
        val firstWriter = TvProviderWriter("input.test", store, testOnly = true)
        val first =
            firstWriter.upsertChannels(
                listOf(
                    ChannelRecord(
                        key,
                        serviceType = 0x01,
                        displayNumber = "101",
                        displayName = "NHK",
                        frequencyHz = FrequencyHz(473_142_857L),
                        casFactsCanonicalJson = testCasFacts(false),
                    ),
                ),
            )
        val channelId = requireNotNull(first.insertedChannelIds[key])
        check(first.initialBrowsablePendingChannelIds[key] == channelId)
        check(store.rows.getValue(channelId).getAsInteger(TvContract.Channels.COLUMN_BROWSABLE) == 0)

        val nextWriter = TvProviderWriter("input.test", store, testOnly = true)
        val next =
            nextWriter.upsertChannels(
                listOf(
                    ChannelRecord(
                        key,
                        serviceType = 0x01,
                        displayNumber = "101",
                        displayName = "NHK",
                        frequencyHz = FrequencyHz(473_142_857L),
                        casFactsCanonicalJson = testCasFacts(false),
                    ),
                ),
            )
        check(next.insertedChannelIds.isEmpty())
        check(next.initialBrowsablePendingChannelIds[key] == channelId)
        check(
            nextWriter
                .finalizeSetupChannels(
                    completed = true,
                    insertedChannelIds = emptySet(),
                    initialBrowsablePendingChannelIds = next.initialBrowsablePendingChannelIds.values.toSet(),
                ) == TvProviderWriter.SetupFinalization(),
        )
        check(store.rows.getValue(channelId).getAsInteger(TvContract.Channels.COLUMN_BROWSABLE) == 1)
        check(store.rows.getValue(channelId).getAsLong(TvContract.Channels.COLUMN_INTERNAL_PROVIDER_FLAG1) == 0L)
    }

    @Test fun invalidServiceKeyIsRejectedBeforeChannelRecordConstruction() {
        check(ServiceKey.fromOrNull(originalNetworkId = -1, transportStreamId = 16625, serviceId = 101) == null)
    }

    @Test fun providerFailureIsDiagnostic() {
        val store = FakeChannelStore(failInsert = true)
        val writer = TvProviderWriter("input.test", store, testOnly = true)
        val result =
            writer.upsertChannels(
                listOf(
                    ChannelRecord(
                        key,
                        serviceType = 0x01,
                        displayNumber = "101",
                        displayName = "NHK",
                        frequencyHz = FrequencyHz(473_142_857L),
                        casFactsCanonicalJson =
                            com.maleicacid.tvinput.tis
                                .testCasFacts(false),
                    ),
                ),
            )
        check(result.inserted == 0)
        check(result.failures.single().operation == "insert")
    }

    @Test
    fun rescanOneSegPreservesChannelIdentityAndHiddenState() {
        val store = FakeChannelStore()
        val writer = TvProviderWriter("input.test", store, testOnly = true)
        val normal =
            ChannelRecord(
                key,
                0xc0,
                "101",
                "NHK",
                FrequencyHz(473_142_857L),
                casFactsCanonicalJson = testCasFacts(false),
                partialReception = true,
            )
        val first = writer.upsertChannels(listOf(normal))
        val oldId = first.insertedChannelIds.getValue(key)
        store.rows.getValue(oldId).put(TvContract.Channels.COLUMN_BROWSABLE, 0)
        val upgraded = writer.upsertChannels(listOf(normal.copy(displayName = "更新後")))
        check(upgraded.updated == 1 && upgraded.failures.isEmpty())
        check(upgraded.insertedChannelIds.isEmpty() && upgraded.initialBrowsablePendingChannelIds.isEmpty())
        check(store.rows.keys == setOf(oldId))
        val replacement = store.rows.values.single()
        check(replacement.getAsString(TvContract.Channels.COLUMN_TYPE) == TvContract.Channels.TYPE_1SEG)
        check(replacement.getAsLong(TvContract.Channels.COLUMN_INTERNAL_PROVIDER_FLAG1) == 0L)
        check(replacement.getAsInteger(TvContract.Channels.COLUMN_BROWSABLE) == 0)

        // Live TV/ユーザーが明示的に可視化しても、再scanでは可視性を上書きしない。
        store.rows.getValue(oldId).put(TvContract.Channels.COLUMN_BROWSABLE, 1)
        val visibleRescan = writer.upsertChannels(listOf(normal.copy(displayName = "再確認")))
        check(visibleRescan.updated == 1 && visibleRescan.failures.isEmpty())
        check(store.rows.getValue(oldId).getAsInteger(TvContract.Channels.COLUMN_BROWSABLE) == 1)
    }

    @Test
    fun failedRescanUpdatePreservesOldChannel() {
        val store = FakeChannelStore(failUpdate = true)
        val writer = TvProviderWriter("input.test", store, testOnly = true)
        val normal =
            ChannelRecord(
                key,
                0x01,
                "101",
                "NHK",
                FrequencyHz(473_142_857L),
                casFactsCanonicalJson = testCasFacts(false),
            )
        val first = writer.upsertChannels(listOf(normal))
        val oldId = first.insertedChannelIds.getValue(key)
        val before = ContentValues(store.rows.getValue(oldId))
        val result = writer.upsertChannels(listOf(normal.copy(displayName = "更新後")))
        check(result.updated == 0 && result.failures.single().operation == "update")
        check(store.rows.getValue(oldId) == before)
        check(store.rows.size == 1)
    }

    private class FakeChannelStore(
        private val failInsert: Boolean = false,
        private val failBrowsable: Boolean = false,
        private val failDelete: Boolean = false,
        private val failUpdate: Boolean = false,
    ) : TvProviderWriter.ChannelStore {
        private var nextId = 1L
        val rows = LinkedHashMap<Long, ContentValues>()

        // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
        @Suppress("MaxLineLength")
        override fun indexExistingChannelIds(
            keys: Set<ServiceKey>,
            satelliteServices: MutableSet<ServiceKey>?,
        ): Result<Map<ServiceKey, Long>> =
            Result.success(
                buildMap {
                    rows.forEach { (id, values) ->
                        val key =
                            ServiceKey(
                                values.getAsInteger(TvContract.Channels.COLUMN_ORIGINAL_NETWORK_ID),
                                values.getAsInteger(TvContract.Channels.COLUMN_TRANSPORT_STREAM_ID),
                                values.getAsInteger(TvContract.Channels.COLUMN_SERVICE_ID),
                            )
                        if (key in keys && !containsKey(key)) put(key, id)
                    }
                },
            )

        override fun insertChannel(values: ContentValues): Result<Long?> {
            if (failInsert) return Result.failure(IllegalStateException("挿入失敗"))
            val id = nextId++
            rows[id] = ContentValues(values)
            return Result.success(id)
        }

        override fun updateChannel(
            channelId: Long,
            values: ContentValues,
        ): Result<Int> {
            if (failUpdate) return Result.failure(IllegalStateException("更新失敗"))
            check(!values.containsKey(TvContract.Channels.COLUMN_TYPE))
            val existing = rows[channelId]
            existing?.putAll(values)
            return Result.success(if (existing == null) 0 else 1)
        }

        override fun indexInitialBrowsablePendingChannelIds(keys: Set<ServiceKey>): Result<Map<ServiceKey, Long>> =
            Result.success(
                rows.entries
                    .mapNotNull { (id, values) ->
                        val rowKey =
                            ServiceKey(
                                values.getAsInteger(TvContract.Channels.COLUMN_ORIGINAL_NETWORK_ID),
                                values.getAsInteger(TvContract.Channels.COLUMN_TRANSPORT_STREAM_ID),
                                values.getAsInteger(TvContract.Channels.COLUMN_SERVICE_ID),
                            )
                        if (
                            rowKey in keys &&
                            values.getAsLong(TvContract.Channels.COLUMN_INTERNAL_PROVIDER_FLAG1) == 1L
                        ) {
                            rowKey to id
                        } else {
                            null
                        }
                    }.toMap(),
            )

        override fun commitInitialBrowsable(channelIds: Set<Long>): Result<Int> {
            if (failBrowsable) return Result.failure(IllegalStateException("browsable更新失敗"))
            var updated = 0
            channelIds.forEach { channelId ->
                rows[channelId]?.let { values ->
                    values.put(TvContract.Channels.COLUMN_BROWSABLE, 1)
                    values.put(TvContract.Channels.COLUMN_INTERNAL_PROVIDER_FLAG1, 0L)
                    updated++
                }
            }
            return Result.success(updated)
        }

        override fun deleteChannels(channelIds: Set<Long>): Result<Int> {
            if (failDelete) return Result.failure(IllegalStateException("削除失敗"))
            var deleted = 0
            channelIds.forEach { channelId ->
                if (rows.remove(channelId) != null) deleted++
            }
            return Result.success(deleted)
        }
    }
}
