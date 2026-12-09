package com.maleicacid.tvinput.tis

import android.content.ContentInterface
import android.content.ContentProviderResult
import android.content.ContentResolver
import android.content.ContextWrapper
import android.database.MatrixCursor
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import org.robolectric.annotation.Implements
import java.lang.reflect.Proxy

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], shadows = [ProgramProviderOwnershipTest.WrappedResolver::class])
class ProgramProviderOwnershipTest {
    @Implements(ContentResolver::class)
    class WrappedResolver

    // 同一keyの別package行を含む実ContentResolver索引からupdate/insert要求まで一続きで検査する。
    // fixtureの列写像・2つの所有状態を同じ試験に保持し、標準整形後の固定入力の長さを許容する。
    @Suppress("LongMethod", "CyclomaticComplexMethod", "MaxLineLength")
    @Test
    fun updatesCompatibleOwnedRowsAndDeletesOnlyObsoleteOwnedRows() {
        val key =
            com.maleicacid.tvinput.common
                .ServiceKey(4, 16625, 101)
        val program =
            com.maleicacid.tvinput.db.ProgramRecord(
                key,
                10,
                """{"kind":"arib-event-v1","originalNetworkId":4,"transportStreamId":16625,"serviceId":101,"eventId":10}""",
                1_700_000_000_000L,
                1_800_000L,
                "News",
                "desc",
                casFactsCanonicalJson = testCasFacts(false),
            )
        val payload =
            (
                com.maleicacid.tvinput.aribsi.ProviderDataBridge
                    .buildProgramProviderData(program)
                    as com.maleicacid.tvinput.aribsi.ProviderDataBridge.Success
            ).bytes
        var includeOwn = true
        val operations = mutableListOf<TvProviderWriter.ProgramUpsertRequest>()
        val deletedIds = mutableListOf<Long>()
        var includeIncompatible = false
        val provider =
            Proxy.newProxyInstance(
                ContentInterface::class.java.classLoader,
                arrayOf(ContentInterface::class.java),
            ) { _, method, args ->
                when (method.name) {
                    "query" -> {
                        @Suppress("UNCHECKED_CAST")
                        val projection = args[1] as Array<String>
                        MatrixCursor(projection).apply {
                            val ids =
                                when {
                                    includeIncompatible -> listOf(1L, 2L, 100L)
                                    includeOwn -> listOf(1L, 100L)
                                    else -> listOf(100L)
                                }
                            ids.forEach { id ->
                                addRow(
                                    projection
                                        .map { column ->
                                            when (column) {
                                                "_id" -> id
                                                "package_name" -> if (id < 100L) "own.package" else "other.package"
                                                "internal_provider_data" -> if (includeIncompatible && id != 1L) byteArrayOf(1) else payload
                                                "start_time_utc_millis" -> program.startTimeMillis
                                                "end_time_utc_millis" -> program.startTimeMillis + program.durationMillis
                                                else -> null
                                            }
                                        }.toTypedArray(),
                                )
                            }
                        }
                    }

                    "applyBatch" -> {
                        val batch = args.first { it is ArrayList<*> } as ArrayList<*>
                        batch.forEach { operation ->
                            val delete = operation as android.content.ContentProviderOperation
                            check(delete.isDelete)
                            deletedIds += android.content.ContentUris.parseId(delete.uri)
                        }
                        Array(batch.size) { ContentProviderResult(1) }
                    }

                    else -> {
                        error("想定外のプロバイダー呼出し ${method.name}")
                    }
                }
            } as ContentInterface
        val resolver = ContentResolver.wrap(provider)
        val context =
            object : ContextWrapper(RuntimeEnvironment.getApplication()) {
                override fun getContentResolver() = resolver

                override fun getPackageName() = "own.package"
            }
        val androidWriter = TvProviderWriter(context, "test")
        val store =
            TvProviderWriter::class.java
                .getDeclaredField("channelStore")
                .apply { isAccessible = true }
                .get(androidWriter) as TvProviderWriter.ChannelStore
        val writer =
            TvProviderWriter(
                "test",
                object : TvProviderWriter.ChannelStore by store {
                    override fun upsertProgramsBatch(
                        requests: List<TvProviderWriter.ProgramUpsertRequest>,
                    ): Result<List<TvProviderWriter.ProgramUpsertOutcome>> {
                        operations += requests
                        return Result.success(requests.map { TvProviderWriter.ProgramUpsertOutcome(it.existingProgramId ?: 2L) })
                    }

                    override fun readCanonicalGenres(
                        channelId: Long,
                        programIds: Set<Long>,
                    ): Result<Map<Long, String?>> = Result.success(emptyMap())
                },
                testOnly = true,
            )
        val values = writer.programValues(1L, program, true)
        val publication =
            TvProviderWriter.PreparedProgramPublication(
                listOf(
                    TvProviderWriter.PreparedServicePrograms(
                        key,
                        1L,
                        listOf(program to values),
                        emptyList(),
                        verifiedEmptyActualPf = false,
                        pfNotBroadcast = false,
                    ),
                ),
                emptyList(),
            )
        val first = writer.upsertPreparedPrograms(publication)
        check(first.failures.isEmpty() && first.updated == 1)
        check(operations.single().existingProgramId == 1L)
        operations.clear()
        includeOwn = false
        val second = writer.upsertPreparedPrograms(publication)
        check(second.failures.isEmpty() && second.inserted == 1)
        check(operations.single().existingProgramId == null)
        includeIncompatible = true
        val deleted =
            store
                .deleteObsoletePrograms(
                    1L,
                    setOf(program.stableIdentity),
                    program.startTimeMillis,
                    program.startTimeMillis + program.durationMillis,
                ).getOrThrow()
        check(deleted == 1 && deletedIds == listOf(2L))
    }
}
