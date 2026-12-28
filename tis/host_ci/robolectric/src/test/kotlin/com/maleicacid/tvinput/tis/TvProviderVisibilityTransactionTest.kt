// 試験の行IDと可視性期待値を具体値で照合する。
@file:Suppress("MagicNumber")

package com.maleicacid.tvinput.tis

import android.content.ContentProvider
import android.content.ContentProviderOperation
import android.content.ContentProviderResult
import android.content.ContentUris
import android.content.ContentValues
import android.content.pm.ProviderInfo
import android.database.Cursor
import android.database.sqlite.SQLiteDatabase
import android.media.tv.TvContract
import android.net.Uri
import com.maleicacid.tvinput.aribsi.ProviderDataBridge
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.db.ProgramRecord
import org.json.JSONObject
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowContentResolver

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class TvProviderVisibilityTransactionTest {
    private lateinit var provider: VisibilityProvider
    private lateinit var writer: TvProviderWriter
    private var programWriteAllowed = true

    @Before
    fun setUp() {
        val context = RuntimeEnvironment.getApplication()
        provider = VisibilityProvider()
        provider.attachInfo(context, ProviderInfo().apply { authority = TvContract.AUTHORITY })
        ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
        writer = TvProviderWriter(context, "visibility-test") { programWriteAllowed }
        for (id in 1L..3L) {
            val values =
                ContentValues().apply {
                    put(TvContract.Channels._ID, id)
                    put(TvContract.Channels.COLUMN_BROWSABLE, 0)
                    put(TvContract.Channels.COLUMN_INTERNAL_PROVIDER_FLAG1, 1L)
                }
            context.contentResolver.insert(TvContract.Channels.CONTENT_URI, values)
        }
    }

    @After
    fun tearDown() {
        provider.database.close()
    }

    @Test
    fun missingLastRowRollsBackExistingAndNewPendingUpdates() {
        assertMissingRowRollsBack(missingId = 3L, insertedId = 2L)
        check(provider.updatedIds == listOf(1L, 2L, 3L))
    }

    @Test
    fun missingMiddleRowRollsBackExistingPendingUpdate() {
        assertMissingRowRollsBack(missingId = 2L, insertedId = 3L)
        check(provider.updatedIds == listOf(1L, 2L))
    }

    @Test
    fun oneSegNotInPendingRowsRemainsHiddenOnSetupCompletion() {
        val oneSegId = 4L
        val oneSegValues =
            ContentValues().apply {
                put(TvContract.Channels._ID, oneSegId)
                put(TvContract.Channels.COLUMN_BROWSABLE, 0)
                put(TvContract.Channels.COLUMN_INTERNAL_PROVIDER_FLAG1, 0L)
            }
        RuntimeEnvironment.getApplication().contentResolver.insert(TvContract.Channels.CONTENT_URI, oneSegValues)
        val finalization = writer.finalizeSetupChannels(true, setOf(oneSegId), setOf(1L, 2L, 3L))
        check(finalization == TvProviderWriter.SetupFinalization())
        check(rowState(oneSegId) == (0 to 0L))
        for (id in 1L..3L) check(rowState(id) == (1 to 0L))
    }

    @Test
    fun successfulBatchMakesAllPendingRowsBrowsable() {
        check(writer.finalizeSetupChannels(true, setOf(2L), setOf(1L, 2L, 3L)) == TvProviderWriter.SetupFinalization())
        for (id in 1L..3L) check(rowState(id) == (1 to 0L))
    }

    @Test
    fun authoritativeProgramWindowPreservesAdjacentRows() {
        val key = ServiceKey(4, 16625, 101)
        val epoch = 1_700_000_000_000L

        fun program(
            eventId: Int,
            start: Long,
            end: Long,
        ) = ProgramRecord(
            key,
            eventId,
            ProviderDataBridge.buildProgramKey(key, eventId),
            epoch + start * 60_000L,
            (end - start) * 60_000L,
            "Program $eventId",
            "",
            casFactsCanonicalJson = testCasFacts(false),
        )
        val current = program(102, 10, 20)
        val previous = program(101, 0, 10)
        val next = program(103, 20, 30)
        val obsolete = program(105, 12, 14)
        val otherOwner = program(106, 12, 14)
        val overlapsLeft = program(107, 9, 11)
        val overlapsRight = program(108, 19, 21)
        val ownPackage = RuntimeEnvironment.getApplication().packageName
        listOf(previous, current, next, obsolete, otherOwner, overlapsLeft, overlapsRight).forEach { row ->
            provider.database.insertOrThrow(
                "programs",
                null,
                writer.programValues(1L, row, true).apply {
                    val data = ProviderDataBridge.buildProgramProviderData(row) as ProviderDataBridge.Success
                    put(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA, data.bytes)
                    put(TvContract.Programs._ID, row.eventId.toLong())
                    put(TvContract.Programs.COLUMN_PACKAGE_NAME, if (row == otherOwner) "other.package" else ownPackage)
                },
            )
        }
        val window =
            ProgramPublishCoordinator.EpgUpdateWindow(
                key,
                current.startTimeMillis,
                current.startTimeMillis + current.durationMillis,
                setOf(current.stableIdentity),
                deletionAuthoritative = true,
            )
        val publication =
            TvProviderWriter.PreparedProgramPublication(
                listOf(
                    TvProviderWriter.PreparedServicePrograms(
                        key,
                        1L,
                        listOf(current to writer.programValues(1L, current, true)),
                        listOf(window),
                        verifiedEmptyActualPf = false,
                        pfNotBroadcast = false,
                    ),
                ),
                emptyList(),
            )
        val result = writer.upsertPreparedPrograms(publication)
        check(result.failures.isEmpty()) { result.failures.toString() }
        val remainingIds = mutableSetOf<Int>()
        provider.database.rawQuery("SELECT _id FROM programs", null).use { cursor ->
            while (cursor.moveToNext()) remainingIds += cursor.getInt(0)
        }
        check(remainingIds == setOf(101, 102, 103, 106)) { "remaining=$remainingIds result=$result" }
        check(result.deleted == 3)
    }

    @Test
    fun scheduleOnlyReplacesOwnInvalidExactOccurrenceWithoutDeletingOtherRows() {
        val key = ServiceKey(4, 16625, 101)
        val start = 1_700_000_000_000L
        val old =
            ProgramRecord(
                key,
                10,
                ProviderDataBridge.buildProgramKey(key, 10),
                start,
                60_000L,
                "old",
                "",
                casFactsCanonicalJson = testCasFacts(false),
            )
        val schedule =
            old.copy(
                durationMillis = 50_000L,
                title = "schedule",
                source = old.source.copy(tableId = 0x50),
            )
        seedInvalidProgramOccurrences(old)
        val publication =
            TvProviderWriter.PreparedProgramPublication(
                listOf(
                    TvProviderWriter.PreparedServicePrograms(
                        key,
                        1L,
                        listOf(schedule to writer.programValues(1L, schedule, false)),
                        emptyList(),
                        verifiedEmptyActualPf = false,
                        pfNotBroadcast = false,
                    ),
                ),
                emptyList(),
            )
        val result = writer.upsertPreparedPrograms(publication)
        check(result.failures.isEmpty() && result.inserted == 1 && result.deleted == 2) { result.toString() }
        val remaining = mutableSetOf<Int>()
        val query = "SELECT _id,title,content_rating,end_time_utc_millis FROM programs"
        provider.database.rawQuery(query, null).use { cursor ->
            while (cursor.moveToNext()) {
                remaining += cursor.getInt(0)
                if (cursor.getString(1) == "schedule") {
                    check(cursor.isNull(2))
                    check(cursor.getLong(3) == start + schedule.durationMillis)
                }
            }
        }
        check(remaining.containsAll(setOf(12, 13, 14, 15)) && remaining.size == 5)
        check(10 !in remaining && 11 !in remaining)
        val repeated = writer.upsertPreparedPrograms(publication)
        check(repeated.failures.isEmpty() && repeated.inserted == 0 && repeated.deleted == 0)
    }

    @Test
    fun staleProgramIndexKeepsInvalidOccurrenceUntilCurrentPublication() {
        val (publication, oldIds) = invalidReplacementFixture(2)
        provider.afterProgramIndex = { programWriteAllowed = false }
        val stale = writer.upsertPreparedPrograms(publication)
        check(stale.inserted == 0 && stale.deleted == 0 && stale.failures.isEmpty()) { stale.toString() }
        check(stale.succeededServiceKeys.isEmpty() && stale.storedActualScheduleServiceKeys.isEmpty())
        check(programIds() == oldIds && provider.programDeleteBatches.isEmpty())

        provider.afterProgramIndex = null
        programWriteAllowed = true
        val current = writer.upsertPreparedPrograms(publication)
        check(current.failures.isEmpty() && current.inserted == 1 && current.deleted == oldIds.size) {
            current.toString()
        }
        check(programIds().size == 1 && programIds().none { it in oldIds })
    }

    @Test
    fun staleBetweenDeletionBatchesKeepsUnsentInvalidRowsUntilRetry() {
        val (publication, oldIds) = invalidReplacementFixture(65)
        provider.afterProgramDeleteBatch = { programWriteAllowed = false }
        val partial = writer.upsertPreparedPrograms(publication)
        check(partial.inserted == 1 && partial.failures.single().operation == "program-replace-invalid") {
            partial.toString()
        }
        check(partial.succeededServiceKeys.isEmpty() && partial.storedActualScheduleServiceKeys.isEmpty())
        val firstBatchSize = provider.programDeleteBatches.single()
        check(firstBatchSize in 1 until oldIds.size)
        val remaining = programIds()
        check(remaining.intersect(oldIds).size == oldIds.size - firstBatchSize)
        check((remaining - oldIds).size == 1)

        provider.afterProgramDeleteBatch = null
        programWriteAllowed = true
        val retry = writer.upsertPreparedPrograms(publication)
        check(retry.failures.isEmpty() && retry.inserted == 0 && retry.deleted == oldIds.size - firstBatchSize) {
            retry.toString()
        }
        check(programIds() == remaining - oldIds)
    }

    private fun invalidReplacementFixture(count: Int): Pair<TvProviderWriter.PreparedProgramPublication, Set<Long>> {
        val key = ServiceKey(4, 16625, 101)
        val old =
            ProgramRecord(
                key,
                10,
                ProviderDataBridge.buildProgramKey(key, 10),
                1_700_000_000_000L,
                60_000L,
                "old",
                "",
                casFactsCanonicalJson = testCasFacts(false),
            )
        val oldIds = (10L until 10L + count).toSet()
        val invalidData = invalidProgramData(old)
        for (id in oldIds) {
            provider.database.insertOrThrow(
                "programs",
                null,
                writer.programValues(1L, old, true).apply {
                    put(TvContract.Programs._ID, id)
                    put(TvContract.Programs.COLUMN_PACKAGE_NAME, RuntimeEnvironment.getApplication().packageName)
                    put(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA, invalidData)
                },
            )
        }
        val schedule = old.copy(title = "schedule", source = old.source.copy(tableId = 0x50))
        val publication =
            TvProviderWriter.PreparedProgramPublication(
                listOf(
                    TvProviderWriter.PreparedServicePrograms(
                        key,
                        1L,
                        listOf(schedule to writer.programValues(1L, schedule, false)),
                        emptyList(),
                        verifiedEmptyActualPf = false,
                        pfNotBroadcast = false,
                    ),
                ),
                emptyList(),
            )
        return publication to oldIds
    }

    private fun programIds(): Set<Long> =
        provider.database.rawQuery("SELECT _id FROM programs", null).use { cursor ->
            buildSet { while (cursor.moveToNext()) add(cursor.getLong(0)) }
        }

    private fun invalidProgramData(old: ProgramRecord): ByteArray {
        val data = (ProviderDataBridge.buildProgramProviderData(old) as ProviderDataBridge.Success).bytes
        return JSONObject(data.toString(Charsets.UTF_8)).put("schemaVersion", 1).toString().toByteArray()
    }

    private fun seedInvalidProgramOccurrences(old: ProgramRecord) {
        val v1 = invalidProgramData(old)
        val own = RuntimeEnvironment.getApplication().packageName
        val otherStart = old.copy(startTimeMillis = old.startTimeMillis - 1L)
        val rows = listOf(old, old, old.copy(eventId = 11), otherStart, old, old)
        rows.forEachIndexed { index, row ->
            provider.database.insertOrThrow(
                "programs",
                null,
                writer.programValues(if (index == 5) 2L else 1L, row, true).apply {
                    put(TvContract.Programs._ID, (index + 10).toLong())
                    put(TvContract.Programs.COLUMN_PACKAGE_NAME, if (index == 4) "other.package" else own)
                    put(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA, v1)
                    put(TvContract.Programs.COLUMN_CONTENT_RATING, "old.rating")
                },
            )
        }
    }

    private fun assertMissingRowRollsBack(
        missingId: Long,
        insertedId: Long,
    ) {
        // pending照会時には全行が存在し、その後に既存行だけが削除される競合。
        for (id in 1L..3L) check(rowState(id) == (0 to 1L))
        RuntimeEnvironment.getApplication().contentResolver.delete(TvContract.buildChannelUri(missingId), null, null)
        val progressFailure = IllegalStateException("取り消し進捗の通知失敗")
        val result =
            writer.finalizeSetupChannels(true, setOf(insertedId), setOf(1L, 2L, 3L)) {
                throw progressFailure
            }
        val commitFailure = result.commitFailure
        check(commitFailure is android.content.OperationApplicationException)
        check(commitFailure.suppressed.single() === progressFailure)
        check(result.rollbackFailure == null)
        check(rowState(1L) == (0 to 1L))
        check(rowState(missingId) == null)
        check(rowState(insertedId) == null)
        check(provider.committedBatches == 1)
    }

    private fun rowState(id: Long): Pair<Int, Long>? {
        val cursor =
            checkNotNull(
                RuntimeEnvironment.getApplication().contentResolver.query(
                    TvContract.buildChannelUri(id),
                    arrayOf(TvContract.Channels.COLUMN_BROWSABLE, TvContract.Channels.COLUMN_INTERNAL_PROVIDER_FLAG1),
                    null,
                    null,
                    null,
                ),
            )
        return cursor.use { if (it.moveToFirst()) it.getInt(0) to it.getLong(1) else null }
    }

    // AOSP TvProviderと同じSQLite transaction境界で、実ContentProviderOperationを実行する。
    open class VisibilityProvider : ContentProvider() {
        lateinit var database: SQLiteDatabase
        val updatedIds = mutableListOf<Long>()
        var committedBatches = 0
        var afterProgramIndex: (() -> Unit)? = null
        var afterProgramDeleteBatch: (() -> Unit)? = null
        val programDeleteBatches = mutableListOf<Int>()

        override fun onCreate(): Boolean {
            database = SQLiteDatabase.create(null)
            database.execSQL(
                """CREATE TABLE channels (_id INTEGER PRIMARY KEY, browsable INTEGER, internal_provider_flag1 INTEGER,
                    input_id TEXT, type TEXT, service_type TEXT, display_number TEXT, display_name TEXT,
                    original_network_id INTEGER, transport_stream_id INTEGER, service_id INTEGER,
                    searchable INTEGER, internal_provider_data BLOB)""",
            )
            database.execSQL(
                """CREATE TABLE programs (_id INTEGER PRIMARY KEY, package_name TEXT, channel_id INTEGER,
                    title TEXT, episode_title TEXT, event_id INTEGER, short_description TEXT, long_description TEXT,
                    start_time_utc_millis INTEGER, end_time_utc_millis INTEGER, audio_language TEXT,
                    video_width INTEGER, video_height INTEGER, broadcast_genre TEXT, canonical_genre TEXT,
                    content_rating TEXT, scrambled INTEGER, series_id TEXT, multi_series_id TEXT,
                    episode_display_number TEXT, internal_provider_data BLOB)""",
            )
            return true
        }

        override fun applyBatch(operations: ArrayList<ContentProviderOperation>): Array<ContentProviderResult> {
            database.beginTransaction()
            val results =
                try {
                    val batchResults = super.applyBatch(operations)
                    database.setTransactionSuccessful()
                    committedBatches++
                    batchResults
                } finally {
                    database.endTransaction()
                }
            if (operations.isNotEmpty() && operations.all { it.isDelete && it.uri.pathSegments.first() == "program" }) {
                programDeleteBatches += operations.size
                afterProgramDeleteBatch?.invoke()
            }
            return results
        }

        override fun insert(
            uri: Uri,
            values: ContentValues?,
        ): Uri {
            val row = ContentValues(checkNotNull(values))
            if (uri == TvContract.Programs.CONTENT_URI) {
                row.put(TvContract.Programs.COLUMN_PACKAGE_NAME, checkNotNull(context).packageName)
            }
            return ContentUris.withAppendedId(uri, database.insertOrThrow(table(uri), null, row))
        }

        private fun table(uri: Uri): String =
            when (uri.pathSegments.first()) {
                "channel" -> "channels"
                "program" -> "programs"
                else -> error("未対応URI: $uri")
            }

        override fun update(
            uri: Uri,
            values: ContentValues?,
            selection: String?,
            selectionArgs: Array<out String>?,
        ): Int {
            val id = ContentUris.parseId(uri)
            updatedIds += id
            return database.update(table(uri), values, "_id=?", arrayOf(id.toString()))
        }

        override fun delete(
            uri: Uri,
            selection: String?,
            selectionArgs: Array<out String>?,
        ): Int = database.delete(table(uri), "_id=?", arrayOf(ContentUris.parseId(uri).toString()))

        override fun query(
            uri: Uri,
            projection: Array<out String>?,
            selection: String?,
            selectionArgs: Array<out String>?,
            sortOrder: String?,
        ): Cursor {
            val predicates = mutableListOf<String>()
            val args = mutableListOf<String>()

            fun restrict(
                column: String,
                value: String?,
            ) {
                if (value != null) {
                    predicates += column
                    args += value
                }
            }
            restrict("_id=?", uri.pathSegments.getOrNull(1))
            restrict("input_id=?", uri.getQueryParameter("input"))
            restrict("channel_id=?", uri.getQueryParameter("channel"))
            restrict("end_time_utc_millis>=?", uri.getQueryParameter("start_time"))
            restrict("start_time_utc_millis<=?", uri.getQueryParameter("end_time"))
            check(selection == null && selectionArgs == null)
            val result =
                database.query(
                    table(uri),
                    projection,
                    predicates.joinToString(" AND ").ifEmpty { null },
                    args.toTypedArray(),
                    null,
                    null,
                    sortOrder,
                )
            if (uri.pathSegments.first() == "program" && uri.getQueryParameter("start_time") != null) {
                afterProgramIndex?.invoke()
            }
            return result
        }

        fun registeredRows(
            expected: JSONObject,
            phase: String,
        ): Map<Int, Long> {
            val rows = linkedMapOf<Int, Long>()
            database
                .rawQuery(
                    "SELECT _id,service_id,browsable,internal_provider_flag1,original_network_id,transport_stream_id " +
                        "FROM channels WHERE input_id=?",
                    arrayOf("real-ts-setup"),
                ).use { cursor ->
                    while (cursor.moveToNext()) {
                        val sid = cursor.getInt(1)
                        assertEquals(phase, null, rows.put(sid, cursor.getLong(0)))
                        assertEquals(phase, if (sid == 1432) 0 else 1, cursor.getInt(2))
                        assertEquals(phase, 0, cursor.getInt(3))
                        assertEquals(phase, expected.getInt("original_network_id"), cursor.getInt(4))
                        assertEquals(phase, expected.getInt("transport_stream_id"), cursor.getInt(5))
                    }
                }
            assertEquals(phase, setOf(1048, 1049, 1432), rows.keys)
            return rows
        }

        override fun getType(uri: Uri): String = TvContract.Channels.CONTENT_ITEM_TYPE
    }
}
