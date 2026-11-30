@file:Suppress("MagicNumber")

package com.maleicacid.tvinput.tis

import android.content.ContentProvider
import android.content.ContentUris
import android.content.ContentValues
import android.content.pm.ProviderInfo
import android.database.Cursor
import android.database.MatrixCursor
import android.media.tv.TvContract
import android.net.Uri
import com.maleicacid.tvinput.aribsi.AribElementaryStream
import com.maleicacid.tvinput.aribsi.AribEvent
import com.maleicacid.tvinput.aribsi.AribService
import com.maleicacid.tvinput.aribsi.BroadcastSystem
import com.maleicacid.tvinput.aribsi.LivePlaybackSnapshot
import com.maleicacid.tvinput.aribsi.ProgramPublishSnapshot
import com.maleicacid.tvinput.aribsi.ProviderDataBridge
import com.maleicacid.tvinput.aribsi.ServiceSemanticFacts
import com.maleicacid.tvinput.aribsi.SiDiscoveryProfile
import com.maleicacid.tvinput.aribsi.SmdSemanticFacts
import com.maleicacid.tvinput.aribsi.SmdSemanticState
import com.maleicacid.tvinput.common.FrequencyHz
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.common.TsPid
import com.maleicacid.tvinput.db.ChannelRecord
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowContentResolver
import org.robolectric.util.ReflectionHelpers
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger

@RunWith(RobolectricTestRunner::class)
@Config(
    sdk = [35],
    shadows = [
        TunerFrontendLeaseTransitionTest.NativeTuner::class,
        TunerFrontendLeaseTransitionTest.NativeFilter::class,
        TunerFrontendLeaseTransitionTest.NativeTrm::class,
    ],
)
class LiveProgramTuneTest {
    @Suppress("LongMethod")
    @Test(timeout = 60_000)
    fun bothTunesReachFrontendAndPublishOnlyCurrentService() {
        val context = RuntimeEnvironment.getApplication()
        val inputId = "live-program-test"
        val provider = ChannelOnlyProvider(inputId)
        provider.attachInfo(context, ProviderInfo().apply { authority = TvContract.AUTHORITY })
        ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
        val firstRequest = CountDownLatch(1)
        val requests = CountDownLatch(2)
        TunerFrontendLeaseTransitionTest.NativeTuner.onTuneRequest = {
            firstRequest.countDown()
            requests.countDown()
        }
        TunerFrontendLeaseTransitionTest.NativeTuner.successfulTunes = true
        val session = MaleicacidLiveSession(context, context, inputId, "live-program-test")
        try {
            check(session.onTune(TvContract.buildChannelUri(1L)))
            check(firstRequest.await(5, TimeUnit.SECONDS)) {
                "Frontendに到達しません channelReads=${provider.channelReads.get()} " +
                    "released=${ReflectionHelpers.getField<AtomicBoolean>(session, "releaseOnce").get()} " +
                    "uri=${ReflectionHelpers.getField<Uri?>(session, "currentChannelUri")} " +
                    "tuner=${TunerFrontendLeaseTransitionTest.NativeTuner.instances.map { it.requested }} " +
                    "logs=${org.robolectric.shadows.ShadowLog.getLogs().takeLast(8).map { it.msg }}"
            }
            check(session.onTune(TvContract.buildChannelUri(2L)))
            // 同一ownerがA、B両局の実Tuner.tuneへ到達する。
            check(requests.await(5, TimeUnit.SECONDS))
            val executor = ReflectionHelpers.getField<LifecycleSerialExecutor>(session, "sessionExecutor")
            executor.callControl(5_000L) {
                check(ReflectionHelpers.getField<ServiceKey>(session, "currentService") == ServiceKey(4, 1, 2))
                ReflectionHelpers.setField(session, "latestLiveSnapshot", snapshotForBothStations())
                // 実際の公開入口が、選局中の局だけを登録する。
                ReflectionHelpers.callInstanceMethod<Unit>(session, "publishLiveProgramsForCurrentService")
            }
            check(ReflectionHelpers.getField<Uri>(session, "currentChannelUri") == TvContract.buildChannelUri(2L))
            check(provider.writtenChannelIds == listOf(2L))
        } finally {
            TunerFrontendLeaseTransitionTest.NativeTuner.onTuneRequest = null
            session.onRelease()
        }
    }

    @Suppress("LongMethod")
    private fun snapshotForBothStations(): LivePlaybackSnapshot {
        val key = ServiceKey(4, 1, 2)
        val video = AribElementaryStream(TsPid(0x101), 0x1b, null, null, null)
        val facts =
            ServiceSemanticFacts(
                serviceKey = key,
                serviceType = 1,
                pmtPidResolved = true,
                pmtParsed = true,
                pcrPidResolved = true,
                elementaryStreams = listOf(video),
                requiresCas = false,
                caDescriptorsResolved = true,
                freeCaMode = false,
                smd =
                    SmdSemanticFacts(
                        descriptorPresent = true,
                        syntaxValid = true,
                        systemManagementId = 0,
                        broadcastingFlag = 0,
                        broadcastingIdentifier = 0,
                        broadcastSystem = BroadcastSystem.ISDB_T,
                        additionalBroadcastingIdentification = 0,
                        additionalIdentificationInfoHex = "",
                        semanticState = SmdSemanticState.SUPPORTED_BROADCAST,
                        diagnostic = null,
                    ),
                missingComponents = emptyList(),
                semanticDiagnostics = emptyList(),
                casFactsCanonicalJson = testCasFacts(false),
            )
        val events =
            (1..2).map { id ->
                val eventKey = ServiceKey(4, 1, id)
                AribEvent(
                    serviceKey = eventKey,
                    stableIdentity = ProviderDataBridge.buildProgramKey(eventKey, 100 + id),
                    eventId = 100 + id,
                    startTimeMillis = 1_700_000_000_000L,
                    durationMillis = 60_000L,
                    title = "局$id の番組",
                    description = "現在番組",
                )
            }
        val programs =
            ProgramPublishSnapshot(
                discoveryProfile = SiDiscoveryProfile.ISDB_T,
                ingestSequence = 1L,
                events = events,
                updateWindows = emptyList(),
                semanticFactsByServiceKey = mapOf(key to facts),
                descriptorDiagnostics = emptyList(),
                parserDiagnostics = emptyList(),
            )
        return LivePlaybackSnapshot(
            collectionGeneration = 2L,
            programs = programs,
            ingestSequence = 1L,
            services = listOf(AribService(key, "局2", serviceType = 1, streams = listOf(video))),
            caMetadata = emptyList(),
            pmtPids = emptyMap(),
            catEmmPids = emptyList(),
            semanticFactsByServiceKey = mapOf(key to facts),
            descriptorDiagnostics = emptyList(),
            parserDiagnostics = emptyList(),
        )
    }

    private class ChannelOnlyProvider(
        private val inputId: String,
    ) : ContentProvider() {
        val channelReads = AtomicInteger()
        val writtenChannelIds = mutableListOf<Long>()

        override fun onCreate() = true

        @Suppress("LongMethod")
        override fun query(
            uri: Uri,
            projection: Array<out String>?,
            selection: String?,
            selectionArgs: Array<out String>?,
            sortOrder: String?,
        ): Cursor {
            if (uri.pathSegments.firstOrNull() != "channel") {
                return MatrixCursor(checkNotNull(projection).toList().toTypedArray())
            }
            channelReads.incrementAndGet()
            return MatrixCursor(checkNotNull(projection).toList().toTypedArray()).apply {
                val ids = uri.lastPathSegment?.toLongOrNull()?.let { listOf(it) } ?: listOf(1L, 2L)
                ids.forEach { id ->
                    val channel =
                        ChannelRecord(
                            ServiceKey(4, 1, id.toInt()),
                            1,
                            id.toString(),
                            "局$id",
                            FrequencyHz(473_142_857L),
                            casFactsCanonicalJson = testCasFacts(false),
                        )
                    val payload =
                        (ProviderDataBridge.buildChannelProviderData(channel) as ProviderDataBridge.Success).bytes
                    val values =
                        mapOf(
                            TvContract.Channels._ID to id,
                            TvContract.Channels.COLUMN_INPUT_ID to inputId,
                            TvContract.Channels.COLUMN_ORIGINAL_NETWORK_ID to 4,
                            TvContract.Channels.COLUMN_TRANSPORT_STREAM_ID to 1,
                            TvContract.Channels.COLUMN_SERVICE_ID to id,
                            TvContract.Channels.COLUMN_DISPLAY_NAME to "局$id",
                            TvContract.Channels.COLUMN_DISPLAY_NUMBER to id.toString(),
                            TvContract.Channels.COLUMN_SERVICE_TYPE to 1,
                            TvContract.Channels.COLUMN_INTERNAL_PROVIDER_DATA to payload,
                        )
                    addRow(checkNotNull(projection).map(values::get).toTypedArray())
                }
            }
        }

        override fun getType(uri: Uri): String? = null

        override fun insert(
            uri: Uri,
            values: ContentValues?,
        ): Uri? {
            writtenChannelIds += checkNotNull(values).getAsLong(TvContract.Programs.COLUMN_CHANNEL_ID)
            return ContentUris.withAppendedId(TvContract.Programs.CONTENT_URI, 1000L + writtenChannelIds.size)
        }

        override fun update(
            uri: Uri,
            values: ContentValues?,
            selection: String?,
            selectionArgs: Array<out String>?,
        ): Int {
            error("現在局の新規Programだけを書き込むはずです")
        }

        override fun delete(
            uri: Uri,
            selection: String?,
            selectionArgs: Array<out String>?,
        ): Int {
            error("現在局の新規Programだけを書き込むはずです")
        }
    }
}
