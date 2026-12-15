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

    @Before
    fun setUp() {
        val context = RuntimeEnvironment.getApplication()
        provider = VisibilityProvider()
        provider.attachInfo(context, ProviderInfo().apply { authority = TvContract.AUTHORITY })
        ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
        writer = TvProviderWriter(context, "visibility-test")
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
            try {
                val results = super.applyBatch(operations)
                database.setTransactionSuccessful()
                committedBatches++
                return results
            } finally {
                database.endTransaction()
            }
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
            return database.query(
                table(uri),
                projection,
                predicates.joinToString(" AND ").ifEmpty { null },
                args.toTypedArray(),
                null,
                null,
                sortOrder,
            )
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
