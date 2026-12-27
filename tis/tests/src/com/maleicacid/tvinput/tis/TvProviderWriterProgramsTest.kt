// テストの入力・期待値を本体の定数と独立した具体値で記述する。
@file:Suppress("MagicNumber")

package com.maleicacid.tvinput.tis

import android.content.ContentValues
import android.database.MatrixCursor
import android.media.tv.TvContract
import androidx.test.ext.junit.runners.AndroidJUnit4
import com.maleicacid.tvinput.aribsi.AribComponentEntry
import com.maleicacid.tvinput.aribsi.AribComponents
import com.maleicacid.tvinput.aribsi.AribContentGenre
import com.maleicacid.tvinput.aribsi.AribEvent
import com.maleicacid.tvinput.aribsi.AribEventDescriptors
import com.maleicacid.tvinput.aribsi.AribEventGroup
import com.maleicacid.tvinput.aribsi.AribEventGroupReference
import com.maleicacid.tvinput.aribsi.AribExtendedEventText
import com.maleicacid.tvinput.aribsi.AribExtendedItem
import com.maleicacid.tvinput.aribsi.AribFreeCaMode
import com.maleicacid.tvinput.aribsi.AribParentalRating
import com.maleicacid.tvinput.aribsi.AribProgramSource
import com.maleicacid.tvinput.aribsi.AribRatingMapper
import com.maleicacid.tvinput.aribsi.AribScheduleDetailObservation
import com.maleicacid.tvinput.aribsi.AribSeries
import com.maleicacid.tvinput.aribsi.AribShortEventText
import com.maleicacid.tvinput.aribsi.EitInstanceState
import com.maleicacid.tvinput.aribsi.EpgScheduleDetails
import com.maleicacid.tvinput.aribsi.EpgSectionPolicy
import com.maleicacid.tvinput.aribsi.EventModelMapper
import com.maleicacid.tvinput.aribsi.ProviderDataBridge
import com.maleicacid.tvinput.aribsi.SiDiscoveryProfile
import com.maleicacid.tvinput.common.FrequencyHz
import com.maleicacid.tvinput.common.NetworkId16
import com.maleicacid.tvinput.common.ServiceId16
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.common.TransportStreamId16
import com.maleicacid.tvinput.common.TsPid
import com.maleicacid.tvinput.db.ChannelRecord
import com.maleicacid.tvinput.db.ProgramDescriptors
import com.maleicacid.tvinput.db.ProgramRecord
import org.json.JSONObject
import org.junit.Test
import org.junit.runner.RunWith
import java.time.Instant
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit

// 一つの契約の試験集合・時系列を保持し、検証シナリオを分断しない。
@Suppress("LargeClass", "TooManyFunctions")
@RunWith(AndroidJUnit4::class)
class TvProviderWriterProgramsTest {
    @Test
    fun testStoreBatchFailureDoesNotCommitEarlierOperations() {
        val original = ContentValues().apply { put(TvContract.Programs.COLUMN_TITLE, "旧行") }
        val rows = linkedMapOf(1L to original)
        val changed = ContentValues().apply { put(TvContract.Programs.COLUMN_TITLE, "更新") }
        val requests =
            listOf(
                TvProviderWriter.ProgramUpsertRequest(1L, changed),
                TvProviderWriter.ProgramUpsertRequest(null, changed),
            )
        val result = testUpsertProgramsBatch(rows, requests) { error("batch挿入失敗") }
        check(result.isFailure && rows.size == 1)
        check(rows.getValue(1L).getAsString(TvContract.Programs.COLUMN_TITLE) == "旧行")
    }

    @Test
    fun untimedProgramIndexFallbackFailsClosed() {
        val store =
            object : TvProviderWriter.ChannelStore {
                override fun indexExistingChannelIds(
                    keys: Set<ServiceKey>,
                    satelliteServices: MutableSet<ServiceKey>?,
                ): Result<Map<ServiceKey, Long>> = Result.success(keys.associateWith { 1L })

                override fun insertChannel(values: ContentValues): Result<Long?> = Result.success(1L)

                override fun updateChannel(
                    channelId: Long,
                    values: ContentValues,
                ): Result<Int> = Result.success(1)
            }
        val writer = TvProviderWriter("input.test", store, testOnly = true)
        val publication = writer.prepareProgramPublication(emptyList(), emptyList(), setOf(key))
        val outcome = writer.upsertPreparedPrograms(publication)
        check(outcome.succeededServiceKeys.isEmpty())
        check(outcome.failures.single().operation == "program-index-query")
        check(store.indexExistingProgramsForService(1L).isFailure)
        check(store.indexExistingProgramEntriesForWindow(1L, 0L, 1L).isFailure)
        check(store.upsertProgramsBatch(emptyList()).isFailure)
        check(store.readCanonicalGenres(1L, setOf(1L)).isFailure)
        check(store.deleteObsoletePrograms(1L, emptySet(), 0L, 1L).isFailure)
    }

    @Suppress("MaxLineLength")
    private fun seedPresentFollowing(writer: TvProviderWriter): Pair<ProgramRecord, ProgramRecord> {
        writer.upsertChannels(
            listOf(
                ChannelRecord(
                    key,
                    0x01,
                    "101",
                    "NHK",
                    FrequencyHz(473_142_857L),
                    casFactsCanonicalJson = testCasFacts(false),
                ),
            ),
        )
        val first =
            ProgramRecord(
                key,
                10,
                "{\"kind\":\"arib-event-v1\",\"originalNetworkId\":4,\"transportStreamId\":16625,\"serviceId\":101,\"eventId\":10}",
                1_700_000_000_000L,
                1_800_000L,
                "first",
                "first",
                casFactsCanonicalJson = testCasFacts(false),
            )
        val second =
            first.copy(
                eventId = 11,
                stableIdentity =
                    "{\"kind\":\"arib-event-v1\",\"originalNetworkId\":4,\"transportStreamId\":16625,\"serviceId\":101,\"eventId\":11}",
                startTimeMillis = first.startTimeMillis + first.durationMillis,
                title = "second",
            )
        val result = writer.upsertPrograms(listOf(first, second))
        check(result.inserted == 2) { result.toString() }
        return first to second
    }

    @Test
    fun oldProgramV1IsReplacedByNormalAuthoritativePublication() {
        val store = FakeStore()
        val writer = TvProviderWriter("input.test", store, testOnly = true)
        val (first, second) = seedPresentFollowing(writer)
        val blob = TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA
        val old = store.programs.values.single { it.getAsString(TvContract.Programs.COLUMN_TITLE) == first.title }
        val v1 = org.json.JSONObject(old.getAsByteArray(blob).toString(Charsets.UTF_8)).put("schemaVersion", 1)
        old.put(blob, v1.toString().toByteArray())
        check(ProviderDataBridge.extractProgramKeyResult(old.getAsByteArray(blob)) == null)
        val window =
            ProgramPublishCoordinator.EpgUpdateWindow(
                key,
                first.startTimeMillis,
                first.startTimeMillis + first.durationMillis,
                setOf(ProviderDataBridge.buildProgramKey(first)),
                deletionAuthoritative = true,
            )
        val result = writer.upsertProgramsForWindows(listOf(first.copy(title = "更新済み")), listOf(window))
        check(result.failures.isEmpty() && result.inserted == 1 && result.deleted == 1) { result.toString() }
        val current = store.programs.values.single { it.getAsString(TvContract.Programs.COLUMN_TITLE) == "更新済み" }
        check(org.json.JSONObject(current.getAsByteArray(blob).toString(Charsets.UTF_8)).getInt("schemaVersion") == 2)
        check(store.programs.size == 2)
        check(store.programs.values.any { it.getAsString(TvContract.Programs.COLUMN_TITLE) == second.title })
    }

    @Test
    fun extendedScheduleWaitsForBasicWhenOnlyInvalidOccurrenceExists() {
        for (table in listOf(0x58, 0x68)) {
            for (legacy in listOf(true, false)) {
                val store = FakeStore()
                val writer = TvProviderWriter("input.test", store, testOnly = true)
                val (seed, _) = seedPresentFollowing(writer)
                store.programs.clear()
                val basic = seed.copy(source = seed.source.copy(tableId = 0x50), title = "基本番組")
                check(writer.upsertProgramsForWindows(listOf(basic), emptyList()).inserted == 1)
                val id = store.programs.keys.single()
                val old = store.programs.getValue(id)
                val blob = TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA
                if (legacy) {
                    val v1 = JSONObject(old.getAsByteArray(blob).toString(Charsets.UTF_8)).put("schemaVersion", 1)
                    old.put(blob, v1.toString().toByteArray())
                }
                val original = old.getAsByteArray(blob).copyOf()
                val detailItem = AribExtendedItem("jpn", "制作", "長形式の詳細")
                val detail =
                    basic.copy(
                        title = "",
                        description = "",
                        shortDescription = "",
                        descriptors = ProgramDescriptors(extendedItems = listOf(detailItem)),
                        source = basic.source.copy(tableId = table),
                    )
                repeat(2) {
                    val result = writer.upsertProgramsForWindows(listOf(detail), emptyList())
                    check(result.failures.isEmpty() && result.inserted == 0 && result.deleted == 0) {
                        result.toString()
                    }
                    check((key in result.succeededServiceKeys) != legacy) { result.toString() }
                    check(store.programs.keys == setOf(id))
                    val row = store.programs.getValue(id)
                    check(row.getAsString(TvContract.Programs.COLUMN_TITLE) == "基本番組")
                    if (legacy) {
                        check(row.getAsByteArray(blob).contentEquals(original))
                    } else {
                        check(row.getAsByteArray(blob).utf8Contains("長形式の詳細"))
                    }
                }
                val complete = basic.copy(descriptors = detail.descriptors)
                val result = writer.upsertProgramsForWindows(listOf(complete), emptyList())
                check(result.failures.isEmpty() && key in result.succeededServiceKeys) { result.toString() }
                check(store.programs.size == 1)
                val row = store.programs.values.single()
                check(row.getAsString(TvContract.Programs.COLUMN_TITLE) == "基本番組")
                check(JSONObject(row.getAsByteArray(blob).toString(Charsets.UTF_8)).getInt("schemaVersion") == 2)
                check(row.getAsByteArray(blob).utf8Contains("長形式の詳細"))
            }
        }
    }

    @Test
    fun scheduleOnlyReplacesInvalidSameOccurrenceWithCorrectedEndAndRetriesCleanup() {
        val store = FakeStore()
        val writer = TvProviderWriter("input.test", store, testOnly = true)
        val (first, second) = seedPresentFollowing(writer)
        val blob = TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA
        val firstId =
            store.programs.entries
                .single { it.value.getAsString(TvContract.Programs.COLUMN_TITLE) == first.title }
                .key
        val old = store.programs.getValue(firstId)
        val v1 = org.json.JSONObject(old.getAsByteArray(blob).toString(Charsets.UTF_8)).put("schemaVersion", 1)
        old.put(blob, v1.toString().toByteArray())
        old.put(TvContract.Programs.COLUMN_CONTENT_RATING, "old.rating")
        val duplicate = ContentValues(old)
        store.programs[10_000L] = duplicate
        store.programs[10_001L] = ContentValues(old).apply { put(TvContract.Programs.COLUMN_EVENT_ID, second.eventId) }
        store.programs[10_002L] =
            ContentValues(old).apply {
                put(TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS, first.startTimeMillis - 1L)
            }
        val schedule =
            first.copy(
                title = "schedule",
                contentRatings = emptyList(),
                durationMillis = first.durationMillis - 1L,
                source = first.source.copy(tableId = 0x50),
            )
        store.failInvalidCleanupOnce = true
        val failed = writer.upsertProgramsForWindows(listOf(schedule), emptyList())
        check(failed.failures.single().operation == "program-replace-invalid")
        check(failed.inserted == 1 && failed.deleted == 0)
        val retried = writer.upsertProgramsForWindows(listOf(schedule), emptyList())
        check(retried.failures.isEmpty() && retried.inserted == 0 && retried.deleted == 2) { retried.toString() }
        check(firstId !in store.programs && 10_000L !in store.programs)
        check(10_001L in store.programs && 10_002L in store.programs)
        val current = store.programs.values.single { it.getAsString(TvContract.Programs.COLUMN_TITLE) == "schedule" }
        check(current.getAsString(TvContract.Programs.COLUMN_CONTENT_RATING) == null)
        val end = current.getAsLong(TvContract.Programs.COLUMN_END_TIME_UTC_MILLIS)
        check(end == first.startTimeMillis + schedule.durationMillis)
    }

    @Test
    fun concurrentLiveAndDailyPublicationKeepsOnePresentRow() {
        val store = FakeStore()
        val live = TvProviderWriter("input.test", store, testOnly = true)
        val daily = TvProviderWriter("input.test", store, testOnly = true)
        val (present, _) = seedPresentFollowing(live)
        store.programs.clear()
        val schedule = present.copy(title = "schedule", source = present.source.copy(tableId = 0x50))
        val liveIndexed = CountDownLatch(1)
        val dailyStarted = CountDownLatch(1)
        val dailyFinished = CountDownLatch(1)
        store.afterProgramIndex = {
            if (liveIndexed.count > 0) {
                liveIndexed.countDown()
                check(dailyStarted.await(5, TimeUnit.SECONDS))
                // 直列化前の実装では、最初の照会後に別writerが空の同一区間へ挿入できる。
                dailyFinished.await(1, TimeUnit.SECONDS)
            }
        }
        val worker = Executors.newSingleThreadExecutor()
        try {
            val liveResult =
                worker.submit<ProgramPublishCoordinator.ProgramPublishResult> {
                    ProgramPublishCoordinator(live).publishWithUpdates(
                        ChannelScanController.PublishMode.LIVE_TUNE_REFRESH,
                        listOf(present),
                        emptyList(),
                        setOf(key),
                    )
                }
            check(liveIndexed.await(5, TimeUnit.SECONDS))
            dailyStarted.countDown()
            val dailyResult =
                ProgramPublishCoordinator(daily).publishWithUpdates(
                    ChannelScanController.PublishMode.BOOT_EPG_SYNC,
                    listOf(schedule),
                    emptyList(),
                    setOf(key),
                )
            dailyFinished.countDown()
            val result = liveResult.get(5, TimeUnit.SECONDS)
            check(result.failures.isEmpty() && dailyResult.failures.isEmpty())
            check(result.inserted + dailyResult.inserted == 1)
            check(
                store.programs.values
                    .single()
                    .getAsString(TvContract.Programs.COLUMN_TITLE) == present.title,
            )
        } finally {
            dailyStarted.countDown()
            dailyFinished.countDown()
            worker.shutdownNow()
        }
    }

    @Test
    fun multipleProgramsUseOneProviderIndexQueryPerService() {
        val store = FakeStore()
        val writer = TvProviderWriter("input.test", store, testOnly = true)
        val (first, _) = seedPresentFollowing(writer)
        check(store.programWindowQueryCount == 1) { "queries=${store.programWindowQueryCount}" }
        val schedule = first.copy(title = "older schedule", source = first.source.copy(tableId = 0x60))
        val replay = writer.upsertProgramsForWindows(listOf(schedule), emptyList())
        check(replay.failures.isEmpty() && replay.updated == 0 && replay.inserted == 0)
        check(store.programs.values.any { it.getAsString(TvContract.Programs.COLUMN_TITLE) == "first" })
        val detail =
            schedule.copy(
                title = "",
                description = "出演者の詳細",
                descriptors = ProgramDescriptors(extendedTexts = listOf(AribExtendedEventText("jpn", "出演者の詳細"))),
                source = schedule.source.copy(tableId = 0x68),
            )
        check(writer.upsertProgramsForWindows(listOf(detail), emptyList()).updated == 1)
        check(writer.upsertProgramsForWindows(listOf(first.copy(title = "改題")), emptyList()).updated == 1)
        val row = store.programs.values.single { it.getAsString(TvContract.Programs.COLUMN_TITLE) == "改題" }
        check(row.getAsString(TvContract.Programs.COLUMN_LONG_DESCRIPTION) == "出演者の詳細")
        check(row.getAsByteArray(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA).utf8Contains("出演者の詳細"))
        val storedBytes = row.getAsByteArray(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA)
        check(ProviderDataBridge.buildProgramProviderData(first, storedBytes) is ProviderDataBridge.Success)
        check(ProviderDataBridge.buildProgramProviderData(first, "{}".toByteArray()) is ProviderDataBridge.Failure)
        val invalidBytes = byteArrayOf(0xff.toByte())
        check(ProviderDataBridge.buildProgramProviderData(first, invalidBytes) is ProviderDataBridge.Failure)
        val video = AribComponentEntry(esPid = TsPid(0x101), text = "HD")
        val updatedBasic =
            first.copy(
                descriptors =
                    first.descriptors.copy(
                        shortEvents =
                            listOf(
                                AribShortEventText("jpn", "番組", ""),
                            ),
                        components = first.descriptors.components.copy(video = listOf(video)),
                    ),
            )
        check(writer.upsertProgramsForWindows(listOf(updatedBasic), emptyList()).updated == 1)

        val eventColumn = TvContract.Programs.COLUMN_EVENT_ID

        fun currentRow() = store.programs.values.single { it.getAsInteger(eventColumn) == first.eventId }

        fun description() = currentRow().getAsString(TvContract.Programs.COLUMN_LONG_DESCRIPTION)
        check(description() == "出演者の詳細\n映像: HD")
        val englishTexts = listOf(AribExtendedEventText("eng", "English"))
        for (update in listOf(detail, updatedBasic.copy(title = "改訂基本"))) {
            val english = update.copy(descriptors = update.descriptors.copy(extendedTexts = englishTexts))
            check(writer.upsertProgramsForWindows(listOf(english), emptyList()).updated == 1)
            check(description() == "出演者の詳細\n映像: HD")
            val blob = currentRow().getAsByteArray(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA)
            check(blob.utf8Contains("出演者の詳細") && blob.utf8Contains("English"))
        }
        val bytes = currentRow().getAsByteArray(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA)
        val replayed = writer.upsertProgramsForWindows(listOf(detail), emptyList())
        check(replayed.failures.isEmpty() && replayed.updated == 0)
        check(currentRow().getAsByteArray(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA).contentEquals(bytes))
        verifyLongDescriptionSurvivesBlobLimit()
        verifyScheduleDetailsSurvivePresentFollowingReplay()
        verifyScheduleRolloverKeepsCurrentDetails()
        verifyIncompleteScheduleUsesPresentFollowingDetails()
        verifyCurrentActualTimeChange(writer, store, first)
    }

    private fun verifyScheduleDetailsSurvivePresentFollowingReplay() {
        val store = FakeStore()
        val writer = TvProviderWriter("input.test", store, testOnly = true)
        val (first, _) = seedPresentFollowing(writer)
        val cast = AribExtendedItem("jpn", "出演", "出演者")
        val host = AribExtendedItem("jpn", "司会", "司会者")
        val pf = first.copy(descriptors = ProgramDescriptors(extendedItems = listOf(cast)))
        val schedule = pf.source.copy(tableId = 0x58, version = 1)
        val observation =
            AribScheduleDetailObservation(complete = true, tableComplete = true)
                .copy(extendedItems = listOf(cast))
        val complete =
            pf.copy(
                observedScheduleDetails = mapOf(schedule to observation.copy(extendedItems = listOf(cast, host))),
            )

        fun hostIsStored(expected: Boolean) {
            val row =
                store.programs.values.single { it.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID) == first.eventId }
            val text = row.getAsString(TvContract.Programs.COLUMN_LONG_DESCRIPTION).orEmpty()
            val blob = row.getAsByteArray(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA)
            check(text.contains("司会者") == expected)
            check(blob.utf8Contains("司会者") == expected)
        }
        check(writer.upsertPrograms(listOf(complete)).failures.isEmpty())
        hostIsStored(true)
        check(writer.upsertPrograms(listOf(pf)).failures.isEmpty())
        hostIsStored(true)
        val corrected =
            pf.copy(
                source = schedule.copy(version = 2),
                observedScheduleDetails = mapOf(schedule.copy(version = 2) to observation),
            )
        check(writer.upsertPrograms(listOf(corrected)).failures.isEmpty())
        hostIsStored(false)
    }

    private fun verifyScheduleRolloverKeepsCurrentDetails() {
        val start = Instant.parse("2023-11-14T16:00:00Z").toEpochMilli()
        val basic = scheduleEvent(0x51, 0, start)
        val newCycle = scheduleEvent(0x50, 0, start - TimeUnit.DAYS.toMillis(3)).copy(eventId = 11)
        val oldDetail = scheduleEvent(0x59, 0, start, "制作人甲")
        val newDetail = scheduleEvent(0x58, 0xc0, start, "制作人乙")
        val emptyDetail =
            EitInstanceState(key, 0x59, 1, true, 0, listOf(0), emptyList(), listOf(0), true, false)

        val afterEmpty = EpgScheduleDetails.merge(listOf(basic), listOf(basic, newCycle), listOf(emptyDetail)).single()
        check(afterEmpty.observedScheduleDetails.isEmpty())
        val coveredOld = EpgScheduleDetails.merge(listOf(basic), listOf(basic), listOf(emptyDetail)).single()
        check(coveredOld.observedScheduleDetails.isEmpty())
        val otherEvent = scheduleEvent(0x59, 0, start).copy(eventId = 12)
        val datedEmpty =
            EpgScheduleDetails.merge(listOf(basic), listOf(basic, otherEvent), listOf(emptyDetail)).single()
        check(
            datedEmpty.observedScheduleDetails.values
                .single()
                .complete,
        )

        // 新周期と同時に届いても、掲載初日を確認した旧完全表の未掲載を失わない。
        for (witness in listOf(otherEvent, otherEvent.copy(startTimeMillis = start + TimeUnit.DAYS.toMillis(1)))) {
            val newBasic = scheduleEvent(0x50, 0x40, start)
            val events = listOf(basic, newBasic, witness)
            for (tables in listOf(listOf(emptyDetail), emptyList())) {
                val merged = EpgScheduleDetails.merge(listOf(newBasic), events, tables).single()
                val dated = witness == otherEvent && tables.isNotEmpty()
                val source = witness.source.copy(version = emptyDetail.version)
                check((source in merged.observedScheduleDetails) == dated)
            }
        }

        val store = FakeStore()
        val writer = TvProviderWriter("input.test", store, testOnly = true)
        val (first, _) = seedPresentFollowing(writer)
        store.programs.clear()
        val present = basic.copy(source = basic.source.copy(tableId = 0x4e), stableIdentity = first.stableIdentity)
        val selected = listOf(present, basic, newCycle, newDetail, oldDetail)
        val afterOldBasic = EpgScheduleDetails.merge(listOf(present), selected, emptyList()).single()
        val record =
            EventModelMapper()
                .toProgramRecords(listOf(afterOldBasic), SiDiscoveryProfile.BS)
                .single()
                .copy(casFactsCanonicalJson = first.casFactsCanonicalJson)
        check(writer.upsertPrograms(listOf(record)).failures.isEmpty())
        val bytes =
            store.programs.values
                .single()
                .getAsByteArray(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA)
        check(bytes.utf8Contains("制作人乙") && !bytes.utf8Contains("制作人甲"))
    }

    @Test
    fun delayedScheduleSnapshotsDoNotRestoreObsoleteDetails() {
        val store = FakeStore()
        val live = TvProviderWriter("input.test", store, testOnly = true)
        val periodic = TvProviderWriter("input.test", store, testOnly = true)
        val (first, _) = seedPresentFollowing(live)
        val basic = scheduleEvent(0x4e, 0, first.startTimeMillis).copy(stableIdentity = first.stableIdentity)
        val old = scheduleEvent(0x59, 0, basic.startTimeMillis, "制作人甲")
        val updated = scheduleEvent(0x58, 0xc0, basic.startTimeMillis, "制作人乙")
        val mapper = EventModelMapper()

        fun snapshot(detail: AribEvent): ProgramRecord {
            val instances = listOf(completeDetailTable(detail))
            val event = EpgScheduleDetails.merge(listOf(basic), listOf(basic, detail), instances).single()
            return mapper
                .toProgramRecords(listOf(event), SiDiscoveryProfile.BS)
                .single()
                .copy(casFactsCanonicalJson = first.casFactsCanonicalJson)
        }

        fun checkDetail(expected: String?) {
            val eventColumn = TvContract.Programs.COLUMN_EVENT_ID
            val row = store.programs.values.single { it.getAsInteger(eventColumn) == basic.eventId }
            val description = row.getAsString(TvContract.Programs.COLUMN_LONG_DESCRIPTION).orEmpty()
            val blob = row.getAsByteArray(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA)
            for (text in listOf("制作人甲", "制作人乙")) {
                check(description.contains(text) == (text == expected))
                check(blob.utf8Contains(text) == (text == expected))
            }
        }

        val oldSnapshot = snapshot(old)
        check(periodic.upsertPrograms(listOf(oldSnapshot)).failures.isEmpty())
        checkDetail("制作人甲")
        check(live.upsertPrograms(listOf(snapshot(updated))).failures.isEmpty())
        check(periodic.upsertPrograms(listOf(oldSnapshot)).failures.isEmpty())
        val oldEmpty = snapshot(old.copy(descriptors = AribEventDescriptors()))
        check(periodic.upsertPrograms(listOf(oldEmpty)).failures.isEmpty())
        checkDetail("制作人乙")

        val withdrawn =
            updated.copy(
                source = updated.source.copy(version = 1),
                descriptors = AribEventDescriptors(),
            )
        check(live.upsertPrograms(listOf(snapshot(withdrawn))).failures.isEmpty())
        check(periodic.upsertPrograms(listOf(oldSnapshot)).failures.isEmpty())
        checkDetail(null)
        verifyWithdrawnLanguageSurvivesAnUndecodableTable()
        verifyCombinedScheduleKeepsLastConfirmedLanguage(null)
        verifyCombinedScheduleKeepsLastConfirmedLanguage(null, omittedFromOldTable = true)
        verifyCombinedScheduleKeepsLastConfirmedLanguage("確定済み制作")
        verifyCombinedScheduleKeepsLastConfirmedLanguage("確定済み制作", currentComplete = false, currentBroken = false)
        verifyCombinedScheduleKeepsLastConfirmedLanguage("確定済み制作", expected = null, currentBroken = false)
        verifyScheduleWithdrawsPreviouslyPublishedPfDetail()
        verifyStableScheduleDetailLanguage(usesText = true)
        verifyStableScheduleDetailLanguage(usesText = false)
        verifyStableBasicDetailLanguage(usesText = true)
        verifyStableBasicDetailLanguage(usesText = false)
    }

    private fun scheduleRow(event: AribEvent): List<AribEvent> {
        val events = listOf(event)
        val extended = EpgSectionPolicy.isExtendedSchedule(event.source.tableId)
        return if (extended && event.observedScheduleDetails.isEmpty()) {
            EpgScheduleDetails.merge(events, events, emptyList())
        } else {
            events
        }
    }

    private fun verifyScheduleWithdrawsPreviouslyPublishedPfDetail() {
        fun publish(
            complete: Boolean,
            together: Boolean,
            truncated: Boolean = false,
            legacy: Boolean = false,
        ): Pair<String, List<Byte>> {
            val store = FakeStore()
            val writer = TvProviderWriter("input.test", store, testOnly = true)
            val (first, _) = seedPresentFollowing(writer)
            store.programs.clear()
            val pf = scheduleEvent(0x4e, 0, first.startTimeMillis, "旧制作")
            val filler =
                if (truncated) {
                    List(448) { AribExtendedItem("eng", "Credits", "English credit ".repeat(12)) }
                } else {
                    emptyList()
                }
            val basic =
                pf.copy(
                    stableIdentity = first.stableIdentity,
                    descriptors =
                        pf.descriptors.copy(
                            shortEvents = listOf(AribShortEventText("jpn", "番組", "")),
                            extendedItems = filler + pf.descriptors.extendedItems,
                        ),
                )
            val detail = scheduleEvent(0x58, 0xc0, first.startTimeMillis)
            val schedule =
                detail.copy(
                    stableIdentity = first.stableIdentity,
                    source = detail.source.copy(lastSectionNumber = detail.source.sectionNumber),
                    descriptors = AribEventDescriptors(extendedTexts = listOf(AribExtendedEventText("eng", "English"))),
                )
            val tables = if (complete) listOf(completeDetailTable(schedule)) else emptyList()
            val mapper = EventModelMapper()

            fun write(event: AribEvent) {
                val program = mapper.toProgramRecords(scheduleRow(event), SiDiscoveryProfile.BS).single()
                val withCas = program.copy(casFactsCanonicalJson = first.casFactsCanonicalJson)
                val result = writer.upsertPrograms(listOf(withCas))
                check(result.failures.isEmpty()) { result.failures.toString() }
            }

            if (together) {
                write(EpgScheduleDetails.merge(listOf(basic), listOf(basic, schedule), tables).single())
            } else {
                write(basic)
                if (truncated) verifyTruncatedJapaneseStillDisplays(store, legacy)
                write(EpgScheduleDetails.merge(listOf(schedule), listOf(schedule), tables).single())
            }
            val row = store.programs.values.single()
            val description = row.getAsString(TvContract.Programs.COLUMN_LONG_DESCRIPTION).orEmpty()
            val bytes = row.getAsByteArray(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA)
            check(description.contains("旧制作") == !complete)
            check(bytes.utf8Contains("旧制作") == (!complete && !truncated) && bytes.utf8Contains("English"))
            if (truncated && !legacy) check(!bytes.utf8Contains("providerDataDetailDrops"))
            return description to bytes.toList()
        }

        for (complete in listOf(false, true)) {
            check(publish(complete, together = false) == publish(complete, together = true))
        }
        check(publish(complete = true, together = false, truncated = true) == publish(complete = true, together = true))
        for (complete in listOf(false, true)) {
            publish(complete, together = false, truncated = true, legacy = true)
        }
    }

    private fun verifyTruncatedJapaneseStillDisplays(
        store: FakeStore,
        legacy: Boolean,
    ) {
        val row = store.programs.values.single()
        val bytes = row.getAsByteArray(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA)
        check(row.getAsString(TvContract.Programs.COLUMN_LONG_DESCRIPTION).contains("旧制作"))
        check(!bytes.utf8Contains("旧制作"))
        val blob = JSONObject(bytes.toString(Charsets.UTF_8))
        val diagnostics = blob.getJSONObject("diagnostics")
        val drops = diagnostics.getJSONObject("providerDataDetailDrops")
        check(drops.getJSONObject("jpn").getInt("extendedItems") == 1)
        if (legacy) {
            diagnostics.remove("providerDataDetailDrops")
            row.put(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA, blob.toString().toByteArray())
        }
    }

    private fun verifyStableScheduleDetailLanguage(usesText: Boolean) {
        fun publish(together: Boolean): Pair<String, List<Byte>> {
            val store = FakeStore()
            val writer = TvProviderWriter("input.test", store, testOnly = true)
            val (first, _) = seedPresentFollowing(writer)
            store.programs.clear()
            val pf = scheduleEvent(0x4e, 0, first.startTimeMillis).copy(stableIdentity = first.stableIdentity)

            fun descriptors(
                language: String,
                text: String,
            ) = if (usesText) {
                AribEventDescriptors(extendedTexts = listOf(AribExtendedEventText(language, text)))
            } else {
                AribEventDescriptors(extendedItems = listOf(AribExtendedItem(language, "内容", text)))
            }

            val old = scheduleEvent(0x59, 0, first.startTimeMillis).copy(descriptors = descriptors("jpn", "旧制作"))
            val current = scheduleEvent(0x58, 0xc0, first.startTimeMillis)
            val newer =
                current.copy(descriptors = descriptors("eng", "Music").copy(incompleteExtendedLanguages = setOf("jpn")))
            val mapper = EventModelMapper()

            fun write(schedules: List<AribEvent>) {
                val event =
                    EpgScheduleDetails
                        .merge(listOf(pf), listOf(pf) + schedules, schedules.map(::completeDetailTable))
                        .single()
                val program = mapper.toProgramRecords(scheduleRow(event), SiDiscoveryProfile.BS).single()
                val withCas = program.copy(casFactsCanonicalJson = first.casFactsCanonicalJson)
                check(writer.upsertPrograms(listOf(withCas)).failures.isEmpty())
            }

            fun stored(): Pair<String, List<Byte>> {
                val row = store.programs.values.single()
                val description = row.getAsString(TvContract.Programs.COLUMN_LONG_DESCRIPTION)
                val blob = row.getAsByteArray(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA)
                check(description.contains("Music") && !description.contains("旧制作"))
                check(blob.utf8Contains("Music") && blob.utf8Contains("旧制作"))
                return description to blob.toList()
            }

            if (together) {
                write(listOf(newer, old))
            } else {
                write(listOf(newer))
                write(listOf(old))
            }
            val initial = stored()
            for (replay in listOf(listOf(old), listOf(newer), emptyList())) {
                write(replay)
                check(stored() == initial)
            }
            return initial
        }

        check(publish(together = false) == publish(together = true))
    }

    private fun verifyStableBasicDetailLanguage(usesText: Boolean) {
        fun publish(together: Boolean): Pair<String, List<Byte>> {
            val store = FakeStore()
            val writer = TvProviderWriter("input.test", store, testOnly = true)
            val (first, _) = seedPresentFollowing(writer)
            store.programs.clear()

            fun event(
                tableId: Int,
                language: String,
                text: String,
            ): AribEvent {
                val descriptors =
                    if (usesText) {
                        AribEventDescriptors(extendedTexts = listOf(AribExtendedEventText(language, text)))
                    } else {
                        AribEventDescriptors(extendedItems = listOf(AribExtendedItem(language, "内容", text)))
                    }
                return scheduleEvent(tableId, 0, first.startTimeMillis).copy(
                    stableIdentity = first.stableIdentity,
                    descriptors = descriptors,
                )
            }

            val pf = event(0x4e, "jpn", "旧制作")
            val schedule = event(0x50, "eng", "Music")
            val mapper = EventModelMapper()

            fun write(
                primary: AribEvent,
                observations: List<AribEvent> = listOf(primary),
            ) {
                val merged = EpgScheduleDetails.merge(listOf(primary), observations, emptyList())
                val program = mapper.toProgramRecords(merged, SiDiscoveryProfile.BS).single()
                val withCas = program.copy(casFactsCanonicalJson = first.casFactsCanonicalJson)
                check(writer.upsertPrograms(listOf(withCas)).failures.isEmpty())
            }

            fun stored(): Pair<String, List<Byte>> {
                val row = store.programs.values.single()
                val description = row.getAsString(TvContract.Programs.COLUMN_LONG_DESCRIPTION)
                val blob = row.getAsByteArray(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA)
                check(description.contains("Music") && !description.contains("旧制作"))
                check(blob.utf8Contains("Music") && blob.utf8Contains("旧制作"))
                return description to blob.toList()
            }

            if (together) {
                write(pf, listOf(pf, schedule))
            } else {
                write(pf)
                write(schedule)
            }
            val initial = stored()
            for (replay in listOf(pf, schedule, pf)) {
                write(replay)
                check(stored() == initial)
            }
            return initial
        }

        check(publish(together = false) == publish(together = true))
    }

    @Suppress("LongMethod")
    private fun verifyCombinedScheduleKeepsLastConfirmedLanguage(
        japanese: String?,
        expected: String? = japanese,
        currentComplete: Boolean = true,
        currentBroken: Boolean = true,
        omittedFromOldTable: Boolean = false,
    ) {
        val projected =
            listOf(false, true).map { combined ->
                val store = FakeStore()
                val writer = TvProviderWriter("input.test", store, testOnly = true)
                val (first, _) = seedPresentFollowing(writer)
                store.programs.clear()
                val short = AribEventDescriptors(shortEvents = listOf(AribShortEventText("jpn", "番組", "")))
                val basic =
                    scheduleEvent(0x4e, 0, first.startTimeMillis)
                        .copy(stableIdentity = first.stableIdentity, descriptors = short)
                val old = scheduleEvent(0x59, 0, basic.startTimeMillis, japanese)
                val current = scheduleEvent(0x58, 0xc0, basic.startTimeMillis)
                val oldEnglish = AribExtendedEventText("eng", "Old English")
                val confirmed = old.copy(descriptors = old.descriptors.copy(extendedTexts = listOf(oldEnglish)))
                val broken =
                    current.copy(
                        descriptors =
                            AribEventDescriptors(
                                extendedTexts = listOf(AribExtendedEventText("eng", "New English")),
                                incompleteExtendedLanguages = if (currentBroken) setOf("jpn") else emptySet(),
                            ),
                    )
                val mapper = EventModelMapper()

                fun write(event: AribEvent) {
                    val program = mapper.toProgramRecords(scheduleRow(event), SiDiscoveryProfile.BS).single()
                    val withCas = program.copy(casFactsCanonicalJson = first.casFactsCanonicalJson)
                    check(writer.upsertPrograms(listOf(withCas)).failures.isEmpty())
                }

                val replay = scheduleEvent(0x4e, 0, basic.startTimeMillis, "旧制作")
                val present = basic.copy(descriptors = short.copy(extendedItems = replay.descriptors.extendedItems))
                if (omittedFromOldTable) write(present)
                val details = listOf(if (omittedFromOldTable) confirmed.copy(eventId = 11) else confirmed, broken)
                val groups = if (combined) listOf(details) else details.map { listOf(it) }
                for (group in groups) {
                    val schedules =
                        if (omittedFromOldTable) {
                            group.map { detail ->
                                basic.copy(source = detail.source.copy(tableId = detail.source.tableId - 8))
                            }
                        } else {
                            emptyList()
                        }
                    val events = listOf(basic) + schedules + group
                    val complete = group.filter { currentComplete || it.source != current.source }
                    write(EpgScheduleDetails.merge(listOf(basic), events, complete.map(::completeDetailTable)).single())
                    if (omittedFromOldTable) {
                        val row = store.programs.values.single()
                        val description = row.getAsString(TvContract.Programs.COLUMN_LONG_DESCRIPTION).orEmpty()
                        val bytes = row.getAsByteArray(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA)
                        check(!description.contains("旧制作") && !bytes.utf8Contains("旧制作"))
                    }
                }
                write(present)
                val row = store.programs.values.single()
                val description = row.getAsString(TvContract.Programs.COLUMN_LONG_DESCRIPTION).orEmpty()
                val bytes = row.getAsByteArray(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA)
                check(!description.contains("旧制作") && !bytes.utf8Contains("旧制作"))
                if (japanese != null) {
                    check(description.contains(japanese) == (expected != null))
                    check(bytes.utf8Contains(japanese) == (expected != null))
                }
                check(bytes.utf8Contains("New English") && !bytes.utf8Contains("Old English"))
                description to bytes.toList()
            }
        check(projected.distinct().size == 1)
    }

    private fun verifyWithdrawnLanguageSurvivesAnUndecodableTable() {
        for (brokenFirst in listOf(false, true)) {
            val store = FakeStore()
            val writer = TvProviderWriter("input.test", store, testOnly = true)
            val (first, _) = seedPresentFollowing(writer)
            val basic =
                scheduleEvent(0x4e, 0, first.startTimeMillis).copy(stableIdentity = first.stableIdentity)
            val old = scheduleEvent(0x58, 0x80, basic.startTimeMillis, "旧制作")
            val withdrawn = scheduleEvent(0x58, 0x40, basic.startTimeMillis)
            val current = scheduleEvent(0x58, 0, basic.startTimeMillis)
            val broken =
                current.copy(
                    descriptors =
                        AribEventDescriptors(
                            extendedTexts = listOf(AribExtendedEventText("eng", "English")),
                            incompleteExtendedLanguages = setOf("jpn"),
                        ),
                )
            val mapper = EventModelMapper()

            fun write(event: AribEvent) {
                val program = mapper.toProgramRecords(scheduleRow(event), SiDiscoveryProfile.BS).single()
                val withCas = program.copy(casFactsCanonicalJson = first.casFactsCanonicalJson)
                check(writer.upsertPrograms(listOf(withCas)).failures.isEmpty())
            }

            fun publish(
                detail: AribEvent,
                complete: Boolean = true,
            ) {
                val tables = if (complete) listOf(completeDetailTable(detail)) else emptyList()
                write(EpgScheduleDetails.merge(listOf(basic), listOf(basic, detail), tables).single())
            }

            fun checkJapanese(
                expected: String?,
                removed: String,
            ) {
                val row =
                    store.programs.values.single {
                        it.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID) == first.eventId
                    }
                val description = row.getAsString(TvContract.Programs.COLUMN_LONG_DESCRIPTION).orEmpty()
                val bytes = row.getAsByteArray(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA)
                check(!description.contains(removed) && !bytes.utf8Contains(removed))
                if (expected != null) check(description.contains(expected) && bytes.utf8Contains(expected))
            }

            publish(old)
            if (brokenFirst) {
                publish(broken)
                publish(withdrawn)
            } else {
                publish(withdrawn)
                publish(broken)
            }
            write(basic.copy(descriptors = old.descriptors))
            publish(old)
            publish(old, complete = false)
            checkJapanese(null, "旧制作")
            publish(scheduleEvent(0x58, 0, basic.startTimeMillis, "再掲載"))
            checkJapanese("再掲載", "旧制作")
        }
    }

    private fun verifyIncompleteScheduleUsesPresentFollowingDetails() {
        val store = FakeStore()
        val writer = TvProviderWriter("input.test", store, testOnly = true)
        val (first, _) = seedPresentFollowing(writer)
        store.programs.clear()
        val present =
            scheduleEvent(0x4e, 0, first.startTimeMillis, "制作人甲").copy(stableIdentity = first.stableIdentity)
        val detail = scheduleEvent(0x58, 0xc0, present.startTimeMillis)
        val partial =
            detail.copy(
                descriptors =
                    detail.descriptors.copy(
                        incompleteExtendedLanguages = setOf("jpn"),
                    ),
            )
        val merged = EpgScheduleDetails.merge(listOf(present), listOf(present, partial), emptyList()).single()
        check(merged.descriptors.extendedItems == present.descriptors.extendedItems)
        check(merged.observedScheduleDetails.getValue(partial.source).incompleteLanguages == setOf("jpn"))

        val mapper = EventModelMapper()

        fun publish(event: AribEvent) {
            val records =
                mapper
                    .toProgramRecords(scheduleRow(event), SiDiscoveryProfile.BS)
                    .map { it.copy(casFactsCanonicalJson = first.casFactsCanonicalJson) }
            check(writer.upsertPrograms(records).failures.isEmpty())
        }

        fun checkWrittenDetail(
            expected: String?,
            removed: String? = null,
        ) {
            val eventColumn = TvContract.Programs.COLUMN_EVENT_ID
            val row = store.programs.values.single { it.getAsInteger(eventColumn) == first.eventId }
            val text = row.getAsString(TvContract.Programs.COLUMN_LONG_DESCRIPTION).orEmpty()
            val blob = row.getAsByteArray(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA)
            if (expected != null) check(text.contains(expected) && blob.utf8Contains(expected))
            if (removed != null) check(!text.contains(removed) && !blob.utf8Contains(removed))
        }

        publish(merged)
        checkWrittenDetail("制作人甲")

        val oldDetail = scheduleEvent(0x59, 0, present.startTimeMillis, "制作人乙")
        val old = EpgScheduleDetails.merge(listOf(present), listOf(present, oldDetail), emptyList()).single()
        publish(old)
        checkWrittenDetail("制作人乙", "制作人甲")

        val partialCandidates = listOf(present, partial, oldDetail)
        val incomplete = EpgScheduleDetails.merge(listOf(present), partialCandidates, emptyList()).single()
        publish(incomplete)
        checkWrittenDetail("制作人乙", "制作人甲")

        val basicOnly = present.copy(descriptors = AribEventDescriptors())
        val completeCandidates = listOf(basicOnly, detail, oldDetail)
        val instances = listOf(completeDetailTable(detail))
        val completed = EpgScheduleDetails.merge(listOf(basicOnly), completeCandidates, instances).single()
        publish(completed)
        checkWrittenDetail(null, "制作人乙")
    }

    private fun completeDetailTable(event: AribEvent): EitInstanceState =
        EitInstanceState(
            serviceKey = event.serviceKey,
            tableId = event.source.tableId,
            version = event.source.version,
            currentNextIndicator = true,
            lastSectionNumber = event.source.sectionNumber,
            receivedSections = listOf(event.source.sectionNumber),
            missingSections = emptyList(),
            safeSections = listOf(event.source.sectionNumber),
            complete = true,
            inconsistent = false,
            pid = event.source.pid,
        )

    private fun scheduleEvent(
        tableId: Int,
        sectionNumber: Int,
        start: Long,
        detail: String? = null,
    ): AribEvent =
        AribEvent(
            serviceKey = key,
            stableIdentity = null,
            eventId = 10,
            startTimeMillis = start,
            durationMillis = 1_800_000,
            title = "番組",
            description = "",
            source = AribProgramSource(tableId = tableId, sectionNumber = sectionNumber),
            descriptors =
                AribEventDescriptors(
                    extendedItems = listOfNotNull(detail?.let { AribExtendedItem("jpn", "制作", it) }),
                ),
        )

    private fun verifyLongDescriptionSurvivesBlobLimit() {
        val store = FakeStore()
        val writer = TvProviderWriter("input.test", store, testOnly = true)
        val (first, _) = seedPresentFollowing(writer)
        val free = "放送種別: 無料放送"
        val short = AribShortEventText("jpn", "番組", "基本")
        val item = AribExtendedItem("jpn", "項", "目")
        val eventColumn = TvContract.Programs.COLUMN_EVENT_ID
        val descriptors = ProgramDescriptors(freeCaMode = AribFreeCaMode(0, false))
        val basic = first.copy(description = free, descriptors = descriptors)
        val cases =
            listOf(
                Triple(null, "x".repeat(32_768), null),
                Triple("報道", null, "詳細".repeat(5_500)),
            )
        for ((genre, shortText, longText) in cases) {
            val details = listOfNotNull(longText, "【項】目").joinToString("\n")
            val full = listOfNotNull(details, genre?.let { "ジャンル: $it" }, free).joinToString("\n")
            val initial =
                basic.copy(
                    description = full,
                    descriptors =
                        basic.descriptors.copy(
                            shortEvents = listOf(short.copy(text = shortText ?: short.text)),
                            extendedTexts = listOfNotNull(longText?.let { AribExtendedEventText("jpn", it) }),
                            extendedItems = listOf(item),
                            contentGenres = listOfNotNull(genre?.let { AribContentGenre(0, 0, aribName = it) }),
                        ),
                )
            check(writer.upsertPrograms(listOf(initial)).updated == 1)

            fun row() = store.programs.values.single { it.getAsInteger(eventColumn) == first.eventId }
            val blob = row().getAsByteArray(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA)
            val facts = org.json.JSONObject(blob.toString(Charsets.UTF_8))
            check(facts.getJSONObject("diagnostics").getBoolean("providerDataTruncated"))
            check(facts.getJSONArray("extendedItems").length() == 0)
            check(row().getAsString(TvContract.Programs.COLUMN_LONG_DESCRIPTION) == full)

            val englishText = AribExtendedEventText("eng", "English details")
            val englishDetail =
                initial.copy(
                    source = initial.source.copy(tableId = 0x58),
                    descriptors = ProgramDescriptors(extendedTexts = listOf(englishText)),
                )
            check(writer.upsertPrograms(listOf(englishDetail)).failures.isEmpty())
            check(row().getAsString(TvContract.Programs.COLUMN_LONG_DESCRIPTION) == full)

            val refreshed = basic.copy(descriptors = basic.descriptors.copy(shortEvents = listOf(short)))
            repeat(2) {
                check(writer.upsertPrograms(listOf(refreshed)).failures.isEmpty())
                check(row().getAsString(TvContract.Programs.COLUMN_LONG_DESCRIPTION) == full)
            }
            val frenchDescriptors = basic.descriptors.copy(shortEvents = listOf(short.copy(languageCode = "fra")))
            val french = refreshed.copy(descriptors = frenchDescriptors)
            check(writer.upsertPrograms(listOf(french)).updated == 1)
            check(row().getAsString(TvContract.Programs.COLUMN_LONG_DESCRIPTION) == free)
        }
    }

    private fun verifyCurrentActualTimeChange(
        writer: TvProviderWriter,
        store: FakeStore,
        first: ProgramRecord,
    ) {
        val start = Instant.parse("2023-11-15T10:00:00+09:00")
        val ten = start.toEpochMilli()
        val hour = 3_600_000L
        val news = first.copy(startTimeMillis = ten, durationMillis = hour, title = "ニュース")
        check(writer.upsertPrograms(listOf(news)).updated == 1)
        val channelId = store.channels.keys.single()

        fun programAt(time: Long) =
            store
                .indexExistingProgramEntriesForWindow(channelId, time, time + 1)
                .getOrThrow()
                .entries.values
                .flatten()
                .singleOrNull()

        val fiveMinutes = 300_000L
        val originalId = checkNotNull(programAt(ten + fiveMinutes)).programId
        val movie = news.copy(startTimeMillis = ten + 2 * hour, title = "映画", source = news.source.copy(tableId = 0x60))
        val received = writer.upsertProgramsForWindows(listOf(movie), emptyList())
        check(received.failures.isEmpty() && received.updated == 0 && received.inserted == 0)
        val current = checkNotNull(programAt(ten + fiveMinutes))
        check(current.programId == originalId)
        check(current.values?.getAsString(TvContract.Programs.COLUMN_TITLE) == "ニュース")
        val revised = movie.copy(source = news.source)
        check(writer.upsertPrograms(listOf(revised)).updated == 1)
        check(programAt(ten + fiveMinutes) == null)
        val moved = checkNotNull(programAt(revised.startTimeMillis + fiveMinutes))
        check(moved.programId == originalId && moved.values?.getAsString(TvContract.Programs.COLUMN_TITLE) == "映画")
    }

    @Test
    fun obsoletePfBlocksOtherUntilAuthoritativeReplacement() {
        val store = FakeStore()
        val writer = TvProviderWriter("input.test", store, testOnly = true)
        val (first, second) = seedPresentFollowing(writer)
        val other = second.copy(eventId = 12, title = "他TS番組", source = second.source.copy(tableId = 0x4f))
        val coordinator = ProgramPublishCoordinator(writer)
        val before = store.programWindowQueryCount
        repeat(10) { index ->
            val result = coordinator.publish(ChannelScanController.PublishMode.LIVE_TUNE_REFRESH, listOf(other), null)
            check(result.failures.isEmpty() && result.changed == 0 && !result.hasCommittedTarget)
            check(result.skippedUnchanged == if (index == 0) 0 else 1)
        }
        check(store.programWindowQueryCount == before + 1)
        val boot = coordinator.publish(ChannelScanController.PublishMode.BOOT_EPG_SYNC, listOf(other), null)
        check(boot.failures.isEmpty() && boot.changed == 0 && !boot.hasCommittedTarget)
        check(store.programWindowQueryCount == before + 2)
        coordinator.invalidateProviderState()
        val reevaluated = coordinator.publish(ChannelScanController.PublishMode.LIVE_TUNE_REFRESH, listOf(other), null)
        check(reevaluated.failures.isEmpty() && reevaluated.changed == 0)
        check(store.programWindowQueryCount == before + 3)
        check(store.programs.size == 2)
        val replacement = other.copy(source = other.source.copy(tableId = 0x50))
        val window =
            ProgramPublishCoordinator.EpgUpdateWindow(
                key,
                first.startTimeMillis,
                second.startTimeMillis + second.durationMillis,
                setOf(ProviderDataBridge.buildProgramKey(first)),
                true,
            )
        val replaced = writer.upsertProgramsForWindows(listOf(first, replacement), listOf(window))
        check(replaced.failures.isEmpty() && replaced.inserted == 1 && replaced.deleted == 1)
        check(
            store.programs.values
                .map { it.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID) }
                .toSet() == setOf(10, 12),
        )
        verifyStoredPresentRatingWinsOverlappingSchedule()
        verifyStoredExtendedScheduleCannotMaskRating()
        verifyBlockedProgramDoesNotAbortServiceWrite()
        verifyPastScheduleDoesNotBlockActualPfCommit()
        verifyActualScheduleCommitRequiresProgramRow()
        verifyExplicitEmptySupplementalColumns()
    }

    private fun verifyBlockedProgramDoesNotAbortServiceWrite() {
        val store = FakeStore()
        val writer = TvProviderWriter("input.test", store, testOnly = true)
        val (first, second) = seedPresentFollowing(writer)
        val blocked =
            second.copy(
                eventId = 12,
                stableIdentity = second.stableIdentity.replace("\"eventId\":11", "\"eventId\":12"),
                source = second.source.copy(tableId = 0x4f),
                casFactsCanonicalJson = "{broken",
            )
        val result = writer.upsertPrograms(listOf(first.copy(title = "改題"), blocked))
        check(result.failures.isEmpty() && result.inserted == 0 && result.updated == 1)
        check(first.serviceKey !in result.succeededServiceKeys)
        val titles = store.programs.values.map { it.getAsString(TvContract.Programs.COLUMN_TITLE) }
        check(titles.toSet() == setOf("改題", second.title))
    }

    private fun verifyPastScheduleDoesNotBlockActualPfCommit() {
        val store = FakeStore()
        val writer = TvProviderWriter("input.test", store, testOnly = true)
        val (past, next) = seedPresentFollowing(writer)
        val current = next.copy(title = "current")
        val pastSchedule = past.copy(source = past.source.copy(tableId = 0x50), title = "past schedule")
        val window =
            ProgramPublishCoordinator.EpgUpdateWindow(
                current.serviceKey,
                current.startTimeMillis,
                current.startTimeMillis + current.durationMillis,
                setOf(ProviderDataBridge.buildProgramKey(current)),
                deletionAuthoritative = true,
            )
        val result = writer.upsertProgramsForWindows(listOf(pastSchedule, current), listOf(window))
        check(result.failures.isEmpty() && result.updated == 1 && result.deleted == 0)
        check(current.serviceKey in result.succeededActualPfServiceKeys)
        check(current.serviceKey !in result.succeededServiceKeys)
        val titles =
            store.programs.values
                .map { it.getAsString(TvContract.Programs.COLUMN_TITLE) }
                .toSet()
        check(titles == setOf(past.title, current.title))
    }

    private fun verifyActualScheduleCommitRequiresProgramRow() {
        val store = FakeStore()
        val writer = TvProviderWriter("input.test", store, testOnly = true)
        val (program, _) = seedPresentFollowing(writer)
        store.programs.clear()
        val coordinator = ProgramPublishCoordinator(writer)

        fun publish(tableId: Int) =
            coordinator.publish(
                ChannelScanController.PublishMode.BOOT_EPG_SYNC,
                listOf(program.copy(source = program.source.copy(tableId = tableId))),
                setOf(program.serviceKey),
            )

        val detailOnly = publish(0x58)
        check(detailOnly.failures.isEmpty() && detailOnly.changed == 0 && store.programs.isEmpty())
        check(detailOnly.committedActualScheduleServiceKeys.isEmpty())
        val scheduled = publish(0x50)
        check(scheduled.inserted == 1 && scheduled.committedActualScheduleServiceKeys == setOf(program.serviceKey))
        val repeated = publish(0x50)
        check(repeated.changed == 0 && repeated.committedActualScheduleServiceKeys == setOf(program.serviceKey))
        val next =
            program.copy(
                eventId = 12,
                stableIdentity = ProviderDataBridge.buildProgramKey(program.serviceKey, 12),
                startTimeMillis = program.startTimeMillis + program.durationMillis,
                source = program.source.copy(tableId = 0x50),
            )
        val detail =
            program.copy(
                startTimeMillis = next.startTimeMillis + next.durationMillis,
                descriptors = ProgramDescriptors(extendedTexts = listOf(AribExtendedEventText("jpn", "別放送回の詳細"))),
                source = program.source.copy(tableId = 0x58),
            )
        val partial =
            coordinator.publish(
                ChannelScanController.PublishMode.BOOT_EPG_SYNC,
                listOf(next, detail),
                setOf(program.serviceKey),
            )
        check(partial.failures.isEmpty() && partial.inserted == 1 && partial.committedServiceKeys.isEmpty())
        check(partial.committedActualScheduleServiceKeys == setOf(program.serviceKey))
        check(partial.hasCommittedTarget && partial.committedServiceCount == 1)
    }

    @Test
    fun actualScheduleRequiresBothRowsAndRetiredPfCannotBlockThem() {
        val store = FakeStore()
        val writer = TvProviderWriter("input.test", store, testOnly = true)
        val (program, following) = seedPresentFollowing(writer)
        val coordinator = ProgramPublishCoordinator(writer)
        val overlapping =
            program.copy(
                eventId = 15,
                stableIdentity = ProviderDataBridge.buildProgramKey(program.serviceKey, 15),
                source = program.source.copy(tableId = 0x50),
            )
        val next =
            overlapping.copy(
                eventId = 16,
                stableIdentity = ProviderDataBridge.buildProgramKey(program.serviceKey, 16),
                startTimeMillis = following.startTimeMillis + following.durationMillis,
            )
        val blocked =
            coordinator.publish(
                ChannelScanController.PublishMode.BOOT_EPG_SYNC,
                listOf(overlapping, next),
                setOf(program.serviceKey),
            )
        check(blocked.inserted == 1 && blocked.committedActualScheduleServiceKeys.isEmpty())
        check(!blocked.hasCommittedTarget)
        val retired =
            coordinator.publishWithUpdates(
                ChannelScanController.PublishMode.BOOT_EPG_SYNC,
                listOf(overlapping, next),
                emptyList(),
                setOf(program.serviceKey),
                pfNotBroadcast = setOf(program.serviceKey),
            )
        check(retired.inserted == 1 && retired.skippedUnchanged == 1)
        check(retired.committedActualScheduleServiceKeys == setOf(program.serviceKey) && retired.hasCommittedTarget)
    }

    private fun verifyExplicitEmptySupplementalColumns() {
        val tables = listOf(0x4f) + (0x50..0x57) + (0x60..0x67)
        for (table in tables) {
            for (clearTitle in listOf(false, true)) {
                verifyExplicitEmptySupplementalColumn(table, clearTitle)
            }
        }
    }

    private fun verifyExplicitEmptySupplementalColumn(
        table: Int,
        clearTitle: Boolean,
    ) {
        val store = FakeStore()
        val writer = TvProviderWriter("input.test", store, testOnly = true)
        val (first, _) = seedPresentFollowing(writer)
        store.programs.clear()
        val baseline =
            first.copy(
                source = first.source.copy(tableId = table),
                title = "春の特集",
                shortDescription = "番組概要",
                description = "日本語の詳細",
                descriptors =
                    ProgramDescriptors(
                        shortEvents = listOf(AribShortEventText("jpn", "春の特集", "番組概要")),
                        extendedTexts =
                            listOf(
                                AribExtendedEventText("eng", "English details"),
                                AribExtendedEventText("jpn", "日本語の詳細"),
                            ),
                    ),
            )
        check(writer.upsertProgramsForWindows(listOf(baseline), emptyList()).inserted == 1)
        val missing =
            baseline.copy(
                source = baseline.source.copy(version = baseline.source.version + 1),
                title = "",
                shortDescription = "",
                description = "",
                descriptors = ProgramDescriptors(),
            )
        check(writer.upsertProgramsForWindows(listOf(missing), emptyList()).updated == 1)
        check(writer.upsertProgramsForWindows(listOf(missing), emptyList()).skippedUnchanged == 1)
        val titleColumn = TvContract.Programs.COLUMN_TITLE
        val summaryColumn = TvContract.Programs.COLUMN_SHORT_DESCRIPTION
        val preserved = store.programs.values.single()
        check(preserved.getAsString(titleColumn) == baseline.title)
        check(preserved.getAsString(summaryColumn) == baseline.shortDescription)
        check(preserved.getAsString(TvContract.Programs.COLUMN_LONG_DESCRIPTION) == baseline.description)

        val title = if (clearTitle) "" else "新しい番組名"
        val summary = if (clearTitle) "新しい概要" else ""
        val explicit =
            baseline.copy(
                title = title,
                shortDescription = summary,
                descriptors = ProgramDescriptors(shortEvents = listOf(AribShortEventText("jpn", title, summary))),
            )
        check(writer.upsertProgramsForWindows(listOf(explicit), emptyList()).updated == 1)
        val row = store.programs.values.single()
        check(row.getAsString(titleColumn) == title.ifEmpty { null })
        check(row.getAsString(summaryColumn) == summary.ifEmpty { null })
    }

    private fun verifyStoredPresentRatingWinsOverlappingSchedule() {
        for (table in listOf(0x4e, 0x4f)) {
            for (pfFirst in listOf(false, true)) {
                verifyStoredPresentRating(table, pfFirst)
            }
        }
    }

    private fun verifyStoredPresentRating(
        table: Int,
        pfFirst: Boolean,
    ) {
        val store = FakeStore()
        val writer = TvProviderWriter("input.test", store, testOnly = true)
        val (first, second) = seedPresentFollowing(writer)
        store.programs.clear()
        val rating = "com.android.tv/ISDB/ISDB_15"
        val pf =
            first.copy(
                durationMillis = 3_600_000L,
                source = first.source.copy(tableId = table),
                contentRatings = listOf(rating),
            )
        val schedule = second.copy(source = second.source.copy(tableId = 0x60))
        val arrivals = if (pfFirst) listOf(pf, schedule) else listOf(schedule, pf)
        arrivals.forEach {
            val published = writer.upsertProgramsForWindows(listOf(it), emptyList())
            val expectedInsertions = if (pfFirst && it == schedule) 0 else 1
            check(published.failures.isEmpty() && published.deleted == 0)
            check(published.inserted == expectedInsertions)
        }
        check(store.programs.size == if (pfFirst) 1 else 2)
        assertStoredPresentRating(store, pf, rating)
    }

    private fun verifyStoredExtendedScheduleCannotMaskRating() {
        for (table in listOf(0x50, 0x60)) {
            val store = FakeStore()
            val writer = TvProviderWriter("input.test", store, testOnly = true)
            val (first, second) = seedPresentFollowing(writer)
            store.programs.clear()
            val rating = "com.android.tv/ISDB/ISDB_15"
            val basic =
                first.copy(
                    durationMillis = 3_600_000L,
                    source = first.source.copy(tableId = table),
                    contentRatings = listOf(rating),
                )
            val extended =
                second.copy(
                    source = second.source.copy(tableId = table + 8),
                    descriptors = ProgramDescriptors(extendedTexts = listOf(AribExtendedEventText("jpn", "番組詳細"))),
                )
            for (program in listOf(basic, extended)) {
                val published = writer.upsertProgramsForWindows(listOf(program), emptyList())
                check(published.failures.isEmpty() && published.inserted == 1)
            }
            check(store.programs.size == 2)
            assertStoredPresentRating(store, basic, rating)
        }
    }

    private fun assertStoredPresentRating(
        store: FakeStore,
        pf: ProgramRecord,
        rating: String,
    ) {
        val resolver =
            CurrentProgramRatingResolver { _, projection, _, _, _ ->
                MatrixCursor(projection).apply {
                    store.programs.entries
                        .sortedByDescending { it.value.getAsLong(TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS) }
                        .forEach { (id, values) ->
                            addRow(projection.map { if (it == TvContract.Programs._ID) id else values.get(it) })
                        }
                }
            }
        val result =
            resolver.resolveDetailed(
                TvContract.buildChannelUri(1L),
                pf.serviceKey,
                emptyList(),
                AribRatingMapper.profileForDeliverySystem("ISDB_T"),
                pf.startTimeMillis + 2_700_000L,
            ) as CurrentProgramRatingResolver.ResolveResult.Ratings
        check(result.ratingSet.eventId == pf.eventId)
        check(
            result.ratingSet.ratings
                .single()
                .flattenToString() == rating,
        )
    }

    @Suppress("MaxLineLength")
    @Test
    fun movedPfFreesItsPreviousWindowForScheduleInSamePublication() {
        val store = FakeStore()
        val writer = TvProviderWriter("input.test", store, testOnly = true)
        val (first, second) = seedPresentFollowing(writer)
        val secondId =
            store.programs.entries
                .single { it.value.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID) == 11 }
                .key
        val replacement =
            second.copy(
                eventId = 12,
                stableIdentity =
                    "{\"kind\":\"arib-event-v1\",\"originalNetworkId\":4,\"transportStreamId\":16625,\"serviceId\":101,\"eventId\":12}",
                title = "旧枠の別番組",
                source = second.source.copy(tableId = 0x50),
            )
        val scheduleOnly = writer.upsertProgramsForWindows(listOf(replacement), emptyList())
        check(scheduleOnly.inserted == 0 && scheduleOnly.updated == 0)

        val moved = second.copy(startTimeMillis = second.startTimeMillis + second.durationMillis)
        val window =
            ProgramPublishCoordinator.EpgUpdateWindow(
                key,
                first.startTimeMillis,
                moved.startTimeMillis + moved.durationMillis,
                setOf(ProviderDataBridge.buildProgramKey(first), ProviderDataBridge.buildProgramKey(moved)),
                true,
            )
        val result = writer.upsertProgramsForWindows(listOf(first, replacement, moved), listOf(window))
        check(
            result.failures.isEmpty() && result.inserted == 1 && result.updated == 1 && result.skippedUnchanged == 1,
        ) { result.toString() }
        check(key in result.succeededServiceKeys) { result.toString() }
        check(
            store.programs.values
                .map { it.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID) }
                .toSet() == setOf(10, 11, 12),
        )
        val updated = store.programs.getValue(secondId)
        check(updated.getAsLong(TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS) == moved.startTimeMillis)
        val inserted = store.programs.values.single { it.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID) == 12 }
        check(inserted.getAsLong(TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS) == second.startTimeMillis)
    }

    @Suppress("MaxLineLength")
    @Test
    fun movedOtherPfFreesOldSlotOnlyWhenHigherPriorityPfDoesNotBlockIt() {
        val store = FakeStore()
        val writer = TvProviderWriter("input.test", store, testOnly = true)
        writer.upsertChannels(
            listOf(
                ChannelRecord(key, 0x01, "101", "NHK", FrequencyHz(473_142_857L), casFactsCanonicalJson = testCasFacts(false)),
            ),
        )

        fun identity(eventId: Int) =
            "{\"kind\":\"arib-event-v1\",\"originalNetworkId\":4,\"transportStreamId\":16625,\"serviceId\":101,\"eventId\":$eventId}"

        val first =
            ProgramRecord(
                key,
                11,
                identity(11),
                1_700_000_000_000L,
                1_800_000L,
                "other",
                "other",
                casFactsCanonicalJson = testCasFacts(false),
            )
        val other = first.copy(source = first.source.copy(tableId = 0x4f))
        check(writer.upsertPrograms(listOf(other)).inserted == 1)
        val otherId = store.programs.keys.single()
        val moved = other.copy(startTimeMillis = other.startTimeMillis + other.durationMillis)
        val schedule = other.copy(eventId = 12, stableIdentity = identity(12), source = other.source.copy(tableId = 0x60))
        val published = writer.upsertProgramsForWindows(listOf(schedule, moved), emptyList())
        check(published.failures.isEmpty() && published.inserted == 1 && published.updated == 1) { published.toString() }
        check(key in published.succeededServiceKeys)
        check(store.programs.getValue(otherId).getAsLong(TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS) == moved.startTimeMillis)
        check(store.programs.values.any { it.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID) == 12 })

        val blocker =
            first.copy(
                eventId = 13,
                stableIdentity = identity(13),
                startTimeMillis = moved.startTimeMillis + moved.durationMillis,
            )
        check(writer.upsertPrograms(listOf(blocker)).inserted == 1)
        val blockedMove = moved.copy(startTimeMillis = blocker.startTimeMillis)
        val nextSchedule = schedule.copy(eventId = 14, stableIdentity = identity(14), startTimeMillis = moved.startTimeMillis)
        val blocked = writer.upsertProgramsForWindows(listOf(nextSchedule, blockedMove), emptyList())
        check(blocked.failures.isEmpty() && blocked.inserted == 0 && blocked.updated == 0) { blocked.toString() }
        check(key !in blocked.succeededServiceKeys)
        check(store.programs.getValue(otherId).getAsLong(TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS) == moved.startTimeMillis)
        check(store.programs.values.none { it.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID) == 14 })
    }

    @Suppress("MaxLineLength")
    @Test
    fun shortenedOtherPfFreesTailOnlyWhenItsUpdateIsAccepted() {
        fun verify(withActualBlocker: Boolean) {
            val store = FakeStore()
            val writer = TvProviderWriter("input.test", store, testOnly = true)
            writer.upsertChannels(
                listOf(ChannelRecord(key, 0x01, "101", "NHK", FrequencyHz(473_142_857L), casFactsCanonicalJson = testCasFacts(false))),
            )

            fun identity(eventId: Int) =
                "{\"kind\":\"arib-event-v1\",\"originalNetworkId\":4,\"transportStreamId\":16625,\"serviceId\":101,\"eventId\":$eventId}"

            val first =
                ProgramRecord(
                    key,
                    11,
                    identity(11),
                    1_700_000_000_000L,
                    3_600_000L,
                    "other",
                    "other",
                    casFactsCanonicalJson = testCasFacts(false),
                )
            val other = first.copy(source = first.source.copy(tableId = 0x4f))
            check(writer.upsertPrograms(listOf(other)).inserted == 1)
            if (withActualBlocker) {
                val actual =
                    first.copy(
                        eventId = 13,
                        stableIdentity = identity(13),
                        startTimeMillis = first.startTimeMillis + 300_000L,
                        durationMillis = 300_000L,
                    )
                check(writer.upsertPrograms(listOf(actual)).inserted == 1)
            }
            val shortened = other.copy(durationMillis = 1_800_000L)
            val schedule =
                other.copy(
                    eventId = 12,
                    stableIdentity = identity(12),
                    startTimeMillis = first.startTimeMillis + 1_800_000L,
                    durationMillis = 1_800_000L,
                    source = other.source.copy(tableId = 0x60),
                )
            val result = writer.upsertProgramsForWindows(listOf(shortened, schedule), emptyList())
            check(result.failures.isEmpty()) { result.toString() }
            check(result.updated == if (withActualBlocker) 0 else 1) { result.toString() }
            check(result.inserted == if (withActualBlocker) 0 else 1) { result.toString() }
            val atFortyFiveMinutes = first.startTimeMillis + 2_700_000L
            val covering =
                store.programs.values.filter { values ->
                    values.getAsLong(TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS) <= atFortyFiveMinutes &&
                        atFortyFiveMinutes < values.getAsLong(TvContract.Programs.COLUMN_END_TIME_UTC_MILLIS)
                }
            check(covering.map { it.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID) } == listOf(if (withActualBlocker) 11 else 12))
        }

        verify(withActualBlocker = false)
        verify(withActualBlocker = true)
    }

    @Test
    fun invalidProgramRejectsEntireServiceBatch() {
        val store = FakeStore()
        val writer = TvProviderWriter("input.test", store, testOnly = true)
        val (first, second) = seedPresentFollowing(writer)
        val before = store.programs.mapValues { ContentValues(it.value) }
        val changed = first.copy(title = "改題")
        val duplicate = writer.upsertPrograms(listOf(changed, first))
        check(duplicate.failures.any { it.operation == "program-batch" })
        check(duplicate.inserted == 0 && duplicate.updated == 0)
        check(store.programUpdateCount == 0)
        check(store.programs == before)

        val invalid = second.copy(casFactsCanonicalJson = "{broken")
        val window =
            ProgramPublishCoordinator.EpgUpdateWindow(
                first.serviceKey,
                first.startTimeMillis,
                second.startTimeMillis + second.durationMillis,
                setOf(ProviderDataBridge.buildProgramKey(first)),
                deletionAuthoritative = true,
            )
        val failed = writer.upsertProgramsForWindows(listOf(changed, invalid), listOf(window))
        check(failed.failures.any { it.operation == "program-provider-data" })
        check(failed.inserted == 0 && failed.updated == 0 && failed.deleted == 0)
        check(store.programs == before)
    }

    private val key = ServiceKey(4, 16625, 101)

    // 一つの契約の試験集合・時系列を保持し、検証シナリオを分断しない。
    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun serviceUnionQueryPreservesPerProgramEventReuseGuard() {
        val store = FakeStore()
        val writer = TvProviderWriter("input.test", store, testOnly = true)
        writer.upsertChannels(
            listOf(
                ChannelRecord(
                    key,
                    0x01,
                    "101",
                    "NHK",
                    FrequencyHz(473_142_857L),
                    casFactsCanonicalJson = testCasFacts(false),
                ),
            ),
        )
        val secondStart = 1_700_100_000_000L
        val old =
            ProgramRecord(
                key,
                11,
                "{\"kind\":\"arib-event-v1\",\"originalNetworkId\":4,\"transportStreamId\":16625,\"serviceId\":101,\"eventId\":11}",
                secondStart - 25L * 60L * 60L * 1_000L,
                30L * 60L * 1_000L,
                "old",
                "old",
                casFactsCanonicalJson = testCasFacts(false),
            )
        check(writer.upsertPrograms(listOf(old)).inserted == 1)
        store.programWindowQueryCount = 0

        val first =
            old.copy(
                eventId = 10,
                stableIdentity =
                    "{\"kind\":\"arib-event-v1\",\"originalNetworkId\":4,\"transportStreamId\":16625,\"serviceId\":101,\"eventId\":10}",
                startTimeMillis = secondStart - 2L * 60L * 60L * 1_000L,
                title = "first",
            )
        val second =
            old.copy(
                startTimeMillis = secondStart,
                title = "second",
            )

        val result = writer.upsertPrograms(listOf(first, second))

        check(result.inserted == 2 && result.updated == 0) { result.toString() }
        check(store.programWindowQueryCount == 1)
        check(store.programs.size == 3)
        check(
            store.programs.values.count {
                it.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID) == 11
            } == 2,
        )
    }

    @Suppress("LongMethod", "MaxLineLength")
    @Test
    fun insertAndUpdateProgram() {
        val store = FakeStore()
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
        val p =
            ProgramRecord(
                key,
                10,
                "{\"kind\":\"arib-event-v1\",\"originalNetworkId\":4,\"transportStreamId\":16625,\"serviceId\":101,\"eventId\":10}",
                1_700_000_000_000L,
                1_800_000L,
                "News",
                "desc",
                casFactsCanonicalJson =
                    com.maleicacid.tvinput.tis
                        .testCasFacts(false),
            )
        val first = writer.upsertPrograms(listOf(p))
        check(first.inserted == 1)
        val second = writer.upsertPrograms(listOf(p.copy(description = "updated", shortDescription = "updated")))
        check(second.updated == 1)
        check(
            store.programs.values
                .single()
                .getAsString(TvContract.Programs.COLUMN_SHORT_DESCRIPTION) == "updated",
        )
        check(
            store.programs.values
                .single()
                .getAsString(TvContract.Programs.COLUMN_LONG_DESCRIPTION) == "updated",
        )
        check(
            store.programs.values
                .single()
                .getAsInteger(TvContract.Programs.COLUMN_EVENT_ID) == 10,
        )
        val providerData =
            store.programs.values
                .single()
                .getAsByteArray(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA)
        check(TvProviderWriter.parseProgramKey(providerData) == ProviderDataBridge.buildProgramKey(p))
        check(providerData.utf8Contains("\"schema\":\"maleicacid.tv.program\""))
        check(providerData.utf8Contains(TvProviderWriter.PROGRAM_KEY_FIELD))
        check(!providerData.utf8Contains("programKeyB64"))

        val blankTitle =
            p.copy(
                eventId = 11,
                stableIdentity =
                    "{\"kind\":\"arib-event-v1\",\"originalNetworkId\":4,\"transportStreamId\":1" +
                        "6625,\"serviceId\":101,\"eventId\":11}",
                title = "",
            )
        val blankResult = writer.upsertPrograms(listOf(blankTitle))
        check(blankResult.inserted == 1) { blankResult.toString() }
        val blankRow = store.programs.values.first { it.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID) == 11 }
        check(blankRow.get(TvContract.Programs.COLUMN_TITLE) == null)
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun sameEventWithMovedTimeUpdatesExistingRowOutsideNewWindow() {
        val store = FakeStore()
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
        val original =
            ProgramRecord(
                key,
                10,
                "{\"kind\":\"arib-event-v1\",\"originalNetworkId\":4,\"transportStreamId\":16625,\"serviceId\":101,\"eventId\":10}",
                1_700_000_000_000L,
                1_800_000L,
                "News",
                "desc",
                casFactsCanonicalJson =
                    com.maleicacid.tvinput.tis
                        .testCasFacts(false),
            )
        val first = writer.upsertPrograms(listOf(original))
        check(first.inserted == 1) { first.toString() }

        val moved =
            original.copy(
                startTimeMillis = 1_700_007_200_000L,
                durationMillis = 1_800_000L,
                shortDescription = "moved",
                description = "moved",
            )
        val second = writer.upsertPrograms(listOf(moved))
        check(second.inserted == 0) { second.toString() }
        check(second.updated == 1) { second.toString() }
        check(store.programs.size == 1)
        val row = store.programs.values.single()
        check(row.getAsLong(TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS) == moved.startTimeMillis)
        check(row.getAsString(TvContract.Programs.COLUMN_LONG_DESCRIPTION) == "moved")
        val providerData = row.getAsByteArray(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA)
        check(TvProviderWriter.parseProgramKey(providerData) == ProviderDataBridge.buildProgramKey(moved))
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun programTimingOverflowIsRejectedBeforeProviderWrite() {
        val store = FakeStore()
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
        val overflow =
            ProgramRecord(
                key,
                10,
                "{\"kind\":\"arib-event-v1\",\"originalNetworkId\":4,\"transportStreamId\":16625,\"serviceId\":101,\"eventId\":10}",
                Long.MAX_VALUE,
                1L,
                "News",
                "desc",
                casFactsCanonicalJson =
                    com.maleicacid.tvinput.tis
                        .testCasFacts(false),
            )

        val result = writer.upsertPrograms(listOf(overflow))

        check(result.inserted == 0 && result.updated == 0)
        check(result.failures.single().operation == "program-validate")
        check(store.programs.isEmpty())
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun programProviderDataContainsRawCasButNoProductReadinessState() {
        val store = FakeStore()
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
        val p =
            ProgramRecord(
                key,
                14,
                "{\"kind\":\"arib-event-v1\",\"originalNetworkId\":4,\"transportStreamId\":16625,\"serviceId\":101,\"eventId\":14}",
                1_700_000_000_000L,
                1_800_000L,
                "Scrambled EPG",
                "desc",
                requiresCas = true,
                casFactsCanonicalJson =
                    com.maleicacid.tvinput.tis
                        .testCasFacts(true),
            )
        writer.upsertPrograms(listOf(p))
        val providerData =
            store.programs.values
                .single()
                .getAsByteArray(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA)
        check(providerData.utf8Contains("\"requiresCas\":true"))
        check(!providerData.utf8Contains("\"unsupportedCas\""))
        check(!providerData.utf8Contains("\"clearLivePlaybackSupported\""))
        check(!providerData.utf8Contains("\"channelRegistrationReady\""))
        check(!providerData.utf8Contains("\"epgPublishable\""))
        check(!providerData.utf8Contains("\"publishStateSource\""))
    }

    // 一つの契約の試験集合・時系列を保持し、検証シナリオを分断しない。
    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("LongMethod", "MaxLineLength")
    @Test
    fun descriptorDetailsStayInInternalProviderData() {
        val store = FakeStore()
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
        val p =
            ProgramRecord(
                key,
                11,
                "{\"kind\":\"arib-event-v1\",\"originalNetworkId\":4,\"transportStreamId\":16625,\"serviceId\":101,\"eventId\":11}",
                1_700_000_000_000L,
                1_800_000L,
                "News",
                "desc",
                canonicalGenres = listOf("NEWS"),
                descriptors =
                    ProgramDescriptors(
                        shortEvents =
                            listOf(
                                AribShortEventText("jpn", "News", "desc"),
                                AribShortEventText("eng", "News EN", "description EN"),
                            ),
                        extendedTexts =
                            listOf(
                                AribExtendedEventText("jpn", "詳細"),
                                AribExtendedEventText("eng", "details"),
                            ),
                        extendedItems = listOf(AribExtendedItem("jpn", "出演", "A")),
                        componentText = "映像",
                        audioComponentText = "音声",
                        contentGenres = listOf(AribContentGenre(0x0, 0x0, aribName = "ニュース/報道/定時・総合")),
                        broadcastGenre = "ARIB(0x0/0x0):ニュース/報道/定時・総合",
                        genreSupplementText = "ニュース/報道/定時・総合",
                        eventGroups =
                            listOf(
                                AribEventGroup(groupType = 1, events = listOf(AribEventGroupReference(ServiceId16(101), 202))),
                            ),
                        scrambled = false,
                        freeCaMode = AribFreeCaMode(raw = 0, scrambled = false),
                        series = AribSeries(seriesId = 100, episodeNumber = 3, lastEpisodeNumber = 12, name = "シリーズ"),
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
                                            secondLanguage = "eng",
                                            parseStatus = com.maleicacid.tvinput.aribsi.SiParseStatus.OK,
                                        ),
                                    ),
                            ),
                    ),
                diagnosticText = "unknownCount=0",
                casFactsCanonicalJson =
                    com.maleicacid.tvinput.tis
                        .testCasFacts(false),
            )
        writer.upsertPrograms(listOf(p))
        val providerData =
            store.programs.values
                .single()
                .getAsByteArray(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA)
        check(providerData.utf8Contains("shortEvents"))
        check(providerData.utf8Contains("extendedTexts"))
        check(providerData.utf8Contains("extendedItems"))
        check(providerData.utf8Contains("News EN"))
        check(providerData.utf8Contains("description EN"))
        check(!providerData.utf8Contains("audioLanguages"))
        check(providerData.utf8Contains("secondLanguage"))
        check(providerData.utf8Contains("streamContent"))
        check(providerData.utf8Contains("simulcastGroupTag"))
        check(providerData.utf8Contains("samplingRate"))
        check(providerData.utf8Contains("qualityIndicator"))
        check(providerData.utf8Contains("multiLingual"))
        check(providerData.utf8Contains("genres"))
        check(providerData.utf8Contains("diagnostics"))
        check(!providerData.utf8Contains("componentText"))
        check(!providerData.utf8Contains("audioComponentText"))
        check(!providerData.utf8Contains("genreSupplementText"))
        check(!providerData.utf8Contains("eventGroupText"))
        check(providerData.utf8Contains("eventGroups"))
        check(!providerData.utf8Contains("relatedItems"))
        check(!providerData.utf8Contains("skippedUnresolvedTransport"))
        check(providerData.utf8Contains("freeCaMode"))
        check(providerData.utf8Contains("seriesId"))
        check(
            store.programs.values
                .single()
                .getAsString(TvContract.Programs.COLUMN_AUDIO_LANGUAGE) == "jpn,eng",
        )
        check(
            store.programs.values
                .single()
                .getAsString(TvContract.Programs.COLUMN_CANONICAL_GENRE) ==
                TvContract.Programs.Genres.encode("NEWS"),
        )
        check(
            store.programs.values
                .single()
                .getAsString(TvContract.Programs.COLUMN_BROADCAST_GENRE) ==
                TvContract.Programs.Genres.encode("ARIB(0x0/0x0):ニュース/報道/定時・総合"),
        )
        check(
            store.programs.values
                .single()
                .getAsInteger(TvProviderWriter.COLUMN_SCRAMBLED) == 0,
        )
        check(
            store.programs.values
                .single()
                .getAsInteger(TvProviderWriter.COLUMN_SERIES_ID) == 100,
        )
        check(
            store.programs.values
                .single()
                .getAsString(TvProviderWriter.COLUMN_EPISODE_DISPLAY_NUMBER) == "3",
        )
        check(
            store.programs.values
                .single()
                .get("item_count") == null,
        )
        check(
            store.programs.values
                .single()
                .getAsString(TvContract.Programs.COLUMN_SHORT_DESCRIPTION) == "desc",
        )
    }

    // 一つの契約の試験集合・時系列を保持し、検証シナリオを分断しない。
    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("LongMethod", "MaxLineLength")
    @Test
    fun liveProgramCoordinatorPublishesOnlyExistingChannelAndProjectedChanges() {
        val store = FakeStore()
        val writer = TvProviderWriter("input.test", store, testOnly = true)
        val coordinator = ProgramPublishCoordinator(writer)
        val p =
            ProgramRecord(
                key,
                12,
                "{\"kind\":\"arib-event-v1\",\"originalNetworkId\":4,\"transportStreamId\":16625,\"serviceId\":101,\"eventId\":12}",
                1_700_000_000_000L,
                1_800_000L,
                "News",
                "desc",
                casFactsCanonicalJson =
                    com.maleicacid.tvinput.tis
                        .testCasFacts(false),
            )

        val missingChannel = coordinator.publish(ChannelScanController.PublishMode.LIVE_TUNE_REFRESH, listOf(p), allowedServiceKeys = null)
        check(missingChannel.inserted == 0 && missingChannel.updated == 0 && store.programs.isEmpty())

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
        val first = coordinator.publish(ChannelScanController.PublishMode.LIVE_TUNE_REFRESH, listOf(p), allowedServiceKeys = null)
        check(first.inserted == 1)

        val same = coordinator.publish(ChannelScanController.PublishMode.LIVE_TUNE_REFRESH, listOf(p), allowedServiceKeys = null)
        check(same.inserted == 0 && same.updated == 0)

        val changedDescription =
            coordinator.publish(
                ChannelScanController.PublishMode.LIVE_TUNE_REFRESH,
                listOf(p.copy(description = "updated", shortDescription = "updated")),
                allowedServiceKeys = null,
            )
        check(changedDescription.updated == 1)
        check(
            store.programs.values
                .single()
                .getAsString(TvContract.Programs.COLUMN_LONG_DESCRIPTION) == "updated",
        )

        val rating18 =
            requireNotNull(
                AribRatingMapper.toTvContentRatingString(
                    AribParentalRating("JPN", 18),
                    AribRatingMapper.BroadcastProfile.BS_CS,
                ),
            )
        val changedProjectedDetails =
            coordinator.publish(
                ChannelScanController.PublishMode.LIVE_TUNE_REFRESH,
                listOf(p.copy(contentRatings = listOf(rating18), videoFormat = "video/avc", videoWidth = 1920, videoHeight = 1080)),
                allowedServiceKeys = null,
            )
        check(changedProjectedDetails.updated == 1)
        val providerData =
            store.programs.values
                .single()
                .getAsByteArray(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA)
        check(providerData.utf8Contains("descriptorDiagnostics"))
        check(!providerData.utf8Contains("video/avc"))
        check(!providerData.utf8Contains("unsupportedDescriptorDiagnostics"))
        check(!providerData.utf8Contains("videoFormat"))
        check(
            store.programs.values
                .single()
                .getAsString(TvContract.Programs.COLUMN_CONTENT_RATING) == rating18,
        )
        check(
            store.programs.values
                .single()
                .getAsInteger(TvContract.Programs.COLUMN_VIDEO_WIDTH) == 1920,
        )
        check(
            store.programs.values
                .single()
                .getAsInteger(TvContract.Programs.COLUMN_VIDEO_HEIGHT) == 1080,
        )
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun liveVideoMetadataSurvivesLaterEitProgramPublish() {
        val store = FakeStore()
        val writer = TvProviderWriter("input.test", store, testOnly = true)
        val coordinator = ProgramPublishCoordinator(writer)
        val p =
            ProgramRecord(
                key,
                13,
                "{\"kind\":\"arib-event-v1\",\"originalNetworkId\":4,\"transportStreamId\":16625,\"serviceId\":101,\"eventId\":13}",
                1_700_000_000_000L,
                1_800_000L,
                "News",
                "desc",
                casFactsCanonicalJson =
                    com.maleicacid.tvinput.tis
                        .testCasFacts(false),
            )
        val info = PlaybackPipeline.VideoFormatInfo(0x1b, "video/avc", 1280, 720)
        val metadata = mapOf(ProgramVideoMetadataPolicy.key(p) to info)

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
        val withVideoMetadata = ProgramVideoMetadataPolicy.merge(listOf(p), metadata)
        val first = coordinator.publish(ChannelScanController.PublishMode.LIVE_TUNE_REFRESH, withVideoMetadata, allowedServiceKeys = null)
        check(first.inserted == 1)
        var providerData =
            store.programs.values
                .single()
                .getAsByteArray(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA)
        check(!providerData.utf8Contains("video/avc"))
        check(!providerData.utf8Contains("videoFormat"))

        val laterEitRecord = p.copy(durationMillis = 2_400_000L, description = "EIT更新", shortDescription = "EIT更新")
        val mergedLaterEit = ProgramVideoMetadataPolicy.merge(listOf(laterEitRecord), metadata)
        val updated = coordinator.publish(ChannelScanController.PublishMode.LIVE_TUNE_REFRESH, mergedLaterEit, allowedServiceKeys = null)
        check(updated.updated == 1)
        providerData =
            store.programs.values
                .single()
                .getAsByteArray(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA)
        check(!providerData.utf8Contains("video/avc"))
        check(!providerData.utf8Contains("videoFormat"))
        check(
            store.programs.values
                .single()
                .getAsString(TvContract.Programs.COLUMN_LONG_DESCRIPTION) == "EIT更新",
        )
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun reusedEventIdAfterAribGuardWindowInsertsDistinctProgramRow() {
        val store = FakeStore()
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
        val first =
            ProgramRecord(
                key,
                40,
                "first",
                1_700_000_000_000L,
                1_800_000L,
                "First",
                "desc",
                casFactsCanonicalJson =
                    com.maleicacid.tvinput.tis
                        .testCasFacts(false),
            )
        check(writer.upsertPrograms(listOf(first)).inserted == 1)
        val reused =
            first.copy(
                startTimeMillis = first.startTimeMillis + first.durationMillis + TvProviderWriter.EVENT_ID_REUSE_GUARD_MS + 1L,
                title = "Reused",
            )
        val result = writer.upsertPrograms(listOf(reused))
        check(result.inserted == 1 && result.updated == 0) { result.toString() }
        check(store.programs.size == 2)
    }

    // 一つの契約の試験集合・時系列を保持し、検証シナリオを分断しない。
    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("LongMethod", "MaxLineLength")
    @Test
    fun obsoleteProgramsInsideCurrentUpdateWindowAreDeletedOnlyWhenAuthoritative() {
        val store = FakeStore()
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
        val p1 =
            ProgramRecord(
                key,
                21,
                "{\"kind\":\"arib-event-v1\",\"originalNetworkId\":4,\"transportStreamId\":16625,\"serviceId\":101,\"eventId\":21}",
                1_700_000_000_000L,
                1_800_000L,
                "P1",
                "desc",
                casFactsCanonicalJson =
                    com.maleicacid.tvinput.tis
                        .testCasFacts(false),
            )
        val p2 =
            ProgramRecord(
                key,
                22,
                "{\"kind\":\"arib-event-v1\",\"originalNetworkId\":4,\"transportStreamId\":16625,\"serviceId\":101,\"eventId\":22}",
                1_700_000_600_000L,
                600_000L,
                "P2",
                "desc",
                casFactsCanonicalJson =
                    com.maleicacid.tvinput.tis
                        .testCasFacts(false),
            )
        val p3 =
            ProgramRecord(
                key,
                23,
                "{\"kind\":\"arib-event-v1\",\"originalNetworkId\":4,\"transportStreamId\":16625,\"serviceId\":101,\"eventId\":23}",
                1_700_001_200_000L,
                600_000L,
                "P3",
                "desc",
                casFactsCanonicalJson =
                    com.maleicacid.tvinput.tis
                        .testCasFacts(false),
            )
        val first = writer.upsertPrograms(listOf(p1, p2, p3))
        check(first.inserted == 3)

        val nonAuthoritative =
            writer.upsertProgramsForWindows(
                programs = listOf(p1, p3),
                windows =
                    listOf(
                        ProgramPublishCoordinator.EpgUpdateWindow(
                            serviceKey = key,
                            windowStartMs = p1.startTimeMillis,
                            windowEndMs = p3.startTimeMillis + p3.durationMillis,
                            validProgramKeys = setOf(ProviderDataBridge.buildProgramKey(p1), ProviderDataBridge.buildProgramKey(p3)),
                            deletionAuthoritative = false,
                        ),
                    ),
            )
        check(nonAuthoritative.deleted == 0)
        check(store.programs.size == 3)

        val authoritative =
            writer.upsertProgramsForWindows(
                programs = listOf(p1, p3),
                windows =
                    listOf(
                        ProgramPublishCoordinator.EpgUpdateWindow(
                            serviceKey = key,
                            windowStartMs = p1.startTimeMillis,
                            windowEndMs = p3.startTimeMillis + p3.durationMillis,
                            validProgramKeys = setOf(ProviderDataBridge.buildProgramKey(p1), ProviderDataBridge.buildProgramKey(p3)),
                            deletionAuthoritative = true,
                        ),
                    ),
            )
        check(authoritative.deleted == 1)
        check(store.programs.size == 2)
        val validKey = ProviderDataBridge.buildProgramKey(p1)
        check(TvProviderWriter.shouldDeleteOwnedObsoleteProgramRow("com.maleicacid.tv", "com.maleicacid.tv", null, setOf(validKey)))
        check(TvProviderWriter.shouldDeleteOwnedObsoleteProgramRow("com.maleicacid.tv", "com.maleicacid.tv", "obsolete", setOf(validKey)))
        check(!TvProviderWriter.shouldDeleteOwnedObsoleteProgramRow("other.package", "com.maleicacid.tv", null, setOf(validKey)))
        check(!TvProviderWriter.shouldDeleteOwnedObsoleteProgramRow(null, "com.maleicacid.tv", null, setOf(validKey)))
        check(!TvProviderWriter.shouldDeleteOwnedObsoleteProgramRow("com.maleicacid.tv", "com.maleicacid.tv", validKey, setOf(validKey)))
        check(
            store.programs.values.none { value ->
                TvProviderWriter.parseProgramKey(value.getAsByteArray(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA)) ==
                    ProviderDataBridge.buildProgramKey(p2)
            },
        )
    }

    // 一つの契約の試験集合・時系列を保持し、検証シナリオを分断しない。
    @Suppress("LongMethod")
    @Test
    fun authoritativeValidIdentityWithoutPublishableTimingProtectsExistingRow() {
        val store = FakeStore()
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
        val defined =
            ProgramRecord(
                key,
                31,
                "defined",
                1_700_000_000_000L,
                600_000L,
                "Defined",
                "desc",
                casFactsCanonicalJson =
                    com.maleicacid.tvinput.tis
                        .testCasFacts(false),
            )
        val nowUndefined =
            ProgramRecord(
                key,
                32,
                "now-undefined",
                1_700_000_300_000L,
                600_000L,
                "Undefined",
                "desc",
                casFactsCanonicalJson =
                    com.maleicacid.tvinput.tis
                        .testCasFacts(false),
            )
        check(writer.upsertPrograms(listOf(defined, nowUndefined)).inserted == 2)

        val result =
            writer.upsertProgramsForWindows(
                programs = listOf(defined),
                windows =
                    listOf(
                        ProgramPublishCoordinator.EpgUpdateWindow(
                            serviceKey = key,
                            windowStartMs = defined.startTimeMillis,
                            windowEndMs = nowUndefined.startTimeMillis + nowUndefined.durationMillis,
                            validProgramKeys =
                                setOf(
                                    ProviderDataBridge.buildProgramKey(defined),
                                    ProviderDataBridge.buildProgramKey(nowUndefined),
                                ),
                            deletionAuthoritative = true,
                        ),
                    ),
            )

        check(result.deleted == 0)
        check(store.programs.size == 2)
    }

    private class FakeStore : TvProviderWriter.ChannelStore {
        private var nextChannelId = 1L
        private var nextProgramId = 100L
        val channels = LinkedHashMap<Long, ContentValues>()
        val programs = LinkedHashMap<Long, ContentValues>()
        var afterProgramIndex: (() -> Unit)? = null
        var programWindowQueryCount = 0
        var programUpdateCount = 0

        override fun readCanonicalGenres(
            channelId: Long,
            programIds: Set<Long>,
        ): Result<Map<Long, String?>> =
            Result.success(
                programs
                    .filter { (id, values) ->
                        id in programIds && values.getAsLong(TvContract.Programs.COLUMN_CHANNEL_ID) == channelId
                    }.mapValues { it.value.getAsString(TvContract.Programs.COLUMN_CANONICAL_GENRE) },
            )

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
            channels.getValue(channelId).putAll(values)
            return Result.success(1)
        }

        override fun indexExistingProgramEntriesForWindow(
            channelId: Long,
            windowStartMs: Long,
            windowEndMs: Long,
        ): Result<TvProviderWriter.ExistingProgramIndex> {
            programWindowQueryCount++
            val out = linkedMapOf<String, MutableList<TvProviderWriter.ExistingProgramIndexEntry>>()
            val invalidRows = mutableListOf<TvProviderWriter.InvalidProgramRow>()
            programs.entries.forEach { (id, values) ->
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
                    TvProviderWriter.ExistingProgramIndexEntry(id, start, end, values, key.tableId)
            }
            afterProgramIndex?.invoke()
            return Result.success(TvProviderWriter.ExistingProgramIndex(out, invalidRows))
        }

        var failInvalidCleanupOnce = false

        override fun deleteReplacedInvalidPrograms(programIds: Set<Long>): Result<Int> {
            if (failInvalidCleanupOnce) {
                failInvalidCleanupOnce = false
                return Result.failure(IllegalStateException("cleanup failure"))
            }
            return Result.success(programIds.count { programs.remove(it) != null })
        }

        // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
        @Suppress("MaxLineLength")
        override fun indexExistingProgramsForService(channelId: Long): Result<Map<String, Long>> =
            Result.success(
                programs.entries
                    .mapNotNull { (id, v) ->
                        if (v.getAsLong(TvContract.Programs.COLUMN_CHANNEL_ID) != channelId) return@mapNotNull null
                        val key =
                            TvProviderWriter.parseProgramKey(v.getAsByteArray(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA))
                                ?: return@mapNotNull null
                        key to id
                    }.toMap(),
            )

        override fun upsertProgramsBatch(
            requests: List<TvProviderWriter.ProgramUpsertRequest>,
        ): Result<List<TvProviderWriter.ProgramUpsertOutcome>> =
            testUpsertProgramsBatch(
                programs,
                requests,
                allocateId = { nextProgramId++ },
            ).onSuccess { outcomes ->
                programUpdateCount +=
                    requests.zip(outcomes).count { (request, outcome) ->
                        request.existingProgramId != null && outcome.programId != null
                    }
            }

        // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
        @Suppress("MaxLineLength")
        override fun deleteObsoletePrograms(
            channelId: Long,
            validProgramKeys: Set<String>,
            windowStartMs: Long,
            windowEndMs: Long,
        ): Result<Int> {
            val obsolete =
                programs
                    .filter { (_, v) ->
                        if (v.getAsLong(TvContract.Programs.COLUMN_CHANNEL_ID) != channelId) return@filter false
                        val start = v.getAsLong(TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS)
                        val end = v.getAsLong(TvContract.Programs.COLUMN_END_TIME_UTC_MILLIS)
                        if (end <= windowStartMs || start >= windowEndMs) return@filter false
                        val key = TvProviderWriter.parseProgramKey(v.getAsByteArray(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA))
                        key == null || key !in validProgramKeys
                    }.keys
                    .toList()
            obsolete.forEach { programs.remove(it) }
            return Result.success(obsolete.size)
        }
    }
}
