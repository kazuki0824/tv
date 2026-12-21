package com.maleicacid.tvinput.tis

import android.database.MatrixCursor
import android.media.tv.TvContentRating
import android.media.tv.TvContract
import com.maleicacid.tvinput.aribsi.AribEpgUpdateWindow
import com.maleicacid.tvinput.aribsi.AribEvent
import com.maleicacid.tvinput.aribsi.AribEventDescriptors
import com.maleicacid.tvinput.aribsi.AribParentalRating
import com.maleicacid.tvinput.aribsi.AribProgramSource
import com.maleicacid.tvinput.aribsi.AribRatingMapper
import com.maleicacid.tvinput.aribsi.EitInstanceState
import com.maleicacid.tvinput.aribsi.EitTimingState
import com.maleicacid.tvinput.aribsi.ProgramPublishSnapshot
import com.maleicacid.tvinput.aribsi.ProviderDataBridge
import com.maleicacid.tvinput.aribsi.SiDiscoveryProfile
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.db.ProgramRecord
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import kotlin.test.assertEquals
import kotlin.test.assertTrue

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class CurrentProgramRatingResolverTest {
    @Test
    fun liveTrackMetadataUsesPresentEventBeforeOverlappingTimedEvent() {
        val key = ServiceKey(4, 1, 1)
        val present =
            AribEvent(
                key,
                null,
                11,
                timingState = EitTimingState.UNDEFINED_TIME,
                startTimeMillis = 0L,
                durationMillis = 0L,
                title = "present",
                description = "",
                source = AribProgramSource(version = 2, sectionNumber = 0),
            )
        val timed =
            present.copy(
                eventId = 12,
                timingState = EitTimingState.DEFINED,
                startTimeMillis = 500L,
                durationMillis = 1_000L,
                source = present.source.copy(version = 1),
            )
        val instance =
            EitInstanceState(key, 0x4e, 2, true, 1, listOf(0, 1), emptyList(), listOf(0, 1), true, false)
        val snapshot =
            ProgramPublishSnapshot(
                SiDiscoveryProfile.ISDB_T,
                ingestSequence = 1L,
                events = listOf(timed, present),
                updateWindows = emptyList(),
                semanticFactsByServiceKey = emptyMap(),
                descriptorDiagnostics = emptyList(),
                parserDiagnostics = emptyList(),
                eitInstances = listOf(instance),
            )
        val resolver = CurrentProgramRatingResolver { _, _, _, _, _ -> null }

        assertEquals(present, resolver.currentEvent(snapshot, key, 1_000L))
        assertEquals(null, resolver.currentEvent(snapshot.copy(events = listOf(timed)), key, 1_000L))
        assertEquals(timed, resolver.currentEvent(snapshot.copy(eitInstances = emptyList()), key, 1_000L))
    }

    private fun candidateCursor(): MatrixCursor =
        MatrixCursor(
            arrayOf(
                TvContract.Programs._ID,
                TvContract.Programs.COLUMN_EVENT_ID,
                TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS,
                TvContract.Programs.COLUMN_END_TIME_UTC_MILLIS,
                TvContract.Programs.COLUMN_CONTENT_RATING,
                TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA,
            ),
        )

    private fun programData(
        key: ServiceKey,
        eventId: Int,
        tableId: Int = 0x4e,
    ): ByteArray {
        val program =
            ProgramRecord(
                key,
                eventId,
                ProviderDataBridge.buildProgramKey(key, eventId),
                900L,
                200L,
                "番組",
                "",
                source = AribProgramSource(tableId = tableId),
                casFactsCanonicalJson = testCasFacts(false),
            )
        return (ProviderDataBridge.buildProgramProviderData(program) as ProviderDataBridge.Success).bytes
    }

    @Test
    fun confirmedPfNonBroadcastRejectsBothCachedPfRows() {
        val key = ServiceKey(4, 1, 1)
        val resolver =
            CurrentProgramRatingResolver { _, _, _, _, _ ->
                candidateCursor().apply {
                    addRow(arrayOf(3L, 21, 900L, 1_100L, "com.android.tv/ISDB/ISDB_4", programData(key, 21)))
                    addRow(arrayOf(2L, 22, 900L, 1_100L, "com.android.tv/ISDB/ISDB_4", programData(key, 22, 0x4f)))
                    addRow(arrayOf(1L, 23, 900L, 1_100L, "com.android.tv/ISDB/ISDB_15", programData(key, 23, 0x50)))
                }
            }
        val cases =
            listOf(
                CurrentProgramRatingResolver.EitAuthority.Unconfirmed to (21 to "ISDB_4"),
                CurrentProgramRatingResolver.EitAuthority.PfNotBroadcast to (23 to "ISDB_15"),
            )
        for ((authority, expected) in cases) {
            val result =
                resolver.resolveDetailed(
                    TvContract.buildChannelUri(7L),
                    key,
                    emptyList(),
                    AribRatingMapper.BroadcastProfile.BS_CS,
                    nowMillis = 1_000L,
                    eitAuthority = authority,
                ) as CurrentProgramRatingResolver.ResolveResult.Ratings
            assertEquals(expected.first, result.ratingSet.eventId)
            assertEquals(
                expected.second,
                result.ratingSet.ratings
                    .single()
                    .mainRating,
            )
        }
    }

    @Test
    fun firstCompatibleCurrentRowWinsWithoutReadingLaterMalformedRow() {
        val key = ServiceKey(4, 1, 1)
        val valid = programData(key, 21)
        val storedRating = "com.android.tv/ISDB/ISDB_18"
        val cursor =
            candidateCursor().apply {
                addRow(arrayOf(7L, 23, 900L, 1_100L, null, byteArrayOf(1)))
                addRow(arrayOf(6L, 21, 900L, 1_100L, null, programData(ServiceKey(4, 1, 2), 21)))
                addRow(arrayOf(5L, 23, 900L, 1_100L, null, valid))
                addRow(arrayOf(4L, null, 900L, 1_100L, null, valid))
                addRow(arrayOf(3L, 21, 900L, 1_000L, null, valid))
                addRow(arrayOf(2L, 21, 900L, 1_100L, storedRating, valid))
                // 先頭の適格行を選んだら後続行は評価しない。
                addRow(arrayOf(1L, "invalid-event-id", 800L, 1_200L, null, valid))
            }
        val channel = TvContract.buildChannelUri(7L)
        val resolver =
            CurrentProgramRatingResolver { uri, projection, selection, args, order ->
                assertEquals(null, selection)
                assertEquals(null, args)
                val expectedOrder =
                    "${TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS} DESC, " +
                        "${TvContract.Programs.COLUMN_END_TIME_UTC_MILLIS} ASC, ${TvContract.Programs._ID} DESC"
                assertEquals(expectedOrder, order)
                assertEquals(6, projection.size)
                assertTrue(uri.toString().contains("program"))
                cursor
            }
        val result =
            resolver.resolveDetailed(
                channelUri = channel,
                serviceKey = key,
                latestEvents =
                    listOf(
                        AribEvent(
                            serviceKey = key,
                            stableIdentity = null,
                            eventId = 21,
                            startTimeMillis = 900L,
                            durationMillis = 200L,
                            title = "",
                            description = "",
                            source = AribProgramSource(tableId = 0x58),
                        ),
                    ),
                ratingProfile = AribRatingMapper.BroadcastProfile.BS_CS,
                nowMillis = 1_000L,
            )
        val ratings = (result as CurrentProgramRatingResolver.ResolveResult.Ratings).ratingSet
        assertEquals(CurrentProgramRatingResolver.Source.TV_PROVIDER_CURRENT_PROGRAM, ratings.source)
        assertEquals(storedRating, ratings.ratingsForBlocking().single().flattenToString())
        assertEquals(21, ratings.eventId)
        assertEquals(1_100L, ratings.endTimeMillis)
        assertTrue(cursor.isClosed)
        verifyPendingScheduleRating()
    }

    private fun verifyPendingScheduleRating() {
        val now = System.currentTimeMillis()
        val key = ServiceKey(4, 1, 1)
        val event =
            AribEvent(
                serviceKey = key,
                stableIdentity = null,
                eventId = 21,
                startTimeMillis = now - 60_000L,
                durationMillis = 120_000L,
                title = "",
                description = "",
                descriptors = AribEventDescriptors(parentalRatings = listOf(AribParentalRating("JPN", 9))),
                source = AribProgramSource(tableId = 0x50),
            )
        val bytes = programData(key, event.eventId, event.source.tableId)
        val profile = AribRatingMapper.BroadcastProfile.BS_CS
        for ((storedRating, pending) in listOf(null to true, "ISDB_6" to true, "ISDB_12" to false)) {
            val resolver =
                CurrentProgramRatingResolver { _, _, _, _, _ ->
                    candidateCursor().apply {
                        val rating = storedRating?.let { "com.android.tv/ISDB/$it" }
                        addRow(arrayOf(1L, event.eventId, event.startTimeMillis, now + 60_000L, rating, bytes))
                    }
                }
            val result =
                resolver.resolveDetailed(TvContract.buildChannelUri(7L), key, listOf(event), profile, now) as
                    CurrentProgramRatingResolver.ResolveResult.Ratings
            assertEquals(CurrentProgramRatingResolver.Source.TV_PROVIDER_CURRENT_PROGRAM, result.ratingSet.source)
            assertEquals(pending, resolver.unpublishedScheduleRating(result.ratingSet, listOf(event), profile) != null)
            val savedPresent = result.ratingSet.copy(providerTableId = 0x4e)
            assertEquals(null, resolver.unpublishedScheduleRating(savedPresent, listOf(event), profile))
            if (storedRating == "ISDB_6") verifyUnratedReplacement(resolver, result.ratingSet, event)
        }
    }

    private fun verifyUnratedReplacement(
        resolver: CurrentProgramRatingResolver,
        stored: CurrentProgramRatingResolver.CurrentProgramRatingSet,
        event: AribEvent,
    ) {
        val profile = AribRatingMapper.BroadcastProfile.BS_CS
        val unrated = event.copy(descriptors = AribEventDescriptors())
        val replacement = unrated.copy(eventId = event.eventId + 1, startTimeMillis = event.startTimeMillis + 1_000L)
        val next = resolver.unpublishedScheduleRating(stored, listOf(replacement), profile)
        assertEquals(replacement.eventId, next?.eventId)
        assertEquals(listOf(TvContentRating.UNRATED), next?.ratingsForBlocking())
        assertEquals(null, resolver.unpublishedScheduleRating(stored, listOf(unrated), profile))
        val programKey = ProviderDataBridge.buildProgramKey(event.serviceKey, event.eventId)
        val window =
            AribEpgUpdateWindow(
                serviceKey = event.serviceKey,
                windowStartMillis = event.startTimeMillis,
                windowEndMillis = event.startTimeMillis + event.durationMillis,
                validProgramStableIdentities = listOf(programKey),
                deletionAuthoritative = true,
            )
        val cleared = resolver.unpublishedScheduleRating(stored, listOf(unrated), profile, listOf(window))
        assertEquals(listOf(TvContentRating.UNRATED), cleared?.ratingsForBlocking())
    }

    @Test
    fun emptyProviderCursorReturnsUnratedFallbackAndClosesCursor() {
        val cursor = candidateCursor()
        val resolver = CurrentProgramRatingResolver { _, _, _, _, _ -> cursor }
        val result =
            resolver.resolveDetailed(
                channelUri = TvContract.buildChannelUri(7L),
                serviceKey = ServiceKey(4, 1, 1),
                latestEvents = emptyList(),
                ratingProfile = AribRatingMapper.BroadcastProfile.UNRESOLVED,
                nowMillis = 1_000L,
            )
        val ratings = (result as CurrentProgramRatingResolver.ResolveResult.Ratings).ratingSet
        assertEquals(CurrentProgramRatingResolver.Source.UNRATED_FALLBACK, ratings.source)
        assertTrue(cursor.isClosed)
    }

    @Test
    fun unresolvedServiceUsesUnratedWithoutConsultingProviderRows() {
        val resolver = CurrentProgramRatingResolver { _, _, _, _, _ -> error("旧Programを参照しました") }
        val result =
            resolver.resolveDetailed(
                channelUri = TvContract.buildChannelUri(7L),
                serviceKey = null,
                latestEvents = emptyList(),
                ratingProfile = AribRatingMapper.BroadcastProfile.UNRESOLVED,
            )
        val ratings = (result as CurrentProgramRatingResolver.ResolveResult.Ratings).ratingSet
        assertEquals(CurrentProgramRatingResolver.Source.UNRATED_FALLBACK, ratings.source)
    }
}
