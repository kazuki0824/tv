// テストの入力・期待値を本体の定数と独立した具体値で記述する。
@file:Suppress("MagicNumber")

package com.maleicacid.tvinput.tis

import android.content.ContentValues
import android.media.tv.TvContract
import com.maleicacid.tvinput.aribsi.AribComponentEntry
import com.maleicacid.tvinput.aribsi.AribComponents
import com.maleicacid.tvinput.aribsi.AribContentGenre
import com.maleicacid.tvinput.aribsi.AribFreeCaMode
import com.maleicacid.tvinput.aribsi.AribParentalRating
import com.maleicacid.tvinput.aribsi.AribRatingMapper
import com.maleicacid.tvinput.aribsi.AribSeries
import com.maleicacid.tvinput.aribsi.ProviderDataBridge
import com.maleicacid.tvinput.common.FrequencyHz
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.common.TsPid
import com.maleicacid.tvinput.db.ChannelRecord
import com.maleicacid.tvinput.db.ProgramDescriptors
import com.maleicacid.tvinput.db.ProgramRecord
import org.junit.Test

class TvProviderWriterR51FixTest {
    private val key = ServiceKey(4, 16625, 101)

    // 一つの契約の試験集合・時系列を保持し、検証シナリオを分断しない。
    @Suppress("LongMethod")
    @Test
    fun optionalProgramColumnsKeepPartialValuesAndClearAuthoritativeAbsence() {
        val store = MergeStore()
        val writer = TvProviderWriter("input.test", store, testOnly = true)
        writer.upsertChannels(
            listOf(
                ChannelRecord(
                    key,
                    0x01,
                    "101",
                    "NHK",
                    FrequencyHz(473_142_857L),
                    casFactsCanonicalJson =
                        com.maleicacid.tvinput.tis
                            .testCasFacts(false),
                ),
            ),
        )
        val rating15 =
            requireNotNull(
                AribRatingMapper.toTvContentRatingString(
                    AribParentalRating("JPN", 15),
                    AribRatingMapper.BroadcastProfile.BS_CS,
                ),
            )
        val p =
            ProgramRecord(
                key,
                1,
                "p1",
                1_700_000_000_000L,
                1_800_000L,
                "title",
                "desc",
                canonicalGenres = listOf("NEWS"),
                descriptors =
                    ProgramDescriptors(
                        contentGenres = listOf(AribContentGenre(0x0, 0x0, aribName = "ニュース/報道/定時・総合")),
                        broadcastGenre = "ARIB(0x0/0x0):ニュース/報道/定時・総合",
                        scrambled = false,
                        freeCaMode = AribFreeCaMode(raw = 0, scrambled = false),
                        series = AribSeries(seriesId = 100, episodeNumber = 3, lastEpisodeNumber = 12, name = null),
                        components =
                            AribComponents(
                                audio =
                                    listOf(
                                        AribComponentEntry(
                                            esPid = TsPid(256),
                                            streamType = 0x0f,
                                            componentTag = 1,
                                            componentType = 3,
                                            codec = "AAC",
                                            language = "jpn",
                                            parseStatus = com.maleicacid.tvinput.aribsi.SiParseStatus.OK,
                                        ),
                                    ),
                            ),
                    ),
                contentRatings = listOf(rating15),
                casFactsCanonicalJson =
                    com.maleicacid.tvinput.tis
                        .testCasFacts(false),
            )
        writer.upsertPrograms(listOf(p))
        val absentOptionalValues =
            p.copy(
                title = "",
                shortDescription = "",
                description = "",
                canonicalGenres = emptyList(),
                descriptors = ProgramDescriptors(),
                contentRatings = emptyList(),
            )
        writer.upsertPrograms(listOf(absentOptionalValues))
        var values = store.programs.values.single()
        check(values.getAsString(TvContract.Programs.COLUMN_TITLE) == "title")
        check(values.getAsString(TvContract.Programs.COLUMN_SHORT_DESCRIPTION) == "desc")
        check(values.getAsString(TvContract.Programs.COLUMN_AUDIO_LANGUAGE) == "jpn")
        check(values.getAsString(TvContract.Programs.COLUMN_CANONICAL_GENRE) != null)
        check(values.getAsString(TvContract.Programs.COLUMN_CONTENT_RATING) != null)
        check(values.getAsInteger(TvProviderWriter.COLUMN_SERIES_ID) == 100)
        check(values.getAsString(TvProviderWriter.COLUMN_EPISODE_DISPLAY_NUMBER) == "3")

        val authoritativeWindow =
            ProgramPublishCoordinator.EpgUpdateWindow(
                serviceKey = key,
                windowStartMs = p.startTimeMillis,
                windowEndMs = p.startTimeMillis + p.durationMillis,
                validProgramKeys = setOf(ProviderDataBridge.buildProgramKey(p)),
                deletionAuthoritative = true,
            )
        writer.upsertProgramsForWindows(listOf(absentOptionalValues), listOf(authoritativeWindow))
        values = store.programs.values.single()
        check(values.get(TvContract.Programs.COLUMN_TITLE) == null)
        check(values.get(TvContract.Programs.COLUMN_SHORT_DESCRIPTION) == null)
        check(values.get(TvContract.Programs.COLUMN_AUDIO_LANGUAGE) == null)
        check(values.get(TvContract.Programs.COLUMN_BROADCAST_GENRE) == null)
        check(values.get(TvContract.Programs.COLUMN_CANONICAL_GENRE) == null)
        check(values.get(TvContract.Programs.COLUMN_CONTENT_RATING) == null)
        check(values.get(TvProviderWriter.COLUMN_SCRAMBLED) == null)
        check(values.get(TvProviderWriter.COLUMN_SERIES_ID) == null)
        check(values.get(TvProviderWriter.COLUMN_EPISODE_DISPLAY_NUMBER) == null)
        check(values.get("item_count") == null)
    }

    // 単一→複数／複数→単一の同一KEEP契約を一続きの時系列で検証する。
    @Suppress("LongMethod")
    @Test
    fun partialSeriesShapeChangeKeepsOppositeSeriesColumn() {
        val store = MergeStore()
        val writer = TvProviderWriter("input.test", store, testOnly = true)
        writer.upsertChannels(
            listOf(
                ChannelRecord(
                    key,
                    0x01,
                    "101",
                    "NHK",
                    FrequencyHz(473_142_857L),
                    casFactsCanonicalJson =
                        com.maleicacid.tvinput.tis
                            .testCasFacts(false),
                ),
            ),
        )
        val base =
            ProgramRecord(
                key,
                1,
                "p1",
                1_700_000_000_000L,
                1_800_000L,
                "title",
                "desc",
                casFactsCanonicalJson =
                    com.maleicacid.tvinput.tis
                        .testCasFacts(false),
            )
        val nonAuthoritativeWindow =
            ProgramPublishCoordinator.EpgUpdateWindow(
                serviceKey = key,
                windowStartMs = base.startTimeMillis,
                windowEndMs = base.startTimeMillis + base.durationMillis,
                validProgramKeys = setOf(ProviderDataBridge.buildProgramKey(base)),
                deletionAuthoritative = false,
            )
        val single =
            base.copy(
                descriptors =
                    ProgramDescriptors(
                        series = AribSeries(seriesId = 100, episodeNumber = 3, lastEpisodeNumber = 12, name = null),
                    ),
            )
        val multiple =
            base.copy(
                descriptors =
                    ProgramDescriptors(
                        seriesCandidates =
                            listOf(
                                AribSeries(seriesId = 100, episodeNumber = 3, lastEpisodeNumber = 12, name = null),
                                AribSeries(seriesId = 200, episodeNumber = 4, lastEpisodeNumber = 13, name = null),
                            ),
                    ),
            )

        val singleValues =
            writer
                .prepareProgramPublication(listOf(single), listOf(nonAuthoritativeWindow))
                .services
                .single()
                .programs
                .single()
                .second
        check(singleValues.containsKey(TvProviderWriter.COLUMN_SERIES_ID))
        check(!singleValues.containsKey(TvProviderWriter.COLUMN_MULTI_SERIES_ID))

        val multiValues =
            writer
                .prepareProgramPublication(listOf(multiple), listOf(nonAuthoritativeWindow))
                .services
                .single()
                .programs
                .single()
                .second
        check(!multiValues.containsKey(TvProviderWriter.COLUMN_SERIES_ID))
        check(multiValues.getAsString(TvProviderWriter.COLUMN_MULTI_SERIES_ID) == "100,200")
    }

    @Test fun genreReadbackKeepsDirectProjectionSeparateFromProviderObservation() {
        val store = MergeStore()
        val writer = TvProviderWriter("input.test", store, testOnly = true)
        writer.upsertChannels(
            listOf(
                ChannelRecord(
                    key,
                    0x01,
                    "101",
                    "NHK",
                    FrequencyHz(473_142_857L),
                    casFactsCanonicalJson =
                        com.maleicacid.tvinput.tis
                            .testCasFacts(false),
                ),
            ),
        )
        val program =
            ProgramRecord(
                key,
                1,
                "p1",
                1_700_000_000_000L,
                1_800_000L,
                "番組",
                "本文",
                canonicalGenres = listOf("NEWS"),
                casFactsCanonicalJson =
                    com.maleicacid.tvinput.tis
                        .testCasFacts(false),
            )
        store.genreReadback = Result.success("MOVIES")
        val first = writer.upsertPrograms(listOf(program))
        check(first.inserted == 1 && first.failures.isEmpty())
        val diagnostic = first.genreDiagnostics.single()
        check(diagnostic.directlySetCanonicalGenre == "NEWS")
        check(diagnostic.readBackCanonicalGenre == "MOVIES")
        check(diagnostic.readFailure == null)
        store.genreReadback = Result.failure(IllegalStateException("読戻し失敗"))
        val second = writer.upsertPrograms(listOf(program.copy(title = "更新した番組")))
        check(second.updated == 1 && second.failures.isEmpty())
        check(second.genreDiagnostics.single().readFailure == "読戻し失敗")
    }

    // 一つの契約の試験集合・時系列を保持し、検証シナリオを分断しない。
    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("LongMethod", "MaxLineLength")
    @Test
    fun publicationUsesCurrentChannelAndReusesOnlyRegisteredLiveInputs() {
        val store = MergeStore()
        val writer = TvProviderWriter("input.test", store, testOnly = true)
        writer.upsertChannels(
            listOf(
                ChannelRecord(
                    key,
                    0x01,
                    "101",
                    "NHK",
                    FrequencyHz(473_142_857L),
                    casFactsCanonicalJson =
                        com.maleicacid.tvinput.tis
                            .testCasFacts(false),
                ),
            ),
        )
        val program =
            ProgramRecord(
                key,
                1,
                "p1",
                1_700_000_000_000L,
                1_800_000L,
                "番組",
                "本文",
                casFactsCanonicalJson =
                    com.maleicacid.tvinput.tis
                        .testCasFacts(false),
            )
        val window =
            ProgramPublishCoordinator.EpgUpdateWindow(
                key,
                program.startTimeMillis,
                program.startTimeMillis + program.durationMillis,
                setOf(ProviderDataBridge.buildProgramKey(program)),
            )
        val plan = writer.prepareProgramPublication(listOf(program), listOf(window))
        val values =
            plan.services
                .single()
                .programs
                .single()
                .second
        check(values.getAsLong(TvContract.Programs.COLUMN_CHANNEL_ID) == 1L)
        check(!values.containsKey(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA))
        writer.upsertPreparedPrograms(plan)
        check(
            store.programs.values
                .single()
                .getAsByteArray(
                    TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA,
                ).contentEquals((ProviderDataBridge.buildProgramProviderData(program) as ProviderDataBridge.Success).bytes),
        )
        val coordinator = ProgramPublishCoordinator(writer)
        check(coordinator.publish(ChannelScanController.PublishMode.SETUP_SCAN, listOf(program), null).skippedUnchanged == 1)
        store.channels[17L] = requireNotNull(store.channels.remove(1L))
        store.removeProgramsForChannel(1L)
        check(coordinator.publish(ChannelScanController.PublishMode.SETUP_SCAN, listOf(program), null).inserted == 1)
        check(
            store.programs.values
                .single()
                .getAsLong(TvContract.Programs.COLUMN_CHANNEL_ID) == 17L,
        )
        val queriesBeforeLive = store.programIndexQueries
        val mode = ChannelScanController.PublishMode.LIVE_TUNE_REFRESH
        val unregistered = program.copy(serviceKey = ServiceKey(key.originalNetworkId, key.transportStreamId, key.serviceId + 1))
        repeat(10) { index ->
            check(coordinator.publish(mode, listOf(program, unregistered.copy(title = index.toString())), null).updated == 0)
        }
        check(store.programIndexQueries == queriesBeforeLive + 1)
        repeat(10) {
            coordinator.invalidateProviderState()
            val result = coordinator.publish(mode, listOf(program), null)
            check(result.skippedUnchanged == 1 && result.changed == 0 && result.failures.isEmpty())
        }
        check(store.programIndexQueries == queriesBeforeLive + 11)
    }

    // 必須store操作を一つのrow所有者へ明示実装し、fixtureの状態を分散しない。
    @Suppress("TooManyFunctions")
    private class MergeStore : TvProviderWriter.ChannelStore {
        private var nextChannelId = 1L
        private var nextProgramId = 100L
        val channels = LinkedHashMap<Long, ContentValues>()
        val programs = LinkedHashMap<Long, ContentValues>()
        var genreReadback: Result<String?> = Result.success(null)
        var programIndexQueries = 0
            private set

        override fun readCanonicalGenres(
            channelId: Long,
            programIds: Set<Long>,
        ): Result<Map<Long, String?>> = genreReadback.map { genre -> programIds.associateWith { genre } }

        override fun indexInitialBrowsablePendingChannelIds(keys: Set<ServiceKey>): Result<Map<ServiceKey, Long>> =
            Result.success(
                channels.entries
                    .mapNotNull { (id, values) ->
                        if (values.getAsLong(TvContract.Channels.COLUMN_INTERNAL_PROVIDER_FLAG1) != 1L) {
                            null
                        } else {
                            val key =
                                ServiceKey(
                                    values.getAsInteger(TvContract.Channels.COLUMN_ORIGINAL_NETWORK_ID),
                                    values.getAsInteger(TvContract.Channels.COLUMN_TRANSPORT_STREAM_ID),
                                    values.getAsInteger(TvContract.Channels.COLUMN_SERVICE_ID),
                                )
                            if (key in keys) key to id else null
                        }
                    }.toMap(),
            )

        fun removeProgramsForChannel(channelId: Long) {
            val ids =
                programs
                    .filterValues { values ->
                        values.getAsLong(TvContract.Programs.COLUMN_CHANNEL_ID) == channelId
                    }.keys
                    .toList()
            ids.forEach(programs::remove)
        }

        override fun indexExistingChannelIds(
            keys: Set<ServiceKey>,
            satelliteServices: MutableSet<ServiceKey>?,
        ): Result<Map<ServiceKey, Long>> =
            Result.success(
                buildMap {
                    channels.forEach { (id, values) ->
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
            val id = nextChannelId++
            channels[id] = ContentValues(values)
            return Result.success(id)
        }

        override fun updateChannel(
            channelId: Long,
            values: ContentValues,
        ): Result<Int> {
            channels[channelId]?.putAll(values)
            return Result.success(1)
        }

        // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
        @Suppress("MaxLineLength")
        override fun indexExistingProgramsForService(channelId: Long): Result<Map<String, Long>> =
            Result.success(
                programs.entries
                    .mapNotNull { (id, v) ->
                        val key =
                            TvProviderWriter.parseProgramKey(v.getAsByteArray(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA))
                                ?: return@mapNotNull null
                        key to id
                    }.toMap(),
            )

        override fun indexExistingProgramEntriesForWindow(
            channelId: Long,
            windowStartMs: Long,
            windowEndMs: Long,
        ): Result<TvProviderWriter.ExistingProgramIndex> {
            programIndexQueries++
            return Result.success(
                TvProviderWriter.ExistingProgramIndex(
                    programs.entries
                        .mapNotNull { (id, values) ->
                            if (values.getAsLong(TvContract.Programs.COLUMN_CHANNEL_ID) != channelId) {
                                return@mapNotNull null
                            }
                            val start = values.getAsLong(TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS)
                            val end = values.getAsLong(TvContract.Programs.COLUMN_END_TIME_UTC_MILLIS)
                            if (end <= windowStartMs || start >= windowEndMs) return@mapNotNull null
                            val key =
                                TvProviderWriter.parseProgramKey(
                                    values.getAsByteArray(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA),
                                ) ?: return@mapNotNull null
                            key to TvProviderWriter.ExistingProgramIndexEntry(id, start, end, ContentValues(values))
                        }.groupBy({ it.first }, { it.second }),
                ),
            )
        }

        override fun deleteObsoletePrograms(
            channelId: Long,
            validProgramKeys: Set<String>,
            windowStartMs: Long,
            windowEndMs: Long,
        ): Result<Int> = testDeleteObsoletePrograms(programs, channelId, validProgramKeys, windowStartMs, windowEndMs)

        override fun upsertProgramsBatch(
            requests: List<TvProviderWriter.ProgramUpsertRequest>,
        ): Result<List<TvProviderWriter.ProgramUpsertOutcome>> =
            testUpsertProgramsBatch(
                programs,
                requests,
                allocateId = { nextProgramId++ },
            )
    }
}
