@file:Suppress("MagicNumber")

package com.maleicacid.tvinput.tis

import android.content.ContentProvider
import android.content.ContentProviderOperation
import android.content.ContentProviderResult
import android.content.ContentUris
import android.content.ContentValues
import android.content.Context
import android.content.ContextWrapper
import android.content.pm.ProviderInfo
import android.database.Cursor
import android.database.MatrixCursor
import android.media.tv.ITvInputManager
import android.media.tv.TvContentRating
import android.media.tv.TvContract
import android.media.tv.TvInputManager
import android.media.tv.TvTrackInfo
import android.media.tv.tuner.filter.TsFilterConfiguration
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.util.Log
import com.maleicacid.tvinput.aribsi.AribElementaryStream
import com.maleicacid.tvinput.aribsi.AribEpgUpdateWindow
import com.maleicacid.tvinput.aribsi.AribEvent
import com.maleicacid.tvinput.aribsi.AribParentalRating
import com.maleicacid.tvinput.aribsi.AribProgramSource
import com.maleicacid.tvinput.aribsi.AribRatingMapper
import com.maleicacid.tvinput.aribsi.AribService
import com.maleicacid.tvinput.aribsi.AribSiEngine
import com.maleicacid.tvinput.aribsi.BroadcastSystem
import com.maleicacid.tvinput.aribsi.LivePlaybackSnapshot
import com.maleicacid.tvinput.aribsi.ProgramPublishSnapshot
import com.maleicacid.tvinput.aribsi.ProviderDataBridge
import com.maleicacid.tvinput.aribsi.ServicePolicyEvaluator
import com.maleicacid.tvinput.aribsi.ServiceSemanticFacts
import com.maleicacid.tvinput.aribsi.SiDiscoveryProfile
import com.maleicacid.tvinput.aribsi.SiStatus
import com.maleicacid.tvinput.aribsi.SmdSemanticFacts
import com.maleicacid.tvinput.aribsi.SmdSemanticState
import com.maleicacid.tvinput.common.CaptionPtsMillis
import com.maleicacid.tvinput.common.CaptionTimestamp
import com.maleicacid.tvinput.common.FrequencyHz
import com.maleicacid.tvinput.common.LogTags
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.common.TsPid
import com.maleicacid.tvinput.db.ChannelRecord
import com.maleicacid.tvinput.db.ProgramRecord
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.shadow.api.Shadow
import org.robolectric.shadows.ShadowContentResolver
import org.robolectric.shadows.ShadowLog
import org.robolectric.shadows.ShadowSystemClock
import org.robolectric.util.ReflectionHelpers
import org.robolectric.util.ReflectionHelpers.ClassParameter
import java.util.concurrent.CompletableFuture
import java.util.concurrent.CountDownLatch
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors
import java.util.concurrent.ThreadPoolExecutor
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
// 選局・番組公開の同一fixtureと時系列対照を保持する。
@Suppress("LargeClass")
class LiveProgramTuneTest {
    private companion object {
        const val CAS_RETRY_PMT = "02b0220002c10000e102f00609040005e1201be102f0000fe103f0000fe104f000746410bc"
        const val CAS_RETRY_CAPTION_PMT =
            "02b02f0002c10000e102f00609040005e1201be102f0000fe103f0000fe104f000" +
                "06e114f008520131fd030008010c88513d"
    }

    private fun publishFixtureSnapshot(session: MaleicacidLiveSession) {
        val snapshot = ReflectionHelpers.getField<LivePlaybackSnapshot>(session, "latestLiveSnapshot")
        val readSnapshot: () -> LivePlaybackSnapshot = { snapshot }
        ReflectionHelpers.callInstanceMethod<Unit>(
            session,
            "requestProgramPublication",
            ClassParameter.from(Set::class.java, null),
            ClassParameter.from(Function0::class.java, readSnapshot),
        )
    }

    // 同一の取得版で進行するscheduleと、p/fの改版を対照する。
    @Suppress("LongMethod")
    @Test(timeout = 30_000)
    fun deferredPublicationWaitsForObservedPfButAcceptsNewSchedule() {
        val context = RuntimeEnvironment.getApplication()
        val inputId = "deferred-pf"
        val provider = ChannelOnlyProvider(inputId).apply { trackProgramRows = true }
        provider.attachInfo(context, ProviderInfo().apply { authority = TvContract.AUTHORITY })
        ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
        val stale = AtomicInteger()
        val publisher =
            LiveProgramPublisher(
                context,
                inputId,
                AtomicBoolean(),
                AtomicBoolean(),
                onOutdated = { stale.incrementAndGet() },
            )
        val original = snapshotForBothStations()
        val key = ServiceKey(4, 1, 2)
        val instance =
            com.maleicacid.tvinput.aribsi.EitInstanceState(
                key,
                0x4e,
                1,
                true,
                0,
                listOf(0),
                emptyList(),
                listOf(0),
                true,
                false,
            )
        val observed = original.copy(programs = original.programs.copy(eitInstances = listOf(instance)))
        val newPf = observed.copy(programs = observed.programs.copy(eitInstances = listOf(instance.copy(version = 2))))
        val input =
            LiveProgramPublisher.Input(
                observed.programs,
                key,
                AribRatingMapper.BroadcastProfile.UNRESOLVED,
                com.maleicacid.tvinput.aribsi.ServicePolicyEvaluator
                    .evaluateLive(observed, key),
                emptyMap(),
                readSnapshot = { newPf },
            )
        val sample = newPf.programs.events.single { it.serviceKey == key }

        fun withSchedule(
            id: Int,
            sequence: Long,
        ): LivePlaybackSnapshot {
            val event =
                sample.copy(
                    eventId = id,
                    stableIdentity = ProviderDataBridge.buildProgramKey(key, id),
                    startTimeMillis = sample.startTimeMillis + sample.durationMillis * (id - 102),
                    source = sample.source.copy(tableId = 0x50),
                )
            return newPf.copy(
                programs = newPf.programs.copy(ingestSequence = sequence, events = newPf.programs.events + event),
                ingestSequence = sequence,
            )
        }

        fun withPf(
            id: Int,
            version: Int,
            sequence: Long,
        ): LivePlaybackSnapshot {
            val event =
                sample.copy(
                    eventId = id,
                    stableIdentity = ProviderDataBridge.buildProgramKey(key, id),
                    source = sample.source.copy(version = version),
                )
            return newPf.copy(
                programs =
                    newPf.programs.copy(
                        ingestSequence = sequence,
                        events = newPf.programs.events.filterNot { it.serviceKey == key } + event,
                        eitInstances = listOf(instance.copy(version = version)),
                        authoritativeProgramKeysByService = mapOf(key to setOf(checkNotNull(event.stableIdentity))),
                    ),
                ingestSequence = sequence,
            )
        }
        val entered = CountDownLatch(1)
        val resume = CountDownLatch(1)
        val pfEntered = CountDownLatch(1)
        val pfResume = CountDownLatch(1)
        try {
            publisher.submit(input)
            awaitLivePublication()
            check(stale.get() == 1)
            check(provider.writtenChannelIds.isEmpty())
            publisher.submit(
                input.copy(
                    snapshot = newPf.programs,
                    readSnapshot = {
                        entered.countDown()
                        check(resume.await(10, TimeUnit.SECONDS))
                        withSchedule(103, 2L)
                    },
                ),
            )
            check(entered.await(5, TimeUnit.SECONDS))
            // 先行全量変換中に後続scheduleを提出しても、受信版が後続したことだけで公開を飛ばさない。
            val newest = withSchedule(104, 3L)
            publisher.submit(input.copy(snapshot = newest.programs, readSnapshot = { newest }))
            resume.countDown()
            awaitLivePublication()
            check(stale.get() == 1)
            val ids = provider.programRows.values.map { it.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID) }
            check(103 in ids && 104 in ids)

            // 同一の選局で、全量読出しの前後はv2のままでも、読出し中にv3が提出されたらv2は書かない。
            val oldPf = withPf(105, 2, 4L)
            val latestPf = withPf(106, 3, 5L)
            publisher.submit(
                input.copy(snapshot = oldPf.programs, readSnapshot = {
                    pfEntered.countDown()
                    check(pfResume.await(10, TimeUnit.SECONDS))
                    oldPf
                }),
            )
            check(pfEntered.await(5, TimeUnit.SECONDS))
            publisher.submit(input.copy(snapshot = latestPf.programs, readSnapshot = { latestPf }))
            pfResume.countDown()
            awaitLivePublication()
            // 最終rowだけでなく、insert/update後の削除で失われない書込履歴で検査する。
            check(105 !in provider.writtenProgramEventIds && 106 in provider.writtenProgramEventIds)
            check(provider.programRows.values.any { it.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID) == 106 })
        } finally {
            resume.countDown()
            pfResume.countDown()
            publisher.reset()
        }
    }

    @Suppress("LongMethod")
    @Test(timeout = 30_000)
    fun deferredPublicationRejectsWrappedPfVersionWithChangedTime() {
        val context = RuntimeEnvironment.getApplication()
        val inputId = "wrapped-pf"
        val provider = ChannelOnlyProvider(inputId).apply { trackProgramRows = true }
        provider.attachInfo(context, ProviderInfo().apply { authority = TvContract.AUTHORITY })
        ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
        val stale = AtomicInteger()
        val publisher =
            LiveProgramPublisher(
                context,
                inputId,
                AtomicBoolean(),
                AtomicBoolean(),
                onOutdated = { stale.incrementAndGet() },
            )
        val key = ServiceKey(4, 1, 2)
        try {
            AribSiEngine(context).use { engine ->
                engine.setDiscoveryProfile(SiDiscoveryProfile.BS)

                fun ingest(
                    version: Int,
                    hour: Int,
                ) {
                    val bytes =
                        intArrayOf(
                            0x4e,
                            0xf0,
                            27,
                            0,
                            2,
                            0xc1 or (version shl 1),
                            0,
                            0,
                            0,
                            1,
                            0,
                            4,
                            0,
                            0x4e,
                            0,
                            17,
                            0xee,
                            0,
                            hour,
                            0,
                            0,
                            0,
                            0x20,
                            0,
                            0x80,
                            0,
                            0,
                            0,
                            0,
                            0,
                        ).map(Int::toByte).toByteArray()
                    writeSectionCrc(bytes)
                    check(engine.ingestSection(TsPid.EIT, bytes).status == SiStatus.OK)
                }
                ingest(0, 0x10)
                val observed = engine.liveControlSnapshot(key)
                for (version in listOf(15, 30, 0)) ingest(version, 0x12)
                val read = engine.publicationSnapshotReader()
                val latest = read()
                val observedInstance = observed.programs.eitInstances.single()
                val latestInstance = latest.programs.eitInstances.single()
                check(observedInstance.copy(versionSequence = latestInstance.versionSequence) == latestInstance)
                check(observedInstance.versionSequence < latestInstance.versionSequence)
                val observedKeys = observed.programs.authoritativeProgramKeysByService
                check(observedKeys == latest.programs.authoritativeProgramKeysByService)
                check(
                    observed.programs.authoritativeProgramKeysByService
                        .getValue(key)
                        .isNotEmpty(),
                )
                val difference =
                    latest.programs.events
                        .single()
                        .startTimeMillis -
                        observed.programs.events
                            .single()
                            .startTimeMillis
                check(difference == 7_200_000L)
                publisher.submit(
                    LiveProgramPublisher.Input(
                        observed.programs,
                        key,
                        AribRatingMapper.BroadcastProfile.BS_CS,
                        com.maleicacid.tvinput.aribsi.ServicePolicyEvaluator
                            .evaluateLive(observed, key),
                        emptyMap(),
                        readSnapshot = read,
                    ),
                )
                awaitLivePublication()
                check(stale.get() == 1)
                check(provider.writtenProgramEventIds.isEmpty())
            }
        } finally {
            publisher.reset()
        }
    }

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
                // 選局中の局と登録済みの別TSを通常のライブ公開入口へ渡す。
                publishFixtureSnapshot(session)
                awaitLivePublication()
            }
            check(ReflectionHelpers.getField<Uri>(session, "currentChannelUri") == TvContract.buildChannelUri(2L))
            check(provider.writtenChannelIds.size == 2 && provider.writtenChannelIds.toSet() == setOf(1L, 2L))
            executor.callControl(5_000L) {
                verifyRejectedServicePublication(session, provider)
                verifyVideoUpdatePreservesSchedule(session, provider)
            }
        } finally {
            TunerFrontendLeaseTransitionTest.NativeTuner.onTuneRequest = null
            session.releaseAndAwait()
        }
    }

    @Test(timeout = 60_000)
    fun liveTuneInitializesSatelliteSiProfileBeforeNewFilters() {
        for ((band, profile, smdIdentifier) in listOf(
            Triple("BS", SiDiscoveryProfile.BS, 0x02),
            Triple("110CS", SiDiscoveryProfile.CS110, 0x04),
        )) {
            verifyInitialSatelliteProfile(band, profile, smdIdentifier)
        }
    }

    private fun verifyInitialSatelliteProfile(
        band: String,
        profile: Int,
        smdIdentifier: Int,
    ) {
        val context = RuntimeEnvironment.getApplication()
        val key = ServiceKey(0x22, 0x11, 2)
        val inputId = "initial-si-profile"
        val provider = ChannelOnlyProvider(inputId, key, band)
        provider.attachInfo(context, ProviderInfo().apply { authority = TvContract.AUTHORITY })
        ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
        val session = MaleicacidLiveSession(context, context, inputId, inputId)
        val engine = ReflectionHelpers.getField<AribSiEngine>(session, "aribSiEngine")
        val native = TunerFrontendLeaseTransitionTest.NativeTuner
        val reached = CountDownLatch(1)
        native.successfulTunes = true
        native.onTuneRequest = {
            // 最初のNITを入力する前から放送方式が確定していることを実JNIで検査する。
            check(engine.liveControlSnapshot(key).programs.discoveryProfile == profile)
            val nit =
                "40f0170022c10000f004fe020200f00600110022f00000000000"
                    .chunked(2)
                    .map { it.toInt(16).toByte() }
                    .toByteArray()
            nit[12] = smdIdentifier.toByte()
            writeSectionCrc(nit)
            check(engine.ingestSection(TsPid.NIT, nit).status == SiStatus.OK)
            reached.countDown()
        }
        try {
            check(session.onTune(TvContract.buildChannelUri(2L)))
            check(reached.await(5, TimeUnit.SECONDS))
            ReflectionHelpers.getField<LifecycleSerialExecutor>(session, "sessionExecutor").callControl(5_000L) {
                check(ReflectionHelpers.getField<ServiceKey>(session, "currentService") == key)
                check(engine.liveControlSnapshot(key).programs.discoveryProfile == profile)
            }
        } finally {
            native.onTuneRequest = null
            session.releaseAndAwait()
        }
    }

    @Test(timeout = 60_000)
    fun siRefreshWaitUsesTheFirstControllerGeneration() {
        val context = RuntimeEnvironment.getApplication()
        val sessionId = "si-refresh-generation-test"
        val session = MaleicacidLiveSession(context, context, sessionId, sessionId)
        try {
            val controller = ReflectionHelpers.getField<TunerController>(session, "tunerController")
            val executor = ReflectionHelpers.getField<LifecycleSerialExecutor>(session, "sessionExecutor")
            val pat = "00b00d0011c100000001e10141e0e401".chunked(2).map { it.toInt(16).toByte() }.toByteArray()
            for ((pendingSessionGeneration, firstControllerGeneration) in listOf(0L to 9L, 8L to 8L)) {
                ShadowLog.clear()
                ShadowLog.setLoggable(LogTags.TIS, Log.DEBUG)
                executor.callControl(5_000L) {
                    ReflectionHelpers.setField(session, "currentGeneration", pendingSessionGeneration)
                    enqueueSiSection(controller, firstControllerGeneration, pat)
                    enqueueSiSection(controller, 9L, pat)
                    ReflectionHelpers.setField(session, "currentGeneration", 9L)
                }
                // 制御ではなくデータキューへ置き、集約済み更新を追い越さない。
                val drained = CountDownLatch(1)
                executor.executeData { drained.countDown() }
                check(drained.await(5, TimeUnit.SECONDS))
                val message =
                    ShadowLog
                        .getLogsForTag(LogTags.TIS)
                        .single {
                            it.msg.startsWith("SESSION_SI_REFRESH sessionId=$sessionId ")
                        }.msg
                check(message.contains("tuneGeneration=9 requestGeneration=$firstControllerGeneration "))
                check(message.contains("ownerWaitNs=null") == (firstControllerGeneration != 9L))
                if (firstControllerGeneration == 9L) {
                    check(message.substringAfter("ownerWaitNs=").substringBefore(' ').toLong() >= 0L)
                }
            }
            verifySiRefreshWaitIncludesBacklog(session, controller, executor, pat)
        } finally {
            session.releaseAndAwait()
        }
    }

    private fun verifySiRefreshWaitIncludesBacklog(
        session: MaleicacidLiveSession,
        controller: TunerController,
        executor: LifecycleSerialExecutor,
        pat: ByteArray,
    ) {
        ShadowLog.clear()
        ShadowLog.setLoggable(LogTags.TIS, Log.DEBUG)
        val backlogMs = 100L
        executor.callControl(5_000L) {
            // 先行更新が実行中で、後続要求が通常キューにまだ入れない状態を固定する。
            val queued = ReflectionHelpers.getField<AtomicBoolean>(session, "siRefreshQueued")
            check(queued.compareAndSet(false, true))
            enqueueSiSection(controller, 9L, pat)
            // JVMの単調時計とRobolectricの仮想時計は独立なので、双方で待ち時間を作る。
            Thread.sleep(backlogMs)
            ShadowSystemClock.advanceBy(backlogMs, TimeUnit.MILLISECONDS)
            enqueueSiSection(controller, 9L, pat)
            queued.set(false)
            ReflectionHelpers.callInstanceMethod<Unit>(session, "enqueuePendingSiRefresh")
        }
        // 制御の結果は後処理より先に返り得る。次の制御まで待って再投入を確定する。
        executor.callControl(5_000L) { Unit }
        val drained = CountDownLatch(1)
        executor.executeData { drained.countDown() }
        check(drained.await(5, TimeUnit.SECONDS))
        val message =
            ShadowLog
                .getLogsForTag(LogTags.TIS)
                .single { it.msg.startsWith("SESSION_SI_REFRESH sessionId=si-refresh-generation-test ") }
                .msg
        check(message.contains("tuneGeneration=9 requestGeneration=9 "))
        val waitNs = message.substringAfter("ownerWaitNs=").substringBefore(' ').toLong()
        check(waitNs >= TimeUnit.MILLISECONDS.toNanos(backlogMs)) { message }
    }

    private fun enqueueSiSection(
        controller: TunerController,
        generation: Long,
        bytes: ByteArray,
    ) {
        ReflectionHelpers.setField(controller, "tuneAccepted", true)
        ReflectionHelpers.setField(controller, "tuneGeneration", generation)
        controller.onSection(TsPid.PAT, bytes, generation)
    }

    @Test(timeout = 60_000)
    fun blockedProgramQueryAndBatchAllowRetuneWithoutLaterOldWrites() {
        for (blockInsert in listOf(false, true)) {
            val context = RuntimeEnvironment.getApplication()
            val provider = ChannelOnlyProvider("blocked")
            provider.attachInfo(context, ProviderInfo().apply { authority = TvContract.AUTHORITY })
            ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
            val session = MaleicacidLiveSession(context, context, "blocked", "blocked")
            val executor = ReflectionHelpers.getField<LifecycleSerialExecutor>(session, "sessionExecutor")
            val blocked = CountDownLatch(1)
            val resume = CountDownLatch(1)
            val hold = {
                blocked.countDown()
                check(resume.await(10, TimeUnit.SECONDS))
            }
            if (blockInsert) provider.beforeInsert = hold else provider.beforeProgramQuery = hold
            val invalidated = AtomicBoolean()
            val lateQueries = AtomicInteger()
            if (blockInsert) provider.beforeProgramQuery = { if (invalidated.get()) lateQueries.incrementAndGet() }
            TunerFrontendLeaseTransitionTest.NativeTuner.successfulTunes = true
            try {
                check(session.onTune(TvContract.buildChannelUri(2L)))
                executor.executeControl {
                    ReflectionHelpers.setField(session, "latestLiveSnapshot", snapshotForBothStations())
                    publishFixtureSnapshot(session)
                }
                check(blocked.await(5, TimeUnit.SECONDS))
                check(session.onSetSurface(null))
                executor.callControl(5_000L) {
                    repeat(128) { publishFixtureSnapshot(session) }
                }
                val publisher = ReflectionHelpers.getField<LiveProgramPublisher>(session, "programPublisher")
                val worker =
                    ReflectionHelpers.getStaticField<ThreadPoolExecutor>(LiveProgramPublisher::class.java, "worker")
                check(worker.queue.single() === ReflectionHelpers.getField<Runnable>(publisher, "queued"))
                check(session.onTune(TvContract.buildChannelUri(1L)))
                executor.callControl(5_000L) {
                    check(ReflectionHelpers.getField<ServiceKey>(session, "currentService") == ServiceKey(4, 2, 1))
                }
                invalidated.set(true)
                resume.countDown()
                awaitLivePublication()
                check(provider.writtenChannelIds.size == if (blockInsert) 1 else 0)
                check(lateQueries.get() == 0)
            } finally {
                resume.countDown()
                session.onRelease()
                check(executor.awaitTermination(5, TimeUnit.SECONDS))
            }
        }
    }

    @Test(timeout = 30_000)
    fun coalescedFullThenVideoStillPublishesBothStations() {
        val context = RuntimeEnvironment.getApplication()
        val provider = ChannelOnlyProvider("coalesce")
        provider.attachInfo(context, ProviderInfo().apply { authority = TvContract.AUTHORITY })
        ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
        val session = MaleicacidLiveSession(context, context, "coalesce", "coalesce")
        val owner = ReflectionHelpers.getField<LifecycleSerialExecutor>(session, "sessionExecutor")
        val worker = ReflectionHelpers.getStaticField<ExecutorService>(LiveProgramPublisher::class.java, "worker")
        val resume = CountDownLatch(1)
        val blocked = CountDownLatch(1)
        TunerFrontendLeaseTransitionTest.NativeTuner.successfulTunes = true
        try {
            check(session.onTune(TvContract.buildChannelUri(2L)))
            owner.callControl(5_000L) { Unit }
            awaitLivePublication()
            worker.execute {
                blocked.countDown()
                check(resume.await(10, TimeUnit.SECONDS))
            }
            check(blocked.await(5, TimeUnit.SECONDS))
            owner.callControl(5_000L) {
                val snapshot = snapshotForBothStations()
                val key = ServiceKey(4, 1, 2)
                val now = System.currentTimeMillis()
                val events = snapshot.programs.events.map { it.copy(startTimeMillis = now - 1000L) }
                ReflectionHelpers.setField(
                    session,
                    "latestLiveSnapshot",
                    snapshot.copy(programs = snapshot.programs.copy(events = events)),
                )
                publishFixtureSnapshot(session)
                val signature = AvPlaybackSignature(key, null, TsPid(0x101), 0x1b, null, null, true, false)
                ReflectionHelpers.setField(session, "playbackState", PlaybackStartState.Started(signature, 7L))
                val video = PlaybackPipeline.VideoFormatInfo(0x1b, "video/avc", 1920, 1080)
                ReflectionHelpers.callInstanceMethod<Unit>(
                    session,
                    "updateCurrentProgramVideoMetadata",
                    ClassParameter.from(Long::class.javaPrimitiveType, 7L),
                    ClassParameter.from(PlaybackPipeline.VideoFormatInfo::class.java, video),
                )
            }
            resume.countDown()
            awaitLivePublication()
            check(provider.writtenChannelIds.size == 2 && provider.writtenChannelIds.toSet() == setOf(1L, 2L)) {
                "登録済み局の書込みに欠落または重複 ${provider.writtenChannelIds}"
            }
            check(provider.videoWidthsByEvent[102] == 1920)
        } finally {
            resume.countDown()
            session.onRelease()
            check(owner.awaitTermination(5, TimeUnit.SECONDS))
        }
    }

    @Test(timeout = 60_000)
    fun publicationCompletionReevaluatesBlockedUnratedProgram() {
        for (publication in RatingPublication.entries) verifyPublicationRating(publication)
        verifyPublicationRating(RatingPublication.SAME_OCCURRENCE, blockRated = true)
        verifyPublicationRating(RatingPublication.NEW_PROGRAM, blockRated = true)
        verifyUnrelatedProviderNotificationWithParentalControlsDisabled()
        for (replacement in RatingReplacement.entries) {
            for (blockRated in listOf(false, true)) {
                verifyPublicationRating(RatingPublication.COMPLETE, replacement, blockRated)
            }
        }
    }

    private enum class RatingPublication { COMPLETE, PARTIAL, UNKNOWN, VIDEO, FULL_QUEUE, NEW_PROGRAM, SAME_OCCURRENCE }

    private enum class RatingReplacement { RETUNE, NEW_SESSION }

    // 公開前後の同じ選局と通知順序を一つの試験として維持する。
    @Suppress("LongMethod", "CyclomaticComplexMethod", "NestedBlockDepth")
    private fun verifyPublicationRating(
        publication: RatingPublication,
        replacement: RatingReplacement? = null,
        blockRated: Boolean = publication == RatingPublication.VIDEO,
    ) {
        val partialFailure = publication == RatingPublication.PARTIAL
        val fromUnknown = publication == RatingPublication.UNKNOWN
        val videoUpdate = publication == RatingPublication.VIDEO
        val fillDataQueue = publication == RatingPublication.FULL_QUEUE
        val newProgram = publication == RatingPublication.NEW_PROGRAM
        val sameOccurrence = publication == RatingPublication.SAME_OCCURRENCE
        val application = RuntimeEnvironment.getApplication()
        val provider =
            ChannelOnlyProvider("rating").apply {
                retainCurrentRating = !sameOccurrence
                trackProgramRows = sameOccurrence
                notifyProgramWrites = replacement != null || fillDataQueue
            }
        val batches = AtomicInteger()
        if (partialFailure) {
            provider.beforeBatch = {
                if (batches.incrementAndGet() > 1) throw android.content.OperationApplicationException("後続バッチ失敗")
            }
        }
        provider.attachInfo(application, ProviderInfo().apply { authority = TvContract.AUTHORITY })
        ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
        val context = ratingTestContext(application, blockRated)
        val session = MaleicacidLiveSession(context, context, "rating", "rating")
        var active = session
        val owner = ReflectionHelpers.getField<LifecycleSerialExecutor>(session, "sessionExecutor")
        val blocked = CountDownLatch(1)
        val resume = CountDownLatch(1)
        val blockInsertion: () -> Unit = {
            blocked.countDown()
            check(resume.await(10, TimeUnit.SECONDS))
        }
        val key = ServiceKey(4, 1, 2)
        TunerFrontendLeaseTransitionTest.NativeTuner.successfulTunes = true
        val texture = android.graphics.SurfaceTexture(0)
        val surface = android.view.Surface(texture)
        try {
            check(session.onTune(TvContract.buildChannelUri(2L)))
            if (fromUnknown) verifyInitialProviderNotificationKeepsTuning(session, owner, provider)
            owner.callControl(5_000L) {
                val full = snapshotForBothStations()
                val sample = full.programs.events.single { it.serviceKey == key }
                val now = System.currentTimeMillis()
                val event =
                    sample.copy(
                        startTimeMillis = now - if (sameOccurrence) 120_000L else 1_000L,
                        durationMillis = if (sameOccurrence) 1_800_000L else sample.durationMillis,
                        source = sample.source.copy(tableId = 0x50),
                        descriptors = sample.descriptors.copy(parentalRatings = listOf(AribParentalRating("JPN", 9))),
                    )
                val facts =
                    full.semanticFactsByServiceKey.getValue(key).let {
                        it.copy(
                            eitPresentFollowing = true,
                            smd = it.smd.copy(broadcastSystem = BroadcastSystem.ISDB_S_BS),
                        )
                    }
                val events =
                    if (partialFailure) {
                        listOf(event) +
                            List(64) { index ->
                                event.copy(
                                    eventId = 200 + index,
                                    stableIdentity = ProviderDataBridge.buildProgramKey(key, 200 + index),
                                    startTimeMillis = event.startTimeMillis + (index + 1) * event.durationMillis,
                                )
                            }
                    } else {
                        listOf(event)
                    }
                val programs =
                    full.programs.copy(
                        discoveryProfile = SiDiscoveryProfile.BS,
                        events = events,
                        semanticFactsByServiceKey = mapOf(key to facts),
                    )
                ReflectionHelpers.setField(session, "currentRatingProfile", AribRatingMapper.BroadcastProfile.BS_CS)
                if (newProgram) allowPreviousProgramWhileWaitingForReplacement(session, provider, event, surface)
                ReflectionHelpers.setField(
                    session,
                    "latestLiveSnapshot",
                    full.copy(
                        programs = programs,
                        semanticFactsByServiceKey =
                            mapOf(key to facts),
                    ),
                )
                if (sameOccurrence) {
                    seedOverlappingFuturePf(provider, event)
                    ReflectionHelpers.callInstanceMethod<Unit>(
                        session,
                        "reevaluateParentalControls",
                        ClassParameter.from(Boolean::class.javaPrimitiveType, false),
                        ClassParameter.from(Boolean::class.javaPrimitiveType, false),
                    )
                    check(
                        ReflectionHelpers.getField<Any>(session, "lastParentalAccessState").toString() ==
                            if (blockRated) "UNKNOWN" else "ALLOWED",
                    )
                    ReflectionHelpers.callInstanceMethod<Unit>(session, "publishLiveProgramSnapshot")
                    return@callControl
                }
                if (fromUnknown) {
                    check(surface.isValid)
                    ReflectionHelpers.setField(session, "surface", surface)
                    provider.beforeProgramQuery = { error("初回の現在番組照会失敗") }
                    ReflectionHelpers.callInstanceMethod<Boolean>(
                        session,
                        "maybeStartPlayback",
                        ClassParameter.from(AribService::class.java, full.services.single()),
                    )
                    provider.beforeProgramQuery = {}
                    check(ReflectionHelpers.getField<Any>(session, "lastParentalAccessState").toString() == "UNKNOWN")
                    val state = ReflectionHelpers.getField<PlaybackStartState>(session, "playbackState")
                    check(state == PlaybackStartState.Idle)
                } else {
                    if (videoUpdate) {
                        rememberSameProgramForVideoUpdate(session, event)
                        ReflectionHelpers.callInstanceMethod<Unit>(
                            session,
                            "notifyAllowedContent",
                            ClassParameter.from(Boolean::class.javaPrimitiveType, false),
                            ClassParameter.from(Boolean::class.javaPrimitiveType, false),
                        )
                        val signature = AvPlaybackSignature(key, null, TsPid(0x101), 0x1b, null, null, true, false)
                        ReflectionHelpers.setField(session, "playbackState", PlaybackStartState.Started(signature, 7L))
                    }
                    ReflectionHelpers.callInstanceMethod<Unit>(
                        session,
                        "reevaluateParentalControls",
                        ClassParameter.from(Boolean::class.javaPrimitiveType, false),
                        ClassParameter.from(Boolean::class.javaPrimitiveType, videoUpdate || newProgram),
                    )
                    val access = ReflectionHelpers.getField<Any>(session, "lastParentalAccessState").toString()
                    val expectedAccess =
                        when {
                            videoUpdate || (newProgram && !blockRated) -> "ALLOWED"
                            blockRated -> "UNKNOWN"
                            else -> "BLOCKED"
                        }
                    check(access == expectedAccess)
                    if (newProgram) {
                        val state = ReflectionHelpers.getField<PlaybackStartState>(session, "playbackState")
                        if (blockRated) {
                            check(state == PlaybackStartState.Stopped)
                        } else {
                            check(state is PlaybackStartState.Started)
                        }
                    }
                }
                if (videoUpdate) {
                    provider.beforeBatch = { throw android.content.OperationApplicationException("全体更新失敗") }
                }
                if (!videoUpdate) provider.beforeInsert = blockInsertion
                publishFixtureSnapshot(session)
            }
            if (sameOccurrence) {
                awaitPublicationNotification(owner)
                owner.callControl(5_000L) {
                    ReflectionHelpers.callInstanceMethod<Unit>(
                        session,
                        "reevaluateParentalControls",
                        ClassParameter.from(Boolean::class.javaPrimitiveType, false),
                        ClassParameter.from(Boolean::class.javaPrimitiveType, true),
                    )
                    check(
                        provider.programRows.getValue(1001L).getAsString(TvContract.Programs.COLUMN_CONTENT_RATING) ==
                            "com.android.tv/ISDB/ISDB_6",
                    )
                    check(provider.writtenChannelIds.isEmpty())
                    check(
                        ReflectionHelpers.getField<Any>(session, "lastParentalAccessState").toString() ==
                            if (blockRated) "UNKNOWN" else "ALLOWED",
                    )
                }
                return
            }
            if (videoUpdate) {
                awaitPublicationNotification(owner)
                owner.callControl(5_000L) {
                    check(provider.ratingRow == null)
                    val state = ReflectionHelpers.getField<PlaybackStartState>(session, "playbackState")
                    check(state is PlaybackStartState.Started)
                    provider.beforeBatch = {}
                    val video = PlaybackPipeline.VideoFormatInfo(0x1b, "video/avc", 1920, 1080)
                    ReflectionHelpers.callInstanceMethod<Unit>(
                        session,
                        "updateCurrentProgramVideoMetadata",
                        ClassParameter.from(Long::class.javaPrimitiveType, 7L),
                        ClassParameter.from(PlaybackPipeline.VideoFormatInfo::class.java, video),
                    )
                }
                awaitLivePublication()
                owner.callControl(5_000L) {
                    check(provider.ratingRow == null)
                    provider.beforeInsert = blockInsertion
                    publishFixtureSnapshot(session)
                }
            }
            check(blocked.await(5, TimeUnit.SECONDS))
            if (newProgram) {
                owner.callControl(5_000L) {
                    ReflectionHelpers.callInstanceMethod<Unit>(
                        session,
                        "reevaluateParentalControls",
                        ClassParameter.from(Boolean::class.javaPrimitiveType, false),
                        ClassParameter.from(Boolean::class.javaPrimitiveType, true),
                    )
                    val access = ReflectionHelpers.getField<Any>(session, "lastParentalAccessState").toString()
                    check(access == if (blockRated) "UNKNOWN" else "ALLOWED")
                    provider.ratingRow = null
                }
            }
            val currentOwner =
                if (replacement == null) {
                    owner
                } else {
                    val snapshot = ReflectionHelpers.getField<LivePlaybackSnapshot>(session, "latestLiveSnapshot")
                    if (replacement == RatingReplacement.NEW_SESSION) {
                        session.onRelease()
                        check(owner.awaitTermination(5, TimeUnit.SECONDS))
                        active = MaleicacidLiveSession(context, context, "rating", "rating-new")
                    }
                    check(active.onTune(TvContract.buildChannelUri(2L)))
                    val activeOwner = ReflectionHelpers.getField<LifecycleSerialExecutor>(active, "sessionExecutor")
                    activeOwner.callControl(5_000L) {
                        check(provider.ratingRow == null)
                        ReflectionHelpers.setField(active, "latestLiveSnapshot", snapshot)
                        ReflectionHelpers.setField(
                            active,
                            "currentRatingProfile",
                            AribRatingMapper.BroadcastProfile.BS_CS,
                        )
                        ReflectionHelpers.callInstanceMethod<Unit>(
                            active,
                            "reevaluateParentalControls",
                            ClassParameter.from(Boolean::class.javaPrimitiveType, false),
                            ClassParameter.from(Boolean::class.javaPrimitiveType, true),
                        )
                        val access = ReflectionHelpers.getField<Any>(active, "lastParentalAccessState").toString()
                        check(access == if (blockRated) "UNKNOWN" else "BLOCKED")
                    }
                    activeOwner
                }
            if (fillDataQueue) {
                withFullDataQueue(active, currentOwner) {
                    resume.countDown()
                    awaitLivePublication()
                    check(!ReflectionHelpers.getField<AtomicBoolean>(active, "releaseOnce").get())
                }
            } else {
                resume.countDown()
            }
            awaitPublicationNotification(currentOwner)
            currentOwner.callControl(5_000L) {
                if (partialFailure) check(batches.get() > 1 && provider.writtenChannelIds.size in 1 until 65)
                check(
                    provider.ratingRow
                        ?.getAsString(TvContract.Programs.COLUMN_CONTENT_RATING)
                        ?.contains("ISDB_12") == true,
                )
                val access = ReflectionHelpers.getField<Any>(active, "lastParentalAccessState").toString()
                check(access == if (blockRated) "BLOCKED" else "ALLOWED")
                if (replacement != null) check(provider.writtenChannelIds == listOf(2L))
                if (videoUpdate) {
                    check(provider.lastVideoWidth == 1920)
                    val state = ReflectionHelpers.getField<PlaybackStartState>(session, "playbackState")
                    check(state == PlaybackStartState.Stopped)
                }
                if (fromUnknown) {
                    val diagnostic = ReflectionHelpers.getField<String>(session, "lastPlaybackGateDiagnostic")
                    check("START_RESULT" in diagnostic) { diagnostic }
                }
            }
            if (blockRated) verifyRepeatedProviderNotificationsDoNotStopAgain(active, currentOwner)
            if (publication == RatingPublication.COMPLETE && replacement == null) {
                verifyProviderNotificationsPreserveDataOrder(active, currentOwner, provider)
            }
        } finally {
            resume.countDown()
            active.onRelease()
            val activeOwner = ReflectionHelpers.getField<LifecycleSerialExecutor>(active, "sessionExecutor")
            check(activeOwner.awaitTermination(5, TimeUnit.SECONDS))
            surface.release()
            texture.release()
        }
    }

    @Suppress("MaxLineLength")
    private fun ratingTestContext(
        application: Context,
        blockRated: Boolean,
        blockedRating: String? = null,
    ): Context {
        val manager =
            TvInputManager(
                object : ITvInputManager.Default() {
                    override fun getTvInputList(userId: Int): List<android.media.tv.TvInputInfo> = emptyList()

                    override fun isParentalControlsEnabled(userId: Int) = true

                    override fun isRatingBlocked(
                        rating: String,
                        userId: Int,
                    ) = when {
                        blockedRating != null -> TvContentRating.unflattenFromString(rating)?.mainRating == blockedRating
                        blockRated -> TvContentRating.unflattenFromString(rating)?.mainRating == "ISDB_12"
                        else -> rating == TvContentRating.UNRATED.flattenToString()
                    }
                },
                0,
            )
        return object : ContextWrapper(application) {
            override fun getApplicationContext(): Context = this

            override fun getSystemServiceName(serviceClass: Class<*>): String? =
                if (serviceClass == TvInputManager::class.java) {
                    Context.TV_INPUT_SERVICE
                } else {
                    super.getSystemServiceName(serviceClass)
                }

            override fun getSystemService(name: String): Any? =
                if (name == Context.TV_INPUT_SERVICE) manager else super.getSystemService(name)
        }
    }

    @Test(timeout = 60_000)
    fun shortenedCurrentScheduleIsNotAllowedWhilePublicationWaits() {
        verifyShortenedSchedule(previouslyAllowed = false, blockUnrated = true)
        verifyShortenedSchedule(previouslyAllowed = true, blockUnrated = true)
        verifyShortenedSchedule(previouslyAllowed = false, blockUnrated = false)
        verifyShortenedSchedule(previouslyAllowed = false, blockUnrated = true, pfBroadcast = false)
        for (move in ScheduleMove.entries.filterNot { it == ScheduleMove.SHORTEN }) {
            verifyShortenedSchedule(previouslyAllowed = false, blockUnrated = true, move = move)
        }
        for (successor in ScheduleSuccessor.entries) {
            verifyScheduleSuccessor(successor)
        }
    }

    private enum class ScheduleMove(
        val movesCurrentRow: Boolean = true,
    ) {
        SHORTEN,
        EARLIER,
        LATER,
        FAR(false),
        OTHER_TARGET(false),
        FOREIGN_PEER,
        PF_PROTECTED(false),
    }

    // 同じ保存行とSessionの判定を公開キュー保留から実書込み後まで照合する。
    @Suppress("LongMethod", "CyclomaticComplexMethod")
    private fun verifyShortenedSchedule(
        previouslyAllowed: Boolean,
        blockUnrated: Boolean,
        pfBroadcast: Boolean = true,
        move: ScheduleMove = ScheduleMove.SHORTEN,
    ) {
        val application = RuntimeEnvironment.getApplication()
        val provider = ChannelOnlyProvider("shortened-rating").apply { trackProgramRows = true }
        provider.attachInfo(application, ProviderInfo().apply { authority = TvContract.AUTHORITY })
        ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
        val context = ratingTestContext(application, blockRated = !blockUnrated)
        val session = MaleicacidLiveSession(context, context, "shortened-rating", "shortened-rating")
        val owner = ReflectionHelpers.getField<LifecycleSerialExecutor>(session, "sessionExecutor")
        val resume = CountDownLatch(1)
        val key = ServiceKey(4, 1, 2)
        TunerFrontendLeaseTransitionTest.NativeTuner.successfulTunes = true
        val now = System.currentTimeMillis()
        val full = snapshotForBothStations()
        val original =
            full.programs.events.single { it.serviceKey == key }.let {
                it.copy(
                    startTimeMillis = now - 900_000L,
                    durationMillis = 1_200_000L,
                    source = it.source.copy(tableId = 0x50),
                    descriptors = it.descriptors.copy(parentalRatings = listOf(AribParentalRating("JPN", 3))),
                )
            }
        val corrected =
            when (move) {
                ScheduleMove.SHORTEN -> {
                    original.copy(durationMillis = 780_000L)
                }

                ScheduleMove.EARLIER -> {
                    original.copy(startTimeMillis = now - 1_380_000L)
                }

                ScheduleMove.LATER, ScheduleMove.OTHER_TARGET, ScheduleMove.FOREIGN_PEER, ScheduleMove.PF_PROTECTED -> {
                    original.copy(
                        startTimeMillis =
                            now + 300_000L,
                    )
                }

                ScheduleMove.FAR -> {
                    original.copy(startTimeMillis = now + 90_000_000L)
                }
            }.let { it.copy(source = it.source.copy(version = 1)) }
        val blockAfterMove = blockUnrated && move.movesCurrentRow
        val facts =
            full.semanticFactsByServiceKey.getValue(key).let {
                it.copy(
                    eitPresentFollowing = pfBroadcast,
                    smd = it.smd.copy(broadcastSystem = BroadcastSystem.ISDB_S_BS),
                )
            }
        val snapshot =
            full.copy(
                programs =
                    full.programs.copy(
                        discoveryProfile = SiDiscoveryProfile.BS,
                        events = listOf(corrected),
                        semanticFactsByServiceKey = mapOf(key to facts),
                    ),
                semanticFactsByServiceKey = mapOf(key to facts),
            )
        try {
            check(session.onTune(TvContract.buildChannelUri(2L)))
            owner.callControl(5_000L) {
                ReflectionHelpers.setField(session, "currentRatingProfile", AribRatingMapper.BroadcastProfile.BS_CS)
                seedScheduleRating(provider, original)
                verifyShorteningControls(context, original, snapshot.programs)
                when (move) {
                    ScheduleMove.OTHER_TARGET, ScheduleMove.FOREIGN_PEER -> {
                        seedScheduleRating(provider, original.copy(startTimeMillis = now + 3_600_000L), rowId = 1002L)
                        if (move == ScheduleMove.FOREIGN_PEER) {
                            val peer = provider.programRows.getValue(1002L)
                            peer.put(TvContract.Programs.COLUMN_PACKAGE_NAME, "other.package")
                        }
                    }

                    ScheduleMove.PF_PROTECTED -> {
                        val futurePf =
                            corrected.copy(eventId = 103, source = corrected.source.copy(tableId = 0x4f))
                        seedScheduleRating(provider, futurePf, rowId = 1002L)
                    }

                    else -> {
                        Unit
                    }
                }
                if (previouslyAllowed) {
                    reevaluateRating(session)
                    check(ReflectionHelpers.getField<Any>(session, "lastParentalAccessState").toString() == "ALLOWED")
                    val signature = AvPlaybackSignature(key, null, TsPid(0x101), 0x1b, null, null, true, false)
                    ReflectionHelpers.setField(session, "playbackState", PlaybackStartState.Started(signature, 7L))
                }
            }
            awaitLivePublication()
            pauseProgramPublication(resume)
            owner.callControl(5_000L) {
                ReflectionHelpers.setField(session, "latestLiveSnapshot", snapshot)
                publishFixtureSnapshot(session)
                repeat(2) {
                    reevaluateRating(session)
                    val access = ReflectionHelpers.getField<Any>(session, "lastParentalAccessState").toString()
                    check(access == if (blockAfterMove) "UNKNOWN" else "ALLOWED") {
                        "move=$move 公開待ちの視聴制限=$access"
                    }
                    if (previouslyAllowed) {
                        val state = ReflectionHelpers.getField<PlaybackStartState>(session, "playbackState")
                        check(state == PlaybackStartState.Stopped)
                    }
                }
                val stored = provider.programRows.getValue(1001L)
                check(stored.getAsLong(TvContract.Programs.COLUMN_END_TIME_UTC_MILLIS) > now)
            }
            resume.countDown()
            awaitPublicationNotification(owner)
            owner.callControl(5_000L) {
                val stored = provider.programRows.getValue(1001L)
                if (move == ScheduleMove.PF_PROTECTED) {
                    val storedStart = stored.getAsLong(TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS)
                    check(storedStart == original.startTimeMillis)
                    check(provider.writtenChannelIds.isEmpty())
                } else {
                    val targetId = if (move == ScheduleMove.OTHER_TARGET || move == ScheduleMove.FAR) 1002L else 1001L
                    val updated = provider.programRows.getValue(targetId)
                    val updatedStart = updated.getAsLong(TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS)
                    check(updatedStart == corrected.startTimeMillis)
                    val correctedEnd = corrected.startTimeMillis + corrected.durationMillis
                    check(updated.getAsLong(TvContract.Programs.COLUMN_END_TIME_UTC_MILLIS) == correctedEnd)
                }
                val stillCurrent =
                    now in stored.getAsLong(TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS) until
                        stored.getAsLong(TvContract.Programs.COLUMN_END_TIME_UTC_MILLIS)
                check(stillCurrent == !move.movesCurrentRow)
                val access = ReflectionHelpers.getField<Any>(session, "lastParentalAccessState").toString()
                check(access == if (blockAfterMove) "BLOCKED" else "ALLOWED") { "move=$move 公開後の視聴制限=$access" }
                if (blockAfterMove) {
                    val blocked = ReflectionHelpers.getField<TvContentRating>(session, "lastBlockedRating")
                    check(blocked == TvContentRating.UNRATED)
                }
            }
        } finally {
            resume.countDown()
            session.onRelease()
            check(owner.awaitTermination(5, TimeUnit.SECONDS))
        }
    }

    private enum class ScheduleSuccessor {
        STORED_EARLIER,
        STORED_LATER,
        PF_OVERLAP,
        PF_DISJOINT,
        NO_PF,
    }

    // 選局Sessionから公開workerへ渡した入力を、公開待ち・実保存後の視聴制限で比較する。
    @Suppress("LongMethod", "CyclomaticComplexMethod", "MaxLineLength")
    private fun verifyScheduleSuccessor(successor: ScheduleSuccessor) {
        val application = RuntimeEnvironment.getApplication()
        val provider = ChannelOnlyProvider("successor-rating").apply { trackProgramRows = true }
        provider.attachInfo(application, ProviderInfo().apply { authority = TvContract.AUTHORITY })
        ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
        val storedSuccessor = successor == ScheduleSuccessor.STORED_EARLIER || successor == ScheduleSuccessor.STORED_LATER
        val blockAfter = storedSuccessor || successor == ScheduleSuccessor.PF_OVERLAP
        val context = ratingTestContext(application, blockRated = false, blockedRating = "ISDB_18".takeIf { storedSuccessor })
        val session = MaleicacidLiveSession(context, context, "successor-rating", "successor-rating")
        val owner = ReflectionHelpers.getField<LifecycleSerialExecutor>(session, "sessionExecutor")
        val resume = CountDownLatch(1)
        val key = ServiceKey(4, 1, 2)
        TunerFrontendLeaseTransitionTest.NativeTuner.successfulTunes = true
        val now = System.currentTimeMillis()
        val full = snapshotForBothStations()
        val original =
            full.programs.events.single { it.serviceKey == key }.let {
                it.copy(
                    startTimeMillis = now - 900_000L,
                    durationMillis = 1_200_000L,
                    source = it.source.copy(tableId = 0x50),
                    descriptors = it.descriptors.copy(parentalRatings = listOf(AribParentalRating("JPN", 3))),
                )
            }
        val corrected =
            original.copy(
                startTimeMillis = if (successor == ScheduleSuccessor.STORED_LATER) now + 300_000L else now - 1_380_000L,
                source = original.source.copy(version = 1),
            )
        val next =
            original.copy(
                eventId = original.eventId + 1,
                stableIdentity = ProviderDataBridge.buildProgramKey(key, original.eventId + 1),
                startTimeMillis = now - 180_000L,
                source = corrected.source,
            )
        val facts =
            full.semanticFactsByServiceKey.getValue(key).let {
                it.copy(eitPresentFollowing = true, smd = it.smd.copy(broadcastSystem = BroadcastSystem.ISDB_S_BS))
            }
        val snapshot =
            full.copy(
                programs =
                    full.programs.copy(
                        discoveryProfile = SiDiscoveryProfile.BS,
                        events = listOf(corrected) + listOfNotNull(next.takeUnless { storedSuccessor }),
                        semanticFactsByServiceKey = mapOf(key to facts),
                    ),
                semanticFactsByServiceKey = mapOf(key to facts),
            )
        try {
            check(session.onTune(TvContract.buildChannelUri(2L)))
            owner.callControl(5_000L) {
                ReflectionHelpers.setField(session, "currentRatingProfile", AribRatingMapper.BroadcastProfile.BS_CS)
                seedScheduleRating(provider, original)
                if (storedSuccessor) {
                    seedScheduleRating(
                        provider,
                        next.copy(startTimeMillis = now - 1_200_000L, durationMillis = 1_500_000L),
                        rowId = 1002L,
                        rating = "ISDB_18",
                    )
                } else if (successor != ScheduleSuccessor.NO_PF) {
                    val futureOffset = if (successor == ScheduleSuccessor.PF_OVERLAP) 600_000L else 2_400_000L
                    seedScheduleRating(
                        provider,
                        next.copy(
                            eventId = next.eventId + 1,
                            startTimeMillis = now + futureOffset,
                            source = next.source.copy(tableId = 0x4f),
                        ),
                        rowId = 1002L,
                    )
                }
                reevaluateRating(session)
                check(ReflectionHelpers.getField<Any>(session, "lastParentalAccessState").toString() == "ALLOWED")
                val signature = AvPlaybackSignature(key, null, TsPid(0x101), 0x1b, null, null, true, false)
                ReflectionHelpers.setField(session, "playbackState", PlaybackStartState.Started(signature, 7L))
            }
            awaitLivePublication()
            pauseProgramPublication(resume)
            owner.callControl(5_000L) {
                ReflectionHelpers.setField(session, "latestLiveSnapshot", snapshot)
                publishFixtureSnapshot(session)
                reevaluateRating(session)
                val access = ReflectionHelpers.getField<Any>(session, "lastParentalAccessState").toString()
                check(access == if (blockAfter) "UNKNOWN" else "ALLOWED") { "successor=$successor 公開待ち=$access" }
                if (blockAfter) {
                    check(
                        ReflectionHelpers.getField<PlaybackStartState>(session, "playbackState") == PlaybackStartState.Stopped,
                    )
                }
                val resolver = CurrentProgramRatingResolver(context, "successor-rating")
                val uri = TvContract.buildChannelUri(2L)
                val profile = AribRatingMapper.BroadcastProfile.BS_CS
                val rating = resolver.resolveDetailed(uri, key, emptyList(), profile) as CurrentProgramRatingResolver.ResolveResult.Ratings
                provider.previewRanges.clear()
                resolver.unpublishedScheduleRating(rating.ratingSet, snapshot.programs, profile, channelUri = uri)
                val originalRanges = provider.previewRanges.toList()
                check(originalRanges.isNotEmpty())
                val remote =
                    next.copy(
                        eventId = next.eventId + 2,
                        stableIdentity = ProviderDataBridge.buildProgramKey(key, next.eventId + 2),
                        startTimeMillis = now + TimeUnit.DAYS.toMillis(7),
                    )
                provider.previewRanges.clear()
                resolver.unpublishedScheduleRating(
                    rating.ratingSet,
                    snapshot.programs.copy(events = snapshot.programs.events + remote),
                    profile,
                    channelUri = uri,
                )
                check(provider.previewRanges == originalRanges) { "無関係な7日後の番組で照会範囲が拡大しました" }
            }
            resume.countDown()
            awaitPublicationNotification(owner)
            owner.callControl(5_000L) {
                val access = ReflectionHelpers.getField<Any>(session, "lastParentalAccessState").toString()
                check(access == if (blockAfter) "BLOCKED" else "ALLOWED") { "successor=$successor 公開後=$access" }
                val row = provider.programRows.getValue(1001L)
                check(row.getAsLong(TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS) == corrected.startTimeMillis)
                val foundNext =
                    provider.programRows.values.any {
                        it.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID) == next.eventId
                    }
                check(foundNext == (storedSuccessor || successor != ScheduleSuccessor.PF_OVERLAP))
                if (blockAfter) {
                    val rating = ReflectionHelpers.getField<TvContentRating>(session, "lastBlockedRating")
                    if (storedSuccessor) {
                        check(rating.mainRating == "ISDB_18")
                    } else {
                        check(rating == TvContentRating.UNRATED)
                    }
                }
            }
        } finally {
            resume.countDown()
            session.onRelease()
            check(owner.awaitTermination(5, TimeUnit.SECONDS))
        }
    }

    @Test(timeout = 60_000)
    fun currentScheduleStartCorrectionRespectsProviderOrder() {
        for (startMinutes in listOf(-23L, -20L, -19L)) {
            val losesPriority = startMinutes <= -20L
            verifyCurrentRatingPublication(
                blockedRating = "ISDB_18",
                before = if (losesPriority) "UNKNOWN" else "ALLOWED",
                after = if (losesPriority) "BLOCKED" else "ALLOWED",
                currentRating = if (losesPriority) "ISDB_18" else "ISDB_6",
            ) { original, now ->
                val other = ratingEvent(original, original.eventId + 1, now - 1_200_000L, now + 300_000L, 15)
                val corrected = ratingEvent(original, original.eventId, now + startMinutes * 60_000L, now + 300_000L, 3)
                listOf(original to "ISDB_6", other to "ISDB_18") to listOf(corrected)
            }
        }
        for (alreadyStored in listOf(true, false)) {
            verifyCurrentRatingPublication(
                blockedRating = "ISDB_18",
                before = if (alreadyStored) "ALLOWED" else "UNKNOWN",
                after = if (alreadyStored) "ALLOWED" else "BLOCKED",
                currentRating = if (alreadyStored) "ISDB_6" else "ISDB_18",
            ) { original, now ->
                val incoming = ratingEvent(original, original.eventId, original.startTimeMillis, now + 300_000L, 15)
                val selected =
                    ratingEvent(original, original.eventId + 1, original.startTimeMillis, now + 300_000L, 3)
                val stored = if (alreadyStored) listOf(incoming to "ISDB_18") else emptyList()
                (stored + (selected to "ISDB_6")) to listOf(incoming)
            }
        }
    }

    @Test(timeout = 60_000)
    fun currentScheduleEndCorrectionRespectsProviderOrder() {
        for (endMinutes in listOf(10L, 8L, 7L)) {
            val losesPriority = endMinutes >= 8L
            verifyCurrentRatingPublication(
                blockedRating = "ISDB_18",
                before = if (losesPriority) "UNKNOWN" else "ALLOWED",
                after = if (losesPriority) "BLOCKED" else "ALLOWED",
                currentRating = if (losesPriority) "ISDB_18" else "ISDB_6",
            ) { original, now ->
                val other = ratingEvent(original, original.eventId + 1, original.startTimeMillis, now + 480_000L, 15)
                val corrected =
                    ratingEvent(original, original.eventId, original.startTimeMillis, now + endMinutes * 60_000L, 3)
                listOf(original to "ISDB_6", other to "ISDB_18") to listOf(corrected)
            }
        }
    }

    @Test(timeout = 60_000)
    fun missingCurrentRowAllowsOnlyWhenBothRatingsAreAllowed() {
        for (blocked in listOf("ISDB_18", "ISDB_6", null)) {
            for (overlap in listOf(true, false)) {
                val before =
                    when (blocked) {
                        "ISDB_18" -> "ALLOWED"
                        "ISDB_6" -> "UNKNOWN"
                        else -> "BLOCKED"
                    }
                val after =
                    when {
                        overlap -> before
                        blocked == "ISDB_6" -> "BLOCKED"
                        else -> "ALLOWED"
                    }
                verifyCurrentRatingPublication(
                    blockedRating = blocked,
                    before = before,
                    after = after,
                    currentRating = if (overlap) "UNRATED" else "ISDB_6",
                ) { original, now ->
                    val offset = if (overlap) 600_000L else 2_400_000L
                    val pf =
                        ratingEvent(original, original.eventId + 1, now + offset, now + offset + 1_200_000L, 3)
                            .let { it.copy(source = it.source.copy(tableId = 0x4f)) }
                    val incoming = ratingEvent(original, original.eventId, now - 180_000L, now + 1_020_000L, 3)
                    listOf(pf to "ISDB_6") to listOf(incoming)
                }
            }
        }
    }

    @Test(timeout = 60_000)
    fun receivedPfOtherUsesPublicationPriorityBeforeAllowing() {
        for ((table, offset) in listOf(0x4f to -180_000L, 0x50 to -180_000L, 0x4f to 2_400_000L)) {
            val blocks = offset < 0
            verifyCurrentRatingPublication(
                blockedRating = "ISDB_18",
                before = if (blocks) "UNKNOWN" else "ALLOWED",
                after = if (blocks) "BLOCKED" else "ALLOWED",
                currentRating = if (blocks) "ISDB_18" else "UNRATED",
            ) { original, now ->
                val moved = ratingEvent(original, original.eventId, now - 1_380_000L, now - 180_000L, 3)
                val next =
                    ratingEvent(original, original.eventId + 1, now + offset, now + offset + 1_200_000L, 15)
                        .let { it.copy(source = it.source.copy(tableId = table)) }
                listOf(original to "ISDB_6") to listOf(moved, next)
            }
        }
        // 保存行の訂正がなくても、公開されるp/f otherの現在評価を反映する。
        verifyCurrentRatingPublication("ISDB_18", "UNKNOWN", "BLOCKED", "ISDB_18") { original, now ->
            val next =
                ratingEvent(original, original.eventId + 1, now - 180_000L, now + 1_020_000L, 15)
                    .let { it.copy(source = it.source.copy(tableId = 0x4f)) }
            listOf(original to "ISDB_6") to listOf(next)
        }
    }

    @Test(timeout = 60_000)
    fun followingPfMovesOnlyItsOwnStoredCurrentRow() {
        for (sameId in listOf(true, false)) {
            verifyCurrentRatingPublication(
                blockedRating = null,
                before = if (sameId) "UNKNOWN" else "ALLOWED",
                after = if (sameId) "BLOCKED" else "ALLOWED",
                currentRating = if (sameId) "UNRATED" else "ISDB_6",
            ) { original, now ->
                val id = if (sameId) original.eventId else original.eventId + 1
                val following =
                    ratingEvent(original, id, now + 300_000L, now + 1_500_000L, 3)
                        .let {
                            val source = it.source.copy(tableId = 0x4e, sectionNumber = 1, lastSectionNumber = 1)
                            it.copy(source = source)
                        }
                listOf(original to "ISDB_6") to listOf(following)
            }
        }
    }

    @Test(timeout = 60_000)
    fun movedFutureProgramUsesRetainedProviderRating() {
        for (currentStored in listOf(true, false)) {
            for (hasNewRating in listOf(true, false)) {
                verifyCurrentRatingPublication(
                    blockedRating = "ISDB_18",
                    before = if (hasNewRating) "ALLOWED" else "UNKNOWN",
                    after = if (hasNewRating) "ALLOWED" else "BLOCKED",
                    currentRating = if (hasNewRating) "ISDB_6" else "ISDB_18",
                ) { original, now ->
                    val future = ratingEvent(original, original.eventId + 1, now + 600_000L, now + 1_800_000L, 15)
                    val moved =
                        ratingEvent(original, future.eventId, now - 180_000L, now + 1_020_000L, 3).let {
                            if (hasNewRating) {
                                it
                            } else {
                                it.copy(descriptors = it.descriptors.copy(parentalRatings = emptyList()))
                            }
                        }
                    val stored = listOfNotNull((original to "ISDB_6").takeIf { currentStored }) + (future to "ISDB_18")
                    stored to listOf(moved)
                }
            }
        }
    }

    @Test(timeout = 60_000)
    fun unchangedPfOtherUsesRetainedProviderRatingWithoutWaiting() {
        for (blocked in listOf("ISDB_18", "ISDB_6")) {
            val expected = if (blocked == "ISDB_6") "BLOCKED" else "ALLOWED"
            verifyCurrentRatingPublication(blocked, expected, expected, "ISDB_6") { original, _ ->
                val saved = original.copy(source = original.source.copy(tableId = 0x4f))
                val incoming =
                    saved.copy(
                        source = saved.source.copy(version = 1),
                        descriptors = saved.descriptors.copy(parentalRatings = emptyList()),
                    )
                listOf(saved to "ISDB_6") to listOf(incoming)
            }
        }
    }

    @Test(timeout = 60_000)
    fun equalTimeNewProgramsDoNotGuessFutureProviderRowOrder() {
        for (blockedLast in listOf(true, false)) {
            for (bothAllowed in listOf(true, false)) {
                val blocked = blockedLast && !bothAllowed
                verifyCurrentRatingPublication(
                    blockedRating = "ISDB_18",
                    before = if (bothAllowed) "ALLOWED" else "UNKNOWN",
                    after = if (blocked) "BLOCKED" else "ALLOWED",
                    currentRating = if (blocked) "ISDB_18" else "ISDB_6",
                ) { original, now ->
                    val allowed = ratingEvent(original, original.eventId + 1, now - 180_000L, now + 1_020_000L, 3)
                    val rawRating = if (bothAllowed) 3 else 15
                    val other = ratingEvent(original, original.eventId, now - 180_000L, now + 1_020_000L, rawRating)
                    val events = if (blockedLast) listOf(allowed, other) else listOf(other, allowed)
                    emptyList<Pair<AribEvent, String>>() to events
                }
            }
        }
    }

    @Test(timeout = 60_000)
    fun currentScheduleCorrectionRanksNewCandidateAgainstRevisedTime() {
        for (startMinutes in listOf(-18L, -13L)) {
            val blocked = startMinutes < -15L
            verifyCurrentRatingPublication(
                blockedRating = "ISDB_18",
                before = if (blocked) "UNKNOWN" else "ALLOWED",
                after = if (blocked) "BLOCKED" else "ALLOWED",
                currentRating = if (blocked) "ISDB_18" else "ISDB_6",
            ) { original, now ->
                val saved = ratingEvent(original, original.eventId, now - 600_000L, now + 600_000L, 3)
                val correctedStart = now + startMinutes * 60_000L
                val corrected = ratingEvent(original, original.eventId, correctedStart, correctedStart + 1_200_000L, 3)
                val incoming = ratingEvent(original, original.eventId + 1, now - 900_000L, now + 300_000L, 15)
                listOf(saved to "ISDB_6") to listOf(corrected, incoming)
            }
        }
    }

    @Test(timeout = 60_000)
    fun lowerPfOtherDoesNotKeepAccessPending() {
        for (startMinutes in listOf(-15L, -5L)) {
            val blocked = startMinutes > -10L
            verifyCurrentRatingPublication(
                blockedRating = "ISDB_18",
                before = if (blocked) "UNKNOWN" else "ALLOWED",
                after = if (blocked) "BLOCKED" else "ALLOWED",
                currentRating = if (blocked) "ISDB_18" else "ISDB_6",
            ) { original, now ->
                val saved =
                    ratingEvent(original, original.eventId, now - 600_000L, now + 600_000L, 3)
                        .let { it.copy(source = it.source.copy(tableId = 0x4f)) }
                val start = now + startMinutes * 60_000L
                val incoming =
                    ratingEvent(original, original.eventId + 1, start, start + 1_200_000L, 15)
                        .let { it.copy(source = it.source.copy(tableId = 0x4f)) }
                listOf(saved to "ISDB_6") to listOf(incoming)
            }
        }
    }

    @Test(timeout = 60_000)
    fun currentPfMovementRetainsScheduleCompetitorRegardlessOfRowOrder() {
        for (table in listOf(0x4e, 0x4f)) {
            for (otherStartMinutes in listOf(-5L, -16L)) {
                verifyCurrentRatingPublication("ISDB_18", "UNKNOWN", "BLOCKED", "ISDB_18") { original, now ->
                    val saved = original.copy(source = original.source.copy(tableId = table))
                    val otherStart = now + otherStartMinutes * 60_000L
                    val other = ratingEvent(original, original.eventId + 1, otherStart, now + 300_000L, 15)
                    val moved = ratingEvent(saved, saved.eventId, now - 1_320_000L, now - 120_000L, 3)
                    listOf(saved to "ISDB_6", other to "ISDB_18") to listOf(moved)
                }
            }
        }
    }

    @Test(timeout = 60_000)
    fun rejectedHighestScheduleFallsBackToAcceptedCurrentCandidate() {
        for (overlapsPf in listOf(true, false)) {
            for (hasRating in listOf(true, false)) {
                verifyCurrentRatingPublication(
                    blockedRating = "ISDB_18",
                    before = if (overlapsPf) "UNKNOWN" else "ALLOWED",
                    after = if (overlapsPf) "BLOCKED" else "ALLOWED",
                    currentRating =
                        if (overlapsPf) {
                            "ISDB_18"
                        } else if (hasRating) {
                            "ISDB_6"
                        } else {
                            "UNRATED"
                        },
                ) { original, now ->
                    val future =
                        ratingEvent(original, original.eventId + 2, now + 600_000L, now + 1_800_000L, 3)
                            .let { it.copy(source = it.source.copy(tableId = 0x4e)) }
                    val lower = ratingEvent(original, original.eventId, now - 240_000L, now + 360_000L, 15)
                    val end = now + if (overlapsPf) 1_080_000L else 540_000L
                    val higher =
                        ratingEvent(original, original.eventId + 1, now - 120_000L, end, 3)
                            .let {
                                if (hasRating) {
                                    it
                                } else {
                                    it.copy(descriptors = it.descriptors.copy(parentalRatings = emptyList()))
                                }
                            }
                    listOf(future to "ISDB_6") to listOf(lower, higher)
                }
            }
        }
    }

    @Test(timeout = 60_000)
    fun rejectedSingleOrMultipleScheduleCandidatesKeepStoredCurrentBlocked() {
        for (count in 1..2) {
            verifyCurrentRatingPublication(
                blockedRating = "ISDB_18",
                before = "BLOCKED",
                after = "BLOCKED",
                currentRating = "ISDB_18",
                expectNoWrites = true,
            ) { original, now ->
                val saved = ratingEvent(original, original.eventId, now - 600_000L, now + 600_000L, 15)
                val future =
                    ratingEvent(original, original.eventId + 3, now + 600_000L, now + 1_800_000L, 3)
                        .let { it.copy(source = it.source.copy(tableId = 0x4e)) }
                val incoming =
                    (1..count).map { index ->
                        ratingEvent(original, original.eventId + index, now - index * 180_000L, now + 1_020_000L, 15)
                    }
                listOf(saved to "ISDB_18", future to "ISDB_6") to incoming
            }
        }
    }

    @Test(timeout = 60_000)
    fun rejectedScheduleKeepsSameOccurrenceRatingRegardlessOfCandidateCount() {
        for (sameOccurrence in listOf(true, false)) {
            for (count in 1..2) {
                val access = if (sameOccurrence) "UNKNOWN" else "ALLOWED"
                verifyCurrentRatingPublication(
                    "ISDB_18",
                    access,
                    access,
                    "ISDB_6",
                    expectNoWrites = true,
                ) { original, now ->
                    val start = now / 1_000L * 1_000L - 600_000L
                    val saved = ratingEvent(original, original.eventId, start, start + 1_200_000L, 3)
                    val future =
                        ratingEvent(original, original.eventId + 5, start + 1_200_000L, start + 2_400_000L, 3)
                            .let { it.copy(source = it.source.copy(tableId = 0x4e)) }
                    val events =
                        (1..count).map { index ->
                            val id = if (sameOccurrence && index == 1) original.eventId else original.eventId + index
                            ratingEvent(original, id, start - (index - 1) * 180_000L, start + 1_620_000L, 15)
                        }
                    val incoming = receiveRatingEvents(events)
                    listOf(saved to "ISDB_6", future to "ISDB_6") to incoming
                }
            }
        }
    }

    @Test(timeout = 60_000)
    fun rejectedPfOtherKeepsOnlyEligibleSameOccurrenceRating() {
        for (storedTable in listOf(0x4f, 0x4e, 0x50)) {
            for (sameOccurrence in listOf(true, false)) {
                val access = if (sameOccurrence && storedTable != 0x4e) "UNKNOWN" else "ALLOWED"
                verifyCurrentRatingPublication(
                    "ISDB_18",
                    access,
                    access,
                    "ISDB_6",
                    expectNoWrites = true,
                ) { original, now ->
                    val start = now / 1_000L * 1_000L - 600_000L
                    val saved =
                        ratingEvent(original, original.eventId, start, start + 1_200_000L, 3)
                            .let { it.copy(source = it.source.copy(tableId = storedTable)) }
                    val future =
                        ratingEvent(original, original.eventId + 5, start + 1_200_000L, start + 2_400_000L, 3)
                            .let { it.copy(source = it.source.copy(tableId = 0x4e)) }
                    val id = if (sameOccurrence) original.eventId else original.eventId + 1
                    val corrected =
                        ratingEvent(original, id, start, start + 1_620_000L, 15)
                            .let { it.copy(source = it.source.copy(tableId = 0x4f)) }
                    listOf(saved to "ISDB_6", future to "ISDB_6") to receiveRatingEvents(listOf(corrected))
                }
            }
        }
    }

    @Test(timeout = 60_000)
    fun lowerAcceptedScheduleKeepsSameOccurrenceRatingUntilCurrentSelectionChanges() {
        for (reverse in listOf(false, true)) {
            for (other in OtherScheduleSelection.entries) {
                val currentChanges = other == OtherScheduleSelection.CURRENT
                val access = if (currentChanges) "ALLOWED" else "UNKNOWN"
                verifyCurrentRatingPublication(
                    "ISDB_18",
                    access,
                    access,
                    "ISDB_6",
                    expectNoWrites = other == OtherScheduleSelection.REJECTED,
                    expectedCurrentEventId = if (currentChanges) 103 else 102,
                    expectedStoredEventIds =
                        if (other == OtherScheduleSelection.REJECTED) setOf(102, 107) else setOf(102, 103, 107),
                ) { original, now ->
                    val start = now / 1_000L * 1_000L - 600_000L
                    val saved = ratingEvent(original, original.eventId, start, start + 1_200_000L, 3)
                    val future =
                        ratingEvent(original, original.eventId + 5, start + 1_200_000L, start + 2_400_000L, 3)
                            .let { it.copy(source = it.source.copy(tableId = 0x4e)) }
                    val corrected = ratingEvent(original, original.eventId, start, start + 1_620_000L, 15)
                    val otherStart = if (currentChanges) start + 300_000L else start - 180_000L
                    val otherEnd = start + if (other == OtherScheduleSelection.REJECTED) 1_620_000L else 900_000L
                    val candidate = ratingEvent(original, original.eventId + 1, otherStart, otherEnd, 3)
                    val events = listOf(corrected, candidate)
                    val incoming = receiveRatingEvents(if (reverse) events.reversed() else events)
                    listOf(saved to "ISDB_6", future to "ISDB_6") to incoming
                }
            }
        }
    }

    private enum class OtherScheduleSelection { LOWER, REJECTED, CURRENT }

    private fun encodeRatingEvent(event: AribEvent): List<Int> {
        fun bcd(value: Int) = (value / 10 shl 4) or (value % 10)
        val local =
            java.time.Instant
                .ofEpochMilli(event.startTimeMillis)
                .atOffset(java.time.ZoneOffset.ofHours(9))
        val mjd = (local.toLocalDate().toEpochDay() + 40_587).toInt()
        val seconds = (event.durationMillis / 1_000).toInt()
        return listOf(
            event.eventId shr 8,
            event.eventId and 255,
            mjd shr 8,
            mjd and 255,
            bcd(local.hour),
            bcd(local.minute),
            bcd(local.second),
            bcd(seconds / 3_600),
            bcd(seconds / 60 % 60),
            bcd(seconds % 60),
            0x80,
            6,
            0x55,
            4,
            'J'.code,
            'P'.code,
            'N'.code,
            event.descriptors.parentalRatings
                .single()
                .rawRatingByte,
        )
    }

    private fun receiveRatingEvents(events: List<AribEvent>): List<AribEvent> {
        val key = events.first().serviceKey
        val tableId = events.first().source.tableId
        check(events.all { it.source.tableId == tableId })
        val eventLoop = events.flatMap(::encodeRatingEvent)
        val length = 15 + eventLoop.size
        val bytes =
            (
                listOf(
                    tableId,
                    0xf0 or (length shr 8),
                    length and 255,
                    key.serviceId shr 8,
                    key.serviceId and 255,
                    0xc3,
                    0,
                    0,
                    key.transportStreamId shr 8,
                    key.transportStreamId and 255,
                    key.originalNetworkId shr 8,
                    key.originalNetworkId and 255,
                    0,
                    tableId,
                ) + eventLoop + listOf(0, 0, 0, 0)
            ).map(Int::toByte).toByteArray()
        writeSectionCrc(bytes)
        return AribSiEngine(RuntimeEnvironment.getApplication()).use { engine ->
            engine.setDiscoveryProfile(SiDiscoveryProfile.BS)
            check(engine.ingestSection(TsPid.EIT, bytes).status == SiStatus.OK)
            engine.takeProgramPublishSnapshot().events.also { received ->
                check(received.all { it.source.tableId == tableId })
                val receivedTimes = received.map { it.eventId to it.startTimeMillis }.toSet()
                check(receivedTimes == events.map { it.eventId to it.startTimeMillis }.toSet())
            }
        }
    }

    @Test(timeout = 60_000)
    fun rejectedScheduleRetainsReceivedRatingsWithoutCurrentRow() {
        for (blocked in listOf("ISDB_18", "ISDB_6", null)) {
            for (reverse in listOf(false, true)) {
                val access =
                    when (blocked) {
                        "ISDB_18" -> "UNKNOWN"
                        "ISDB_6" -> "ALLOWED"
                        else -> "BLOCKED"
                    }
                verifyCurrentRatingPublication(blocked, access, access, "UNRATED") { original, now ->
                    val future =
                        ratingEvent(original, original.eventId + 2, now + 600_000L, now + 1_800_000L, 3)
                            .let { it.copy(source = it.source.copy(tableId = 0x4f)) }
                    val first = ratingEvent(original, original.eventId, now - 180_000L, now + 1_020_000L, 15)
                    val second = ratingEvent(original, original.eventId + 1, now - 240_000L, now + 960_000L, 15)
                    val incoming = listOf(first, second)
                    listOf(future to "ISDB_6") to if (reverse) incoming.reversed() else incoming
                }
            }
        }
        // 保存先がなく同順位なら、受信した一方の評価だけで許可しない。
        verifyCurrentRatingPublication("ISDB_18", "UNKNOWN", "UNKNOWN", "UNRATED") { original, now ->
            val future =
                ratingEvent(original, original.eventId + 2, now + 600_000L, now + 1_800_000L, 3)
                    .let { it.copy(source = it.source.copy(tableId = 0x4f)) }
            val first = ratingEvent(original, original.eventId, now - 180_000L, now + 1_020_000L, 15)
            val second = ratingEvent(original, original.eventId + 1, now - 180_000L, now + 1_020_000L, 3)
            listOf(future to "ISDB_6") to listOf(first, second)
        }
    }

    @Test(timeout = 60_000)
    fun missingRatingUsesWriterSelectedRowEvenAtSameStartTime() {
        for (endMinutes in listOf(3L, 6L, 10L)) {
            val changesCurrent = endMinutes <= 6L
            verifyCurrentRatingPublication(
                "ISDB_18",
                if (changesCurrent) "UNKNOWN" else "ALLOWED",
                if (changesCurrent) "BLOCKED" else "ALLOWED",
                if (changesCurrent) "ISDB_18" else "ISDB_6",
            ) { original, now ->
                val current = ratingEvent(original, original.eventId, now - 300_000L, now + 360_000L, 3)
                val future = ratingEvent(original, original.eventId, now + 5_400_000L, now + 6_600_000L, 15)
                val incoming =
                    ratingEvent(original, original.eventId, current.startTimeMillis, now + endMinutes * 60_000L, 3)
                        .let { it.copy(descriptors = it.descriptors.copy(parentalRatings = emptyList())) }
                listOf(current to "ISDB_6", future to "ISDB_18") to listOf(incoming)
            }
        }
        for (alternateRow in listOf(false, true)) {
            for (explicitRating in listOf(false, true)) {
                if (alternateRow && !explicitRating) continue
                verifyCurrentRatingPublication("ISDB_18", "ALLOWED", "ALLOWED", "ISDB_6") { original, now ->
                    val current = ratingEvent(original, original.eventId, now - 300_000L, now + 360_000L, 3)
                    val future = ratingEvent(original, original.eventId, now + 5_400_000L, now + 6_600_000L, 15)
                    val incoming =
                        ratingEvent(original, original.eventId, current.startTimeMillis, now + 180_000L, 3)
                            .let {
                                if (explicitRating) {
                                    it
                                } else {
                                    it.copy(descriptors = it.descriptors.copy(parentalRatings = emptyList()))
                                }
                            }
                    val rows =
                        if (alternateRow) {
                            listOf(current to "ISDB_6", future to "ISDB_18")
                        } else {
                            listOf(current to "ISDB_6")
                        }
                    rows to listOf(incoming)
                }
            }
        }
    }

    private fun ratingEvent(
        original: AribEvent,
        eventId: Int,
        start: Long,
        end: Long,
        rawRating: Int,
    ): AribEvent =
        original.copy(
            eventId = eventId,
            stableIdentity = ProviderDataBridge.buildProgramKey(original.serviceKey, eventId),
            startTimeMillis = start,
            durationMillis = end - start,
            source = original.source.copy(version = 1),
            descriptors = original.descriptors.copy(parentalRatings = listOf(AribParentalRating("JPN", rawRating))),
        )

    // 各試験は初回視聴判定、実際の公開worker、保存後の再評価と現在行を同じ採取時刻で比較する。
    @Suppress("LongMethod", "LongParameterList", "MaxLineLength")
    private fun verifyCurrentRatingPublication(
        blockedRating: String?,
        before: String,
        after: String,
        currentRating: String,
        expectNoWrites: Boolean = false,
        expectedCurrentEventId: Int? = null,
        expectedStoredEventIds: Set<Int>? = null,
        scenario: (AribEvent, Long) -> Pair<List<Pair<AribEvent, String>>, List<AribEvent>>,
    ) {
        val application = RuntimeEnvironment.getApplication()
        val provider =
            ChannelOnlyProvider("current-rating-publication").apply {
                trackProgramRows = true
                programRatingSatellite = true
            }
        provider.attachInfo(application, ProviderInfo().apply { authority = TvContract.AUTHORITY })
        ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
        val context = ratingTestContext(application, blockRated = false, blockedRating = blockedRating)
        val session = MaleicacidLiveSession(context, context, "current-rating-publication", "current-rating-publication")
        val owner = ReflectionHelpers.getField<LifecycleSerialExecutor>(session, "sessionExecutor")
        val resume = CountDownLatch(1)
        val key = ServiceKey(4, 1, 2)
        TunerFrontendLeaseTransitionTest.NativeTuner.successfulTunes = true
        val now = System.currentTimeMillis()
        val full = snapshotForBothStations()
        val original =
            full.programs.events.single { it.serviceKey == key }.let {
                it.copy(
                    startTimeMillis = now - 900_000L,
                    durationMillis = 1_200_000L,
                    source = it.source.copy(tableId = 0x50),
                    descriptors = it.descriptors.copy(parentalRatings = listOf(AribParentalRating("JPN", 3))),
                )
            }
        val (stored, incoming) = scenario(original, now)
        val facts =
            full.semanticFactsByServiceKey.getValue(key).let {
                it.copy(eitPresentFollowing = true, smd = it.smd.copy(broadcastSystem = BroadcastSystem.ISDB_S_BS))
            }
        val snapshot =
            full.copy(
                programs =
                    full.programs.copy(
                        discoveryProfile = SiDiscoveryProfile.BS,
                        events = incoming,
                        semanticFactsByServiceKey = mapOf(key to facts),
                    ),
                semanticFactsByServiceKey = mapOf(key to facts),
            )
        try {
            check(session.onTune(TvContract.buildChannelUri(2L)))
            owner.callControl(5_000L) {
                ReflectionHelpers.setField(session, "currentRatingProfile", AribRatingMapper.BroadcastProfile.BS_CS)
                stored.forEachIndexed { index, (event, rating) -> seedScheduleRating(provider, event, 1001L + index, rating) }
            }
            awaitLivePublication()
            val mutationCount = AtomicInteger()
            if (expectNoWrites) provider.beforeBatch = { count -> mutationCount.addAndGet(count) }
            pauseProgramPublication(resume)
            owner.callControl(5_000L) {
                ReflectionHelpers.setField(session, "latestLiveSnapshot", snapshot)
                publishFixtureSnapshot(session)
                reevaluateRating(session)
                val access = ReflectionHelpers.getField<Any>(session, "lastParentalAccessState").toString()
                check(access == before) { "公開前 expected=$before actual=$access incoming=$incoming blocked=$blockedRating" }
            }
            resume.countDown()
            awaitPublicationNotification(owner)
            owner.callControl(5_000L) {
                val access = ReflectionHelpers.getField<Any>(session, "lastParentalAccessState").toString()
                check(access == after) { "公開後 expected=$after actual=$access incoming=$incoming blocked=$blockedRating" }
                reevaluateRating(session)
                check(ReflectionHelpers.getField<Any>(session, "lastParentalAccessState").toString() == after)
                val resolver = CurrentProgramRatingResolver(context, "current-rating-publication")
                val result =
                    resolver.resolveDetailed(TvContract.buildChannelUri(2L), key, emptyList(), AribRatingMapper.BroadcastProfile.BS_CS)
                        as CurrentProgramRatingResolver.ResolveResult.Ratings
                val expected =
                    if (currentRating == "UNRATED") {
                        TvContentRating.UNRATED
                    } else {
                        TvContentRating.createRating("com.android.tv", "ISDB", currentRating)
                    }
                check(result.ratingSet.ratingsForBlocking() == listOf(expected))
                expectedCurrentEventId?.let { check(result.ratingSet.eventId == it) }
                expectedStoredEventIds?.let { ids ->
                    check(
                        provider.programRows.values
                            .map { it.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID) }
                            .toSet() == ids,
                    )
                }
                if (expectNoWrites) {
                    check(mutationCount.get() == 0)
                    check(provider.programRows.size == stored.size)
                }
            }
        } finally {
            resume.countDown()
            session.onRelease()
            check(owner.awaitTermination(5, TimeUnit.SECONDS))
        }
    }

    private fun reevaluateRating(session: MaleicacidLiveSession) {
        ReflectionHelpers.callInstanceMethod<Unit>(
            session,
            "reevaluateParentalControls",
            ClassParameter.from(Boolean::class.javaPrimitiveType, false),
            ClassParameter.from(Boolean::class.javaPrimitiveType, true),
        )
    }

    private fun seedScheduleRating(
        provider: ChannelOnlyProvider,
        event: AribEvent,
        rowId: Long = 1001L,
        rating: String = "ISDB_6",
    ) {
        val record =
            ProgramRecord(
                event.serviceKey,
                event.eventId,
                ProviderDataBridge.buildProgramKey(event.serviceKey, event.eventId),
                event.startTimeMillis,
                event.durationMillis,
                "保存番組",
                "",
                source = event.source,
                casFactsCanonicalJson = testCasFacts(false),
            )
        val encoded = ProviderDataBridge.buildProgramProviderData(record) as ProviderDataBridge.Success
        provider.programRows[rowId] =
            ContentValues().apply {
                put(TvContract.Programs.COLUMN_CHANNEL_ID, 2L)
                put(TvContract.Programs.COLUMN_EVENT_ID, event.eventId)
                put(TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS, event.startTimeMillis)
                put(TvContract.Programs.COLUMN_END_TIME_UTC_MILLIS, event.startTimeMillis + event.durationMillis)
                put(TvContract.Programs.COLUMN_CONTENT_RATING, "com.android.tv/ISDB/$rating")
                put(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA, encoded.bytes)
            }
    }

    private fun verifyShorteningControls(
        context: Context,
        original: AribEvent,
        snapshot: ProgramPublishSnapshot,
    ) {
        val shortened = snapshot.events.single()
        val resolver = CurrentProgramRatingResolver(context, "shortened-rating")
        val profile = AribRatingMapper.BroadcastProfile.BS_CS
        val current =
            resolver.resolveDetailed(TvContract.buildChannelUri(2L), original.serviceKey, emptyList(), profile)
                as CurrentProgramRatingResolver.ResolveResult.Ratings
        val stored = current.ratingSet
        check(stored.providerTableId == original.source.tableId)
        val unrelated =
            listOf(
                shortened.copy(eventId = shortened.eventId + 1),
                shortened.copy(serviceKey = ServiceKey(4, 2, 1)),
                original.copy(startTimeMillis = original.startTimeMillis - 90_000_000L),
                shortened.copy(timingState = com.maleicacid.tvinput.aribsi.EitTimingState.UNDEFINED_TIME),
                shortened.copy(source = shortened.source.copy(tableId = 0x58)),
            )
        val channelUri = TvContract.buildChannelUri(2L)

        fun pendingFor(events: List<AribEvent>) =
            resolver.unpublishedScheduleRating(stored, snapshot.copy(events = events), profile, channelUri = channelUri)
        check(pendingFor(emptyList()) == null)
        val originalEnd = original.startTimeMillis + original.durationMillis
        check(stored.changesCurrentSelection(listOf(original), originalEnd) == null)
        unrelated.forEach {
            check(pendingFor(listOf(it)) == null)
        }
        val storedPf = stored.copy(providerTableId = 0x4e)
        check(resolver.unpublishedScheduleRating(storedPf, snapshot, profile, channelUri = channelUri) == null)
    }

    private fun seedOverlappingFuturePf(
        provider: ChannelOnlyProvider,
        event: AribEvent,
    ) {
        val key = event.serviceKey
        val future =
            event.copy(
                eventId = event.eventId + 1,
                startTimeMillis = event.startTimeMillis + 180_000L,
                durationMillis = 600_000L,
                source = event.source.copy(tableId = 0x4f),
            )
        listOf(event, future).forEachIndexed { index, sample ->
            val record =
                ProgramRecord(
                    key,
                    sample.eventId,
                    ProviderDataBridge.buildProgramKey(key, sample.eventId),
                    sample.startTimeMillis,
                    sample.durationMillis,
                    "保存番組",
                    "",
                    source = sample.source,
                    casFactsCanonicalJson = testCasFacts(false),
                )
            val encoded = ProviderDataBridge.buildProgramProviderData(record) as ProviderDataBridge.Success
            provider.programRows[1001L + index] =
                ContentValues().apply {
                    put(TvContract.Programs.COLUMN_CHANNEL_ID, 2L)
                    put(TvContract.Programs.COLUMN_EVENT_ID, sample.eventId)
                    put(TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS, sample.startTimeMillis)
                    put(TvContract.Programs.COLUMN_END_TIME_UTC_MILLIS, sample.startTimeMillis + sample.durationMillis)
                    put(TvContract.Programs.COLUMN_CONTENT_RATING, "com.android.tv/ISDB/ISDB_6")
                    put(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA, encoded.bytes)
                }
        }
    }

    private fun rememberSameProgramForVideoUpdate(
        session: MaleicacidLiveSession,
        event: AribEvent,
    ) {
        val priorRating =
            CurrentProgramRatingResolver.CurrentProgramRatingSet(
                listOfNotNull(TvContentRating.unflattenFromString("com.android.tv/ISDB/ISDB_6")),
                CurrentProgramRatingResolver.Source.LATEST_EIT_CACHE,
                event.serviceKey,
                event.eventId,
                event.startTimeMillis,
                event.startTimeMillis + event.durationMillis,
            )
        ReflectionHelpers.setField(session, "lastAllowedProgram", priorRating)
    }

    private fun allowPreviousProgramWhileWaitingForReplacement(
        session: MaleicacidLiveSession,
        provider: ChannelOnlyProvider,
        replacement: AribEvent,
        surface: android.view.Surface,
    ) {
        val key = replacement.serviceKey
        val priorId = replacement.eventId + 1
        val priorStart = replacement.startTimeMillis - 60_000L
        val priorEnd = replacement.startTimeMillis + replacement.durationMillis
        val record =
            ProgramRecord(
                key,
                priorId,
                ProviderDataBridge.buildProgramKey(key, priorId),
                priorStart,
                priorEnd - priorStart,
                "前の番組",
                "",
                source = replacement.source,
                casFactsCanonicalJson = testCasFacts(false),
            )
        val encoded = ProviderDataBridge.buildProgramProviderData(record) as ProviderDataBridge.Success
        provider.ratingRow =
            ContentValues().apply {
                put(TvContract.Programs.COLUMN_EVENT_ID, priorId)
                put(TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS, priorStart)
                put(TvContract.Programs.COLUMN_END_TIME_UTC_MILLIS, priorEnd)
                put(TvContract.Programs.COLUMN_CONTENT_RATING, "com.android.tv/ISDB/ISDB_6")
                put(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA, encoded.bytes)
            }
        ReflectionHelpers.callInstanceMethod<Unit>(
            session,
            "reevaluateParentalControls",
            ClassParameter.from(Boolean::class.javaPrimitiveType, false),
            ClassParameter.from(Boolean::class.javaPrimitiveType, true),
        )
        check(ReflectionHelpers.getField<Any>(session, "lastParentalAccessState").toString() == "ALLOWED")
        ReflectionHelpers.setField(session, "surface", surface)
        val signature = AvPlaybackSignature(key, null, TsPid(0x101), 0x1b, null, null, true, false)
        ReflectionHelpers.setField(session, "playbackState", PlaybackStartState.Started(signature, 7L))
    }

    private fun verifyInitialProviderNotificationKeepsTuning(
        session: MaleicacidLiveSession,
        owner: LifecycleSerialExecutor,
        provider: ChannelOnlyProvider,
    ) {
        owner.callControl(5_000L) {
            check(ReflectionHelpers.getField<ServiceKey>(session, "currentService") == ServiceKey(4, 1, 2))
            check(ReflectionHelpers.getField<PlaybackStartState>(session, "playbackState") == PlaybackStartState.Idle)
        }
        val unavailable = mutableListOf<Int>()
        val callbackType = Class.forName("android.media.tv.ITvInputSessionCallback")
        val callback =
            java.lang.reflect.Proxy.newProxyInstance(
                callbackType.classLoader,
                arrayOf(callbackType),
            ) { _, method, args ->
                if (method.name == "onVideoUnavailable") unavailable += args[0] as Int
                null
            }
        ReflectionHelpers.setField(session, "mSessionCallback", callback)
        ReflectionHelpers.setField(session, "mHandler", android.os.Handler(android.os.Looper.getMainLooper()))
        val queries = AtomicInteger()
        provider.beforeProgramQuery = {
            queries.incrementAndGet()
            error("初回SI未確定時の照会失敗")
        }
        try {
            val resolver = RuntimeEnvironment.getApplication().contentResolver
            for (uri in listOf(TvContract.buildChannelUri(1L), TvContract.buildProgramUri(3001L))) {
                resolver.notifyChange(uri, null)
                awaitPublicationNotification(owner)
                org.robolectric.Shadows
                    .shadowOf(android.os.Looper.getMainLooper())
                    .idle()
                check(queries.get() == 0)
                check(TvInputManager.VIDEO_UNAVAILABLE_REASON_UNKNOWN !in unavailable)
            }
        } finally {
            provider.beforeProgramQuery = {}
        }
    }

    private fun verifyUnrelatedProviderNotificationWithParentalControlsDisabled() {
        val context = RuntimeEnvironment.getApplication()
        val provider = ChannelOnlyProvider("provider-queue")
        provider.attachInfo(context, ProviderInfo().apply { authority = TvContract.AUTHORITY })
        ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
        TunerFrontendLeaseTransitionTest.NativeTuner.successfulTunes = true
        val session = MaleicacidLiveSession(context, context, "provider-queue", "provider-queue")
        val owner = ReflectionHelpers.getField<LifecycleSerialExecutor>(session, "sessionExecutor")
        try {
            check(session.onTune(TvContract.buildChannelUri(2L)))
            owner.callControl(5_000L) { Unit }
            withFullDataQueue(session, owner) {
                context.contentResolver.notifyChange(TvContract.buildChannelUri(1L), null)
                check(!ReflectionHelpers.getField<AtomicBoolean>(session, "releaseOnce").get())
            }
            awaitPublicationNotification(owner)
            check(session.onTune(TvContract.buildChannelUri(1L)))
        } finally {
            session.onRelease()
            check(owner.awaitTermination(5, TimeUnit.SECONDS))
        }
    }

    private fun verifyProviderNotificationsPreserveDataOrder(
        session: MaleicacidLiveSession,
        owner: LifecycleSerialExecutor,
        provider: ChannelOnlyProvider,
    ) {
        val resolver = RuntimeEnvironment.getApplication().contentResolver
        val caller = Executors.newSingleThreadExecutor()
        try {
            for (uri in listOf(TvContract.buildChannelUri(1), TvContract.buildProgramUri(3001))) {
                val drained = CountDownLatch(1)
                val queueSizes = mutableListOf<Int>()
                provider.beforeProgramQuery = {
                    queueSizes += owner.queue.size
                    if (queueSizes.size <= 65) {
                        caller
                            .submit {
                                session.onAppPrivateCommand("fill-data-queue", null)
                                resolver.notifyChange(uri, null)
                            }.get(5, TimeUnit.SECONDS)
                    } else {
                        drained.countDown()
                    }
                }
                resolver.notifyChange(uri, null)
                check(drained.await(8, TimeUnit.SECONDS))
                owner.callControl(5_000L) {
                    check(queueSizes.size == 66 && queueSizes.all { it == 0 }) { "待ち件数=$queueSizes" }
                    check(!ReflectionHelpers.getField<AtomicBoolean>(session, "releaseOnce").get())
                    provider.beforeProgramQuery = {}
                }
            }
        } finally {
            caller.shutdownNow()
        }
    }

    private fun withFullDataQueue(
        session: MaleicacidLiveSession,
        owner: LifecycleSerialExecutor,
        whileBlocked: () -> Unit,
    ) {
        val entered = CountDownLatch(1)
        val resume = CountDownLatch(1)
        owner.executeControl {
            entered.countDown()
            check(resume.await(10, TimeUnit.SECONDS))
        }
        val drained = CountDownLatch(1)
        try {
            check(entered.await(5, TimeUnit.SECONDS))
            repeat(63) { session.onAppPrivateCommand("fill-data-queue", null) }
            owner.execute { drained.countDown() }
            whileBlocked()
        } finally {
            resume.countDown()
        }
        check(drained.await(5, TimeUnit.SECONDS))
    }

    private fun verifyRepeatedProviderNotificationsDoNotStopAgain(
        session: MaleicacidLiveSession,
        owner: LifecycleSerialExecutor,
    ) {
        val controller = ReflectionHelpers.getField<TunerController>(session, "tunerController")
        val pipeline = ReflectionHelpers.getField<PlaybackPipeline>(controller, "playbackPipeline")
        val generation = pipeline.currentPlaybackGenerationForTest()
        val resolver = RuntimeEnvironment.getApplication().contentResolver
        repeat(2) {
            resolver.notifyChange(TvContract.buildChannelUri(1), null)
            resolver.notifyChange(TvContract.buildProgramUri(3001), null)
            awaitPublicationNotification(owner)
            owner.callControl(5_000L) {
                check(pipeline.currentPlaybackGenerationForTest() == generation)
                val state = ReflectionHelpers.getField<PlaybackStartState>(session, "playbackState")
                check(state == PlaybackStartState.Stopped)
            }
        }
    }

    private fun awaitPublicationNotification(owner: LifecycleSerialExecutor) {
        awaitLivePublication()
        val notificationDrained = CountDownLatch(1)
        owner.execute { notificationDrained.countDown() }
        check(notificationDrained.await(5, TimeUnit.SECONDS))
    }

    @Test(timeout = 60_000)
    fun cancellationStopsLaterBatchesWithinOneService() {
        for (deleting in listOf(false, true)) {
            for (cancel in listOf(false, true)) {
                verifyBatchCancellation(deleting, cancel)
            }
        }
    }

    @Suppress("LongMethod")
    private fun verifyBatchCancellation(
        deleting: Boolean,
        cancel: Boolean,
    ) {
        val context = RuntimeEnvironment.getApplication()
        val provider = ChannelOnlyProvider("batch").apply { trackBatchRows = true }
        provider.attachInfo(context, ProviderInfo().apply { authority = TvContract.AUTHORITY })
        ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
        val publisher = LiveProgramPublisher(context, "batch", AtomicBoolean(), AtomicBoolean())
        val full = snapshotForBothStations()
        val key = ServiceKey(4, 1, 2)
        val sample = full.programs.events.single { it.serviceKey == key }
        val count = 70
        val events =
            List(count) { index ->
                sample.copy(
                    eventId = 200 + index,
                    stableIdentity = ProviderDataBridge.buildProgramKey(key, 200 + index),
                    startTimeMillis = sample.startTimeMillis + index * sample.durationMillis,
                    source = sample.source.copy(tableId = 0x50),
                )
            }
        val initial =
            LiveProgramPublisher.Input(
                full.programs.copy(events = events),
                key,
                com.maleicacid.tvinput.aribsi.AribRatingMapper.BroadcastProfile.UNRESOLVED,
                com.maleicacid.tvinput.aribsi.ServicePolicyEvaluator
                    .evaluateLive(full, key),
                emptyMap(),
            )
        val entered = CountDownLatch(1)
        val resume = CountDownLatch(1)
        var firstSize = 0
        val batches = AtomicInteger()
        try {
            if (deleting) {
                publisher.submit(initial)
                awaitLivePublication()
                check(provider.batchRows.size == count)
            }
            provider.beforeBatch = { size ->
                if (batches.incrementAndGet() == 1) {
                    firstSize = size
                    entered.countDown()
                    check(resume.await(10, TimeUnit.SECONDS))
                }
            }
            val input =
                if (deleting) {
                    val window =
                        AribEpgUpdateWindow(
                            serviceKey = key,
                            windowStartMillis = sample.startTimeMillis,
                            windowEndMillis = sample.startTimeMillis + count * sample.durationMillis,
                            validProgramStableIdentities = emptyList(),
                            deletionAuthoritative = true,
                        )
                    initial.copy(snapshot = initial.snapshot.copy(events = emptyList(), updateWindows = listOf(window)))
                } else {
                    initial
                }
            publisher.submit(input)
            check(entered.await(5, TimeUnit.SECONDS))
            check(firstSize in 1 until count)
            if (cancel) publisher.reset()
            resume.countDown()
            awaitLivePublication()
            val completed = if (deleting) count - provider.batchRows.size else provider.batchRows.size
            check(
                completed == if (cancel) firstSize else count,
            ) { "deleting=$deleting cancel=$cancel completed=$completed first=$firstSize" }
            check((batches.get() == 1) == cancel)
        } finally {
            resume.countDown()
            publisher.reset()
        }
    }

    @Test(timeout = 30_000)
    fun coalescedVideoUpdatesRetainBothProgramKeys() {
        for (correction in ProgramCorrection.entries) {
            verifyCoalescedVideoPreservesNewEit(correction, coalesce = true)
            if (correction.replacesEvent) verifyCoalescedVideoPreservesNewEit(correction, coalesce = false)
        }
        verifyPublicationOrderAcrossSessions(videoOnly = false)
        verifyPublicationOrderAcrossSessions(videoOnly = true)
    }

    private enum class ProgramCorrection(
        val replacesEvent: Boolean = false,
    ) {
        END_ONLY,
        START_MOVED,
        REPLACED(replacesEvent = true),
        ENDS_AT_OLD_START(replacesEvent = true),
        VACANCY(replacesEvent = true),
    }

    // 同じ公開順で訂正済みの行と、訂正が空けた区間にあった削除済みの行を確認する。
    @Suppress("LongMethod")
    private fun verifyCoalescedVideoPreservesNewEit(
        correction: ProgramCorrection,
        coalesce: Boolean,
    ) {
        val duration = 30_000L
        val context = RuntimeEnvironment.getApplication()
        val provider = ChannelOnlyProvider("video-keys").apply { trackProgramRows = true }
        provider.attachInfo(context, ProviderInfo().apply { authority = TvContract.AUTHORITY })
        ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
        val publisher = LiveProgramPublisher(context, "video-keys", AtomicBoolean(), AtomicBoolean())
        val other = LiveProgramPublisher(context, "video-keys", AtomicBoolean(), AtomicBoolean())
        val full = snapshotForBothStations()
        val key = ServiceKey(4, 1, 2)
        val first = full.programs.events.single { it.serviceKey == key }
        val second =
            first.copy(
                eventId = 103,
                stableIdentity = ProviderDataBridge.buildProgramKey(key, 103),
                startTimeMillis = first.startTimeMillis + first.durationMillis,
                source = first.source.copy(tableId = 0x50),
            )
        val snapshot = full.programs.copy(events = listOf(first, second))
        val firstKey = checkNotNull(first.stableIdentity)
        val secondKey = checkNotNull(second.stableIdentity)
        val firstFormat = PlaybackPipeline.VideoFormatInfo(0x1b, "video/avc", 1920, 1080)
        val secondFormat = PlaybackPipeline.VideoFormatInfo(0x1b, "video/avc", 1280, 720)
        val initial =
            LiveProgramPublisher.Input(
                snapshot,
                key,
                com.maleicacid.tvinput.aribsi.AribRatingMapper.BroadcastProfile.UNRESOLVED,
                com.maleicacid.tvinput.aribsi.ServicePolicyEvaluator
                    .evaluateLive(full, key),
                mapOf(firstKey to ProgramVideoMetadataPolicy.Observation(first.startTimeMillis, firstFormat)),
                videoKeys = setOf(firstKey),
            )
        val resume = CountDownLatch(1)
        try {
            publisher.submit(initial.copy(video = emptyMap(), videoKeys = null))
            awaitLivePublication()
            check(provider.programRows.size == 2)
            if (coalesce) pauseProgramPublication(resume)
            publisher.submit(initial)
            if (!coalesce) awaitLivePublication()
            val correctedId = if (correction.replacesEvent) 104 else first.eventId
            val correctedKey = checkNotNull(ProviderDataBridge.buildProgramKey(key, correctedId))
            val corrected =
                first.copy(
                    eventId = correctedId,
                    stableIdentity = correctedKey,
                    startTimeMillis =
                        when (correction) {
                            ProgramCorrection.START_MOVED -> first.startTimeMillis + 1000
                            ProgramCorrection.ENDS_AT_OLD_START -> first.startTimeMillis - duration
                            else -> first.startTimeMillis
                        },
                    durationMillis = duration,
                    title = "訂正された番組",
                )
            val correctedEvents = listOfNotNull(corrected.takeUnless { correction == ProgramCorrection.VACANCY })
            val windows =
                if (correction.replacesEvent) {
                    listOf(
                        AribEpgUpdateWindow(
                            serviceKey = key,
                            windowStartMillis = first.startTimeMillis,
                            windowEndMillis = first.startTimeMillis + first.durationMillis,
                            validProgramStableIdentities = correctedEvents.map { checkNotNull(it.stableIdentity) },
                            deletionAuthoritative = true,
                        ),
                    )
                } else {
                    emptyList()
                }
            other.submit(
                initial.copy(
                    snapshot = snapshot.copy(events = correctedEvents, updateWindows = windows),
                    video = emptyMap(),
                    videoKeys = null,
                ),
            )
            if (!coalesce) awaitLivePublication()
            val secondObservation = ProgramVideoMetadataPolicy.Observation(second.startTimeMillis, secondFormat)
            publisher.submit(
                initial.copy(video = initial.video + (secondKey to secondObservation), videoKeys = setOf(secondKey)),
            )
            resume.countDown()
            awaitLivePublication()
            val rows = provider.programRows.values.associateBy { it.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID) }
            check(rows.keys == (correctedEvents.map { it.eventId } + 103).toSet())
            check(provider.programRows.size == rows.size)
            val widths = rows.mapValues { it.value.getAsInteger(TvContract.Programs.COLUMN_VIDEO_WIDTH) }
            check(widths.getValue(103) == 1280)
            correctedEvents.singleOrNull()?.let {
                val row = rows.getValue(correctedId)
                check(row.getAsLong(TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS) == it.startTimeMillis)
                val expectedEnd = it.startTimeMillis + it.durationMillis
                check(row.getAsLong(TvContract.Programs.COLUMN_END_TIME_UTC_MILLIS) == expectedEnd)
                check(row.getAsString(TvContract.Programs.COLUMN_TITLE) == it.title)
                val expectedWidth = if (correction == ProgramCorrection.END_ONLY) 1920 else null
                check(widths.getValue(correctedId) == expectedWidth)
            }
        } finally {
            resume.countDown()
            publisher.reset()
            other.reset()
        }
    }

    private fun verifyPublicationOrderAcrossSessions(videoOnly: Boolean) {
        val context = RuntimeEnvironment.getApplication()
        val provider = ChannelOnlyProvider("fifo").apply { recordIntervals = true }
        provider.attachInfo(context, ProviderInfo().apply { authority = TvContract.AUTHORITY })
        ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
        val a = LiveProgramPublisher(context, "fifo", AtomicBoolean(), AtomicBoolean())
        val b = LiveProgramPublisher(context, "fifo", AtomicBoolean(), AtomicBoolean())
        val full = snapshotForBothStations()
        val key = ServiceKey(4, 1, 2)
        val ownEvent = full.programs.events.single { it.serviceKey == key }
        val sample = if (videoOnly) full.programs.events.single { it.serviceKey != key } else ownEvent
        val initial =
            LiveProgramPublisher.Input(
                full.programs,
                key,
                AribRatingMapper.BroadcastProfile.UNRESOLVED,
                com.maleicacid.tvinput.aribsi.ServicePolicyEvaluator
                    .evaluateLive(full, key),
                emptyMap(),
            )

        fun version(minutes: Long): LiveProgramPublisher.Input {
            val event = sample.copy(durationMillis = minutes * 60_000L)
            return initial.copy(snapshot = full.programs.copy(events = listOf(event)))
        }

        val worker = ReflectionHelpers.getStaticField<ThreadPoolExecutor>(LiveProgramPublisher::class.java, "worker")
        val blocked = CountDownLatch(1)
        val resume = CountDownLatch(1)
        try {
            worker.execute {
                blocked.countDown()
                check(resume.await(10, TimeUnit.SECONDS))
            }
            check(blocked.await(5, TimeUnit.SECONDS))
            val first = version(1)
            val mixed = first.copy(snapshot = first.snapshot.copy(events = first.snapshot.events + ownEvent))
            a.submit(if (videoOnly) mixed else first)
            b.submit(version(2))
            if (videoOnly) {
                val ownIdentity = checkNotNull(ownEvent.stableIdentity)
                check(mixed.decision.registrationReady)
                val format = PlaybackPipeline.VideoFormatInfo(0x1b, "video/avc", 1920, 1080)
                val observation = ProgramVideoMetadataPolicy.Observation(ownEvent.startTimeMillis, format)
                a.submit(mixed.copy(videoKeys = setOf(ownIdentity), video = mapOf(ownIdentity to observation)))
            } else {
                a.submit(version(3))
            }
            check(worker.queue.size == 2)
            resume.countDown()
            awaitLivePublication()
            val written =
                provider.intervals.mapNotNull { (id, duration) -> if (id == sample.eventId) duration else null }
            val expected = if (videoOnly) listOf(60_000L, 120_000L) else listOf(120_000L, 180_000L)
            check(written == expected) { "公開順=$written" }
            if (videoOnly) check(provider.videoWidthsByEvent[ownEvent.eventId] == 1920)
        } finally {
            resume.countDown()
            a.reset()
            b.reset()
        }
    }

    @Test(timeout = 30_000)
    fun serialVersionsRetainDeletionWindow() =
        withDeletionPublication {
            submitVersion(2, 15, 20)
            awaitLivePublication()
            publishAndRepeatFinalVersion(listOf(60L, 60L, 20L, 20L))
        }

    @Test(timeout = 30_000)
    fun coalescedVersionRetainsUnpublishedDeletionWindow() =
        withDeletionPublication {
            pauseProgramPublication(resume)
            submitVersion(2, 15, 20)
            publishAndRepeatFinalVersion(listOf(60L, 60L, 20L, 20L))
        }

    @Test(timeout = 30_000)
    fun coalescedPartialVersionRetainsUnpublishedDeletionWindow() =
        withDeletionPublication {
            pauseProgramPublication(resume)
            submitVersion(2, 15, 20)
            submitVersion(3, 16, 20, following = null)
            publishAndRepeatFinalVersion(listOf(60L, 60L, -1L, 20L, 20L))
        }

    @Test(timeout = 30_000)
    fun coalescedEmptyVersionsRetainUnpublishedDeletionWindow() =
        withDeletionPublication {
            pauseProgramPublication(resume)
            submitVersion(2, 15, 20, empty = true)
            publishAndRepeatFinalVersion(listOf(60L, 60L, -1L, -1L), empty = true)
        }

    @Test(timeout = 30_000)
    fun publishedPartialVersionDoesNotDeleteBeforeCompleteVersion() =
        withDeletionPublication {
            pauseProgramPublication(resume)
            submitVersion(2, 15, 20)
            submitVersion(3, 16, 20, following = null)
            resume.countDown()
            awaitLivePublication()
            check(provider.saved != null)
            publishAndRepeatFinalVersion(listOf(60L, 60L, -1L, 20L, 20L))
        }

    @Test(timeout = 30_000)
    fun separateDeletionWindowsDoNotFillUnprovenGap() = verifySeparateDeletionWindows()

    @Test(timeout = 30_000)
    fun separateDeletionWindowsRetainNewestBoundedCoverage() =
        verifySeparateDeletionWindows(windowCount = ProgramPublishCoordinator.MAX_DIRTY_WINDOWS + 2)

    @Test(timeout = 30_000)
    fun projectedDeletionWindowsDoNotFillUnprovenGap() = verifySeparateDeletionWindows(projectVersions = true)

    @Test(timeout = 30_000)
    fun coalescedWriteFailureRetainsDeletionWindowForRetry() =
        withDeletionPublication {
            pauseProgramPublication(resume)
            submitVersion(2, 15, 20)
            failNextProgramBatch(provider)
            submitVersion(3, 16, 20)
            resume.countDown()
            awaitLivePublication()
            check(provider.saved != null)
            submitVersion(3, 16, 20)
            awaitLivePublication()
            checkBoundsResult(listOf(60L, 60L, 20L, 20L))
        }

    @Test(timeout = 30_000)
    fun committedDeletionWindowDoesNotDeleteNewProgramOnReplay() = verifyCommittedDeletionSkipped()

    @Test(timeout = 30_000)
    fun deferredSnapshotDoesNotDeleteNewProgramInCommittedWindow() = verifyCommittedDeletionSkipped(fullRead = true)

    @Test(timeout = 30_000)
    fun highLayerAdvancePreservesNewProgramInCommittedWindow() = verifyCommittedDeletionSkipped(advancePid = TsPid.EIT)

    @Test(timeout = 30_000)
    fun lowLayerAdvancePreservesNewProgramInCommittedWindow() = verifyCommittedDeletionSkipped(advancePid = TsPid.L_EIT)

    @Test(timeout = 30_000)
    fun inFlightDeletionUsesCommittedAndLatestWindows() =
        withDeletionPublication {
            val rangesBeforeB = beginInFlightDeletion()
            submitVersion(3, 16, 20, following = 106)
            completeInFlightDeletion(rangesBeforeB, listOf(60L, 20L))
        }

    @Test(timeout = 30_000)
    fun inFlightRepeatDoesNotRestoreCommittedWindow() =
        withDeletionPublication {
            val rangesBeforeB = beginInFlightDeletion()
            submitVersion(2, 15, 20)
            submitVersion(3, 16, 20, following = 106)
            completeInFlightDeletion(rangesBeforeB, listOf(60L, 20L))
        }

    @Test(timeout = 30_000)
    fun inFlightRepeatOnlyDoesNotRestoreCommittedWindow() =
        withDeletionPublication {
            val rangesBeforeB = beginInFlightDeletion()
            submitVersion(2, 15, 20)
            dirty.set(true)
            completeInFlightDeletion(rangesBeforeB, listOf(60L, 20L))
        }

    @Test(timeout = 30_000)
    fun inFlightUpsertFailureRetainsUnattemptedDeletionWindow() =
        withDeletionPublication {
            val rangesBeforeB = beginInFlightDeletion()
            submitVersion(2, 15, 20)
            failNextProgramBatch(provider)
            submitVersion(3, 16, 20, following = 106)
            completeInFlightDeletion(rangesBeforeB, listOf(60L, 20L))
        }

    @Test(timeout = 30_000)
    fun inFlightDeletionFailureRetriesBeforeLatestWindow() =
        withDeletionPublication {
            val rangesBeforeB = beginInFlightDeletion()
            submitVersion(2, 15, 20)
            val deleteAttempts = failFirstDeletion(provider)
            submitVersion(3, 16, 20, following = 106)
            completeInFlightDeletion(rangesBeforeB, listOf(60L, 60L, 20L))
            check(deleteAttempts.get() == 2)
        }

    @Test(timeout = 30_000)
    fun inFlightDeletionFailureRetriesOnRepeatOnly() =
        withDeletionPublication {
            val rangesBeforeB = beginInFlightDeletion()
            submitVersion(2, 15, 20)
            val deleteAttempts = failFirstDeletion(provider)
            dirty.set(true)
            completeInFlightDeletion(rangesBeforeB, listOf(60L, 60L))
            check(deleteAttempts.get() == 2)
        }

    @Test(timeout = 30_000)
    fun inFlightDeletionIncludesLatestWiderWindow() =
        withDeletionPublication {
            val rangesBeforeB = beginInFlightDeletion()
            submitVersion(2, 15, 20)
            submitVersion(3, 16, 80, following = 106)
            completeInFlightDeletion(rangesBeforeB, listOf(60L, 80L))
        }

    @Test(timeout = 30_000)
    fun inFlightDisjointRepeatRetriesCurrentAfterOldFailure() = verifyDisjointRepeat(failOld = true)

    @Test(timeout = 30_000)
    fun inFlightDisjointRepeatDoesNotReviveCommittedOldWindow() = verifyDisjointRepeat(failOld = false)

    @Test(timeout = 60_000)
    fun changingOtherLayerPreservesUncommittedContinuousPidCoverage() {
        for (pid in listOf(TsPid.EIT, TsPid.L_EIT)) {
            for (addLayer in listOf(false, true)) {
                for (alreadyWriting in listOf(false, true)) {
                    withRealLayerPublication(pid, addLayer) {
                        verifyTransition(alreadyWriting)
                    }
                }
            }
        }
    }

    @Test(timeout = 60_000)
    fun changingOtherLayerDoesNotReviveCommittedOrReacquiredPidCoverage() {
        for (pid in listOf(TsPid.EIT, TsPid.L_EIT)) {
            for (addLayer in listOf(false, true)) {
                withRealLayerPublication(pid, addLayer) {
                    verifyCommitted()
                }
            }
            withRealLayerPublication(pid, addLayer = true) {
                verifyReacquired()
            }
        }
    }

    private fun withRealLayerPublication(
        pid: TsPid,
        addLayer: Boolean,
        verify: RealLayerPublication.() -> Unit,
    ) {
        RealLayerPublication(pid, addLayer).use { fixture ->
            fixture.publishInitial()
            fixture.verify()
        }
    }

    private inner class RealLayerPublication(
        private val pid: TsPid,
        private val addLayer: Boolean,
    ) : AutoCloseable {
        private val context = RuntimeEnvironment.getApplication()
        private val key = ServiceKey(0x7fe0, 0x7fe0, 2)
        private val provider =
            ChannelOnlyProvider("layer-coverage").apply {
                trackProgramRows = true
                secondChannelKey = key
            }
        private val publisher = LiveProgramPublisher(context, "layer-coverage", AtomicBoolean(), AtomicBoolean())
        private val full = snapshotForBothStations()
        private val originalKey = ServiceKey(4, 1, 2)
        private val decision = ServicePolicyEvaluator.evaluateLive(full, originalKey)
        private val engine = AribSiEngine(context)
        private val resume = CountDownLatch(1)
        private val other = if (pid == TsPid.EIT) TsPid.L_EIT else TsPid.EIT
        private val flags = if (pid == TsPid.EIT) 4 else 1
        private lateinit var first: AribEvent
        private lateinit var submitted: ProgramPublishSnapshot

        init {
            provider.attachInfo(context, ProviderInfo().apply { authority = TvContract.AUTHORITY })
            ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
            engine.setDiscoveryProfile(SiDiscoveryProfile.ISDB_T)
            receive(TsPid.PAT, listOf(0, 0xb0, 13, 0x7f, 0xe0, 0xc1, 0, 0, 0, 2, 0xe1, 0))
            declare(0, if (addLayer) flags else 5)
            if (!addLayer) receivePf(other, 0, 0, 0)
        }

        private fun receive(
            source: TsPid,
            body: List<Int>,
        ) {
            val bytes = (body + listOf(0, 0, 0, 0)).map(Int::toByte).toByteArray()
            writeSectionCrc(bytes)
            check(engine.ingestSection(source, bytes).status == SiStatus.OK)
        }

        private fun declare(
            version: Int,
            layers: Int,
        ) {
            receive(
                TsPid.SDT_BAT,
                listOf(
                    0x42,
                    0xf0,
                    17,
                    0x7f,
                    0xe0,
                    0xc1 or (version shl 1),
                    0,
                    0,
                    0x7f,
                    0xe0,
                    0xff,
                    0,
                    2,
                    0xe1 or (layers shl 2),
                    0x80,
                    0,
                ),
            )
        }

        private fun receivePf(
            source: TsPid,
            version: Int,
            id: Int,
            hour: Int,
        ) {
            for (number in 0..1) {
                val event =
                    if (number == 0 && id != 0) {
                        listOf(0, id, 0xee, 0, hour, 0, 0, 0, 0x20, 0, 0x80, 0)
                    } else {
                        emptyList()
                    }
                receive(
                    source,
                    listOf(
                        0x4e,
                        0xf0,
                        15 + event.size,
                        0,
                        2,
                        0xc1 or (version shl 1),
                        number,
                        1,
                        0x7f,
                        0xe0,
                        0x7f,
                        0xe0,
                        1,
                        0x4e,
                    ) + event,
                )
            }
        }

        private fun snapshot(): ProgramPublishSnapshot = engine.takeProgramPublishSnapshot()

        private fun submit(snapshot: ProgramPublishSnapshot) {
            check(snapshot.authoritativeProgramKeysByService.containsKey(key))
            publisher.submit(
                LiveProgramPublisher.Input(
                    snapshot.copy(
                        semanticFactsByServiceKey =
                            mapOf(key to full.semanticFactsByServiceKey.getValue(originalKey).copy(serviceKey = key)),
                    ),
                    key,
                    AribRatingMapper.BroadcastProfile.UNRESOLVED,
                    decision,
                    emptyMap(),
                ),
            )
        }

        private fun ids() =
            provider.programRows.values
                .map { it.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID) }
                .toSet()

        fun publishInitial() {
            receivePf(pid, 0, 10, 0x10)
            val initial = snapshot()
            first = initial.events.single()
            submit(initial)
            awaitLivePublication()
            check(ids() == setOf(10))
            receivePf(pid, 1, 12, 0x12)
            submitted = snapshot()
            check(submitted.updateWindows.size == 2)
        }

        private fun changeOtherLayer(): ProgramPublishSnapshot {
            declare(1, if (addLayer) 5 else flags)
            if (addLayer) receivePf(other, 0, 0, 0)
            val latest = snapshot()
            val before = submitted.eitInstances.single { it.pid == pid }
            val after = latest.eitInstances.single { it.pid == pid }
            check(before.acquisitionSequence == after.acquisitionSequence)
            check(before.versionSequence == after.versionSequence)
            check(latest.eitInstances.any { it.pid == other } == addLayer)
            return latest
        }

        fun verifyTransition(alreadyWriting: Boolean) {
            if (alreadyWriting) {
                val entered = CountDownLatch(1)
                provider.beforeProgramQuery = {
                    entered.countDown()
                    check(resume.await(10, TimeUnit.SECONDS))
                }
                submit(submitted)
                check(entered.await(5, TimeUnit.SECONDS))
                failNextProgramBatch(provider)
            } else {
                pauseProgramPublication(resume)
                submit(submitted)
            }
            submit(changeOtherLayer())
            resume.countDown()
            awaitLivePublication()
            check(ids() == setOf(12)) {
                "same acquisition retained old rows=${ids()} add=$addLayer pid=$pid writer=$alreadyWriting"
            }
        }

        fun verifyCommitted() {
            submit(submitted)
            awaitLivePublication()
            check(ids() == setOf(12))
            val inserted = first.copy(eventId = 20, source = first.source.copy(tableId = 0x50))
            seedScheduleRating(provider, inserted, 1202L)
            submit(changeOtherLayer())
            awaitLivePublication()
            check(ids() == setOf(12, 20))
        }

        fun verifyReacquired() {
            pauseProgramPublication(resume)
            submit(submitted)
            declare(1, if (pid == TsPid.EIT) 1 else 4)
            receivePf(other, 0, 0, 0)
            submit(snapshot())
            declare(2, 5)
            receivePf(pid, 1, 12, 0x12)
            val reacquired = snapshot()
            check(
                submitted.eitInstances.single { it.pid == pid }.acquisitionSequence !=
                    reacquired.eitInstances.single { it.pid == pid }.acquisitionSequence,
            )
            submit(reacquired)
            resume.countDown()
            awaitLivePublication()
            check(ids() == setOf(10, 12))
        }

        override fun close() {
            resume.countDown()
            publisher.reset()
            engine.close()
        }
    }

    @Suppress("LongMethod")
    @Test(timeout = 30_000)
    fun wrappedActualPfVersionDeletesPriorObservedIntervalOnlyOnce() {
        val context = RuntimeEnvironment.getApplication()
        val inputId = "wrapped-deletion"
        val provider = ChannelOnlyProvider(inputId).apply { trackProgramRows = true }
        provider.attachInfo(context, ProviderInfo().apply { authority = TvContract.AUTHORITY })
        ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
        val publisher = LiveProgramPublisher(context, inputId, AtomicBoolean(), AtomicBoolean())
        val full = snapshotForBothStations()
        val key = ServiceKey(4, 1, 2)
        val decision = ServicePolicyEvaluator.evaluateLive(full, key)
        try {
            AribSiEngine(context).use { engine ->
                engine.setDiscoveryProfile(SiDiscoveryProfile.BS)

                fun ingest(
                    version: Int,
                    eventId: Int,
                    hour: Int,
                ) {
                    val bytes =
                        intArrayOf(
                            0x4e,
                            0xf0,
                            27,
                            0,
                            2,
                            0xc1 or (version shl 1),
                            0,
                            0,
                            0,
                            1,
                            0,
                            4,
                            0,
                            0x4e,
                            0,
                            eventId,
                            0xee,
                            0,
                            hour,
                            0,
                            0,
                            0,
                            0x20,
                            0,
                            0x80,
                            0,
                            0,
                            0,
                            0,
                            0,
                        ).map(Int::toByte).toByteArray()
                    writeSectionCrc(bytes)
                    check(engine.ingestSection(TsPid.EIT, bytes).status == SiStatus.OK)
                }

                fun submit(snapshot: ProgramPublishSnapshot) {
                    publisher.submit(
                        LiveProgramPublisher.Input(
                            snapshot.copy(semanticFactsByServiceKey = full.semanticFactsByServiceKey),
                            key,
                            AribRatingMapper.BroadcastProfile.BS_CS,
                            decision,
                            emptyMap(),
                        ),
                    )
                    awaitLivePublication()
                }

                fun ids() =
                    provider.programRows.values
                        .map { it.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID) }
                        .toSet()

                ingest(0, 17, 0x10)
                val first = engine.takeProgramPublishSnapshot()
                val firstEvent = first.events.single()
                submit(first)
                check(ids() == setOf(17))
                for (version in 1..31) ingest(version, 18, 0x12)
                ingest(0, 18, 0x12)
                val wrapped = engine.takeProgramPublishSnapshot()
                val firstInstance = first.eitInstances.single()
                val wrappedInstance = wrapped.eitInstances.single()
                check(firstInstance.acquisitionSequence == wrappedInstance.acquisitionSequence)
                check(firstInstance.version == wrappedInstance.version)
                check(firstInstance.versionSequence < wrappedInstance.versionSequence)
                check(
                    wrapped.updateWindows.any {
                        it.windowStartMillis == firstEvent.startTimeMillis &&
                            it.currentVersionBoundsByPid == emptyMap<TsPid, List<Pair<Long, Long>>>()
                    },
                )
                submit(wrapped)
                check(ids() == setOf(18))
                seedScheduleRating(provider, firstEvent.copy(eventId = 20), 1202L)
                ingest(0, 18, 0x12)
                val repeat = engine.takeProgramPublishSnapshot()
                check(repeat.eitInstances == wrapped.eitInstances)
                submit(repeat)
                check(ids() == setOf(18, 20))
                ingest(1, 19, 0x11)
                submit(engine.takeProgramPublishSnapshot())
                check(ids() == setOf(19, 20))
            }
        } finally {
            publisher.reset()
        }
    }

    // 同版再提出の旧・現版区間と各Provider行を一続きで比較する。
    @Suppress("LongMethod")
    private fun verifyDisjointRepeat(failOld: Boolean) {
        val context = RuntimeEnvironment.getApplication()
        val provider = ChannelOnlyProvider("disjoint-repeat").apply { trackProgramRows = true }
        provider.attachInfo(context, ProviderInfo().apply { authority = TvContract.AUTHORITY })
        ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
        val publisher = LiveProgramPublisher(context, "disjoint-repeat", AtomicBoolean(), AtomicBoolean())
        val full = snapshotForBothStations()
        val key = ServiceKey(4, 1, 2)
        val sample = full.programs.events.single { it.serviceKey == key }
        val source = AribProgramSource(tableId = 0x4e, version = 2, lastSectionNumber = 1)
        val start = 1_700_000_000_000L
        val currentEvent = windowEvent(sample, source, 106, start, 120 until 140)
        val valid = listOf(checkNotNull(currentEvent.stableIdentity))
        val old = start to start + 20 * 60_000L
        val current = start + 120 * 60_000L to start + 140 * 60_000L
        val windows =
            listOf(
                AribEpgUpdateWindow(
                    serviceKey = key,
                    windowStartMillis = old.first,
                    windowEndMillis = old.second,
                    validProgramStableIdentities = valid,
                    deletionAuthoritative = true,
                    currentVersionBoundsByPid = emptyMap(),
                    previousVersionBoundsByPid = mapOf(TsPid.EIT to listOf(old)),
                ),
                AribEpgUpdateWindow(
                    serviceKey = key,
                    windowStartMillis = current.first,
                    windowEndMillis = current.second,
                    validProgramStableIdentities = valid,
                    deletionAuthoritative = true,
                ),
            )
        val instance =
            com.maleicacid.tvinput.aribsi.EitInstanceState(
                key,
                0x4e,
                2,
                true,
                1,
                listOf(0, 1),
                emptyList(),
                listOf(0, 1),
                true,
                false,
            )
        val snapshot =
            full.programs.copy(
                events = listOf(currentEvent),
                updateWindows = windows,
                eitInstances = listOf(instance),
                authoritativeProgramKeysByService = mapOf(key to valid.toSet()),
            )
        val input =
            LiveProgramPublisher.Input(
                snapshot,
                key,
                AribRatingMapper.BroadcastProfile.UNRESOLVED,
                com.maleicacid.tvinput.aribsi.ServicePolicyEvaluator
                    .evaluateLive(full, key),
                emptyMap(),
            )
        seedScheduleRating(provider, windowEvent(sample, source, 103, start, 0 until 20), 1101L)
        seedScheduleRating(provider, windowEvent(sample, source, 104, start, 60 until 80), 1102L)
        seedScheduleRating(provider, windowEvent(sample, source, 105, start, 120 until 140), 1103L)
        val entered = CountDownLatch(1)
        val resume = CountDownLatch(1)
        val attempts = AtomicInteger()
        provider.beforeDelete = {
            when (attempts.incrementAndGet()) {
                1 -> {
                    entered.countDown()
                    check(resume.await(10, TimeUnit.SECONDS))
                    if (failOld) error("旧区間の削除失敗")
                }

                2 -> {
                    // 照会済みの現在区間に別セッションが書いた別IDの行を再提出時に削除する。
                    seedScheduleRating(provider, windowEvent(sample, source, 107, start, 120 until 140), 1201L)
                    if (!failOld) {
                        seedScheduleRating(provider, windowEvent(sample, source, 108, start, 0 until 20), 1202L)
                    }
                }
            }
        }
        try {
            publisher.submit(input)
            check(entered.await(5, TimeUnit.SECONDS))
            publisher.submit(input)
            resume.countDown()
            awaitLivePublication()
            check(provider.ranges.take(2) == listOf(20L, 140L))
            val expectedRetry = if (failOld) listOf(20L, 140L) else listOf(140L)
            check(provider.ranges.drop(2).sorted() == expectedRetry)
            check(1101L !in provider.programRows && 1103L !in provider.programRows && 1201L !in provider.programRows)
            check(1102L in provider.programRows)
            check(provider.programRows.values.any { it.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID) == 106 })
            check((1202L in provider.programRows) == !failOld)
            check(ReflectionHelpers.getField<Set<*>>(publisher, "deletionCoverage").isEmpty())
        } finally {
            resume.countDown()
            publisher.reset()
        }
    }

    // 保留・公開と削除後の同じProvider行を一続きで確認する。
    @Suppress("LongMethod")
    private fun verifySeparateDeletionWindows(
        windowCount: Int = 2,
        projectVersions: Boolean = false,
    ) {
        val context = RuntimeEnvironment.getApplication()
        val provider = ChannelOnlyProvider("disjoint").apply { retainOldProgram = true }
        provider.attachInfo(context, ProviderInfo().apply { authority = TvContract.AUTHORITY })
        ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
        val publisher = LiveProgramPublisher(context, "disjoint", AtomicBoolean(), AtomicBoolean())
        val full = snapshotForBothStations()
        val key = ServiceKey(4, 1, 2)
        val start = 1_700_000_000_000L
        val scheduled =
            full.programs.events.single { it.serviceKey == key }.copy(
                eventId = 103,
                stableIdentity = ProviderDataBridge.buildProgramKey(key, 103),
                startTimeMillis = start + 75 * 60_000L,
                durationMillis = 15 * 60_000L,
            )
        val input =
            LiveProgramPublisher.Input(
                full.programs.copy(events = listOf(scheduled)),
                key,
                AribRatingMapper.BroadcastProfile.UNRESOLVED,
                com.maleicacid.tvinput.aribsi.ServicePolicyEvaluator
                    .evaluateLive(full, key),
                emptyMap(),
            )
        val policy =
            com.maleicacid.tvinput.aribsi
                .EpgPublicationPolicy()
        val facts = mapOf(key to full.semanticFactsByServiceKey.getValue(key).copy(eitLayerFlags = 4))
        val startPublish = CountDownLatch(1)
        val workerPaused = CountDownLatch(1)
        val worker = ReflectionHelpers.getStaticField<ExecutorService>(LiveProgramPublisher::class.java, "worker")
        try {
            publisher.submit(input)
            awaitLivePublication()
            check(provider.saved != null)
            worker.execute {
                workerPaused.countDown()
                check(startPublish.await(10, TimeUnit.SECONDS))
            }
            check(workerPaused.await(5, TimeUnit.SECONDS))
            val limit = ProgramPublishCoordinator.MAX_DIRTY_WINDOWS
            for (index in 0 until windowCount) {
                val version = index % 32
                val range = index * 120 to index * 120 + 60
                val (first, last) = range
                val instance =
                    com.maleicacid.tvinput.aribsi.EitInstanceState(
                        key,
                        0x4e,
                        version,
                        true,
                        1,
                        listOf(0, 1),
                        emptyList(),
                        listOf(0, 1),
                        true,
                        false,
                    )
                val window =
                    AribEpgUpdateWindow(
                        serviceKey = key,
                        windowStartMillis = start + first * 60_000L,
                        windowEndMillis = start + last * 60_000L,
                        validProgramStableIdentities = emptyList(),
                        deletionAuthoritative = true,
                    )
                val publication =
                    if (projectVersions) {
                        val source = AribProgramSource(tableId = 0x4e, version = version, lastSectionNumber = 1)
                        val event = windowEvent(scheduled, source, 200 + index, start, first until last)
                        policy.project(SiDiscoveryProfile.ISDB_T, listOf(event), listOf(instance), facts)
                    } else {
                        null
                    }
                publisher.submit(
                    input.copy(
                        snapshot =
                            input.snapshot.copy(
                                events = publication?.events.orEmpty(),
                                updateWindows = publication?.windows ?: listOf(window),
                                eitInstances = listOf(instance),
                                authoritativeProgramKeysByService =
                                    publication?.authoritativeProgramKeysByService ?: mapOf(key to emptySet()),
                            ),
                    ),
                )
            }
            val coverage = ReflectionHelpers.getField<Set<*>>(publisher, "deletionCoverage")
            check(coverage.size == minOf(limit, windowCount))
            startPublish.countDown()
            awaitLivePublication()
            val ranges = (maxOf(0, windowCount - limit) until windowCount).map { it * 120L + 60L }
            check(provider.ranges == ranges)
            check(provider.saved != null)
        } finally {
            startPublish.countDown()
            publisher.reset()
        }
    }

    private fun failNextProgramBatch(provider: ChannelOnlyProvider) {
        val fail = AtomicBoolean(true)
        provider.beforeBatch = {
            if (fail.compareAndSet(true, false)) throw android.content.OperationApplicationException("一時的な保存失敗")
        }
    }

    private fun failFirstDeletion(provider: ChannelOnlyProvider): AtomicInteger {
        val attempts = AtomicInteger()
        provider.beforeDelete = {
            // Bの失敗では旧行を残し、再提出時にも同じ行が存在することを確認する。
            check(provider.saved != null)
            if (attempts.incrementAndGet() == 1) error("一時的な旧番組削除失敗")
        }
        return attempts
    }

    private fun verifyCommittedDeletionSkipped(
        advancePid: TsPid? = null,
        fullRead: Boolean = false,
    ) = withDeletionPublication(advancePid, fullRead) {
        submitVersion(2, 15, 20)
        awaitLivePublication()
        check(provider.saved == null)
        // 別セッションが、既に削除を終えたAだけの区間に新しい番組を保存する。
        publishOtherProgramAfterShortening()
        check(provider.saved?.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID) == 105)
        for (providerChanged in listOf(true, false, true)) {
            dirty.set(providerChanged)
            submitVersion(2, 15, 20)
            awaitLivePublication()
            check(provider.saved?.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID) == 105)
            check(provider.ranges.last() == 20L)
            check(ReflectionHelpers.getField<Set<*>>(publisher, "deletionCoverage").isEmpty())
        }
        // H/Lの片方だけの改版でも、変更されていない送出元の過去区間を復活させない。
        val layerChanged = advancePid != null
        dirty.set(!layerChanged)
        submitVersion(3, if (layerChanged) 15 else 16, 20)
        awaitLivePublication()
        check(provider.saved?.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID) == 105)
        check(provider.ranges.last() == 20L)
    }

    private fun publishOtherProgramAfterShortening() {
        val context = RuntimeEnvironment.getApplication()
        val publisher = LiveProgramPublisher(context, "window", AtomicBoolean(), AtomicBoolean())
        val full = snapshotForBothStations()
        val key = ServiceKey(4, 1, 2)
        val sample = full.programs.events.single { it.serviceKey == key }
        val event = windowEvent(sample, sample.source.copy(tableId = 0x50), 105, 1_700_000_000_000L, 30 until 60)
        try {
            publisher.submit(
                LiveProgramPublisher.Input(
                    full.programs.copy(events = listOf(event), updateWindows = emptyList()),
                    key,
                    AribRatingMapper.BroadcastProfile.UNRESOLVED,
                    com.maleicacid.tvinput.aribsi.ServicePolicyEvaluator
                        .evaluateLive(full, key),
                    emptyMap(),
                ),
            )
            awaitLivePublication()
        } finally {
            publisher.reset()
        }
    }

    private fun withDeletionPublication(
        advancePid: TsPid? = null,
        fullRead: Boolean = false,
        verify: DeletionPublication.() -> Unit,
    ) {
        val fixture = DeletionPublication(advancePid, fullRead)
        try {
            fixture.submitVersion(1, 30, 60)
            awaitLivePublication()
            check(fixture.provider.saved != null) {
                "Aの次番組の保存失敗 rows=${fixture.provider.writtenChannelIds} ranges=${fixture.provider.ranges}"
            }
            fixture.verify()
        } finally {
            fixture.resume.countDown()
            fixture.publisher.reset()
        }
    }

    // 同じ初期保存行から、異なる公開順序と失敗境界を検査するための共通fixture。
    private inner class DeletionPublication(
        private val advancePid: TsPid?,
        private val fullRead: Boolean,
    ) {
        private val context = RuntimeEnvironment.getApplication()
        val provider = ChannelOnlyProvider("window").apply { retainOldProgram = true }

        init {
            provider.attachInfo(context, ProviderInfo().apply { authority = TvContract.AUTHORITY })
            ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
        }

        val dirty = AtomicBoolean()
        val publisher = LiveProgramPublisher(context, "window", AtomicBoolean(), dirty)
        val resume = CountDownLatch(1)
        private val policy =
            com.maleicacid.tvinput.aribsi
                .EpgPublicationPolicy()
        private val full = snapshotForBothStations()
        private val key = ServiceKey(4, 1, 2)
        private val layerFlags = if (advancePid == null) 4 else 5
        private val facts =
            mapOf(
                key to
                    full.semanticFactsByServiceKey.getValue(key).copy(
                        eitLayerFlags = layerFlags,
                        eitPresentFollowing = true,
                    ),
            )
        private val start = 1_700_000_000_000L
        private val ends = mutableListOf<Long>()
        private val sample = full.programs.events.single { it.serviceKey == key }

        fun receivedVersion(
            v: Int,
            split: Int,
            end: Int,
            empty: Boolean,
            following: Int?,
        ): Pair<List<AribEvent>, List<com.maleicacid.tvinput.aribsi.EitInstanceState>> {
            val complete = following != null
            val highVersion = if (v == 3 && advancePid == TsPid.L_EIT) 2 else v
            val source = AribProgramSource(tableId = 0x4e, version = highVersion, lastSectionNumber = 1)
            val events =
                if (empty) {
                    emptyList()
                } else {
                    buildList {
                        add(windowEvent(sample, source, 102, start, 0 until split))
                        following?.let {
                            add(windowEvent(sample, source.copy(sectionNumber = 1), it, start, split until end))
                        }
                    }
                }
            val instances =
                listOf(
                    com.maleicacid.tvinput.aribsi.EitInstanceState(
                        key,
                        0x4e,
                        highVersion,
                        true,
                        1,
                        if (complete) listOf(0, 1) else listOf(0),
                        if (complete) emptyList() else listOf(1),
                        if (complete) listOf(0, 1) else listOf(0),
                        complete,
                        false,
                    ),
                )
            return events to instances
        }

        fun submitVersion(
            v: Int,
            split: Int,
            end: Int,
            empty: Boolean = false,
            following: Int? = if (v == 1) 103 else 104,
        ) {
            val (events, instances) = receivedVersion(v, split, end, empty, following)
            val (received, tables) = withLowLayer(events, instances, v, advancePid)
            val data = policy.project(SiDiscoveryProfile.ISDB_T, received, tables, facts)
            ends += data.windows.singleOrNull()?.let { (it.windowEndMillis - start) / 60_000 } ?: -1L
            val snap =
                full.programs.copy(
                    ingestSequence = v.toLong(),
                    events = data.events,
                    updateWindows = data.windows,
                    semanticFactsByServiceKey = facts,
                    eitInstances = tables,
                    authoritativeProgramKeysByService = data.authoritativeProgramKeysByService,
                )
            publisher.submit(
                LiveProgramPublisher.Input(
                    snap,
                    key,
                    com.maleicacid.tvinput.aribsi.AribRatingMapper.BroadcastProfile.UNRESOLVED,
                    com.maleicacid.tvinput.aribsi.ServicePolicyEvaluator
                        .evaluateLive(full, key),
                    emptyMap(),
                    readSnapshot = { full.copy(programs = snap) }.takeIf { fullRead },
                ),
            )
        }

        fun publishAndRepeatFinalVersion(
            expectedEnds: List<Long>,
            empty: Boolean = false,
        ) {
            submitVersion(3, 16, 20, empty = empty)
            resume.countDown()
            awaitLivePublication()
            submitVersion(3, 16, 20, empty = empty)
            awaitLivePublication()
            checkBoundsResult(expectedEnds)
        }

        fun checkBoundsResult(expectedEnds: List<Long>) {
            check(ends == expectedEnds) { "ends=$ends expected=$expectedEnds" }
            check(provider.saved == null) { "版Aの次番組 103 が残る" }
        }

        fun beginInFlightDeletion(): Int {
            val entered = CountDownLatch(1)
            provider.beforeProgramQuery = {
                entered.countDown()
                check(resume.await(10, TimeUnit.SECONDS))
            }
            val rangesBeforeB = provider.ranges.size
            submitVersion(2, 15, 20)
            check(entered.await(5, TimeUnit.SECONDS))
            return rangesBeforeB
        }

        fun completeInFlightDeletion(
            rangesBeforeB: Int,
            expected: List<Long>,
        ) {
            resume.countDown()
            awaitLivePublication()
            check(provider.saved == null) { "版Aの次番組103が残る" }
            val actual = provider.ranges.drop(rangesBeforeB)
            check(actual == expected) { "削除照会範囲=$actual expected=$expected" }
        }
    }

    private fun withLowLayer(
        events: List<AribEvent>,
        tables: List<com.maleicacid.tvinput.aribsi.EitInstanceState>,
        version: Int,
        advancePid: TsPid?,
    ): Pair<List<AribEvent>, List<com.maleicacid.tvinput.aribsi.EitInstanceState>> {
        if (advancePid == null) return events to tables
        val lowVersion = if (version == 3 && advancePid == TsPid.EIT) 2 else version
        val lowEvents = events.map { it.copy(source = it.source.copy(pid = TsPid.L_EIT, version = lowVersion)) }
        val lowTables = tables.map { it.copy(pid = TsPid.L_EIT, version = lowVersion) }
        return (events + lowEvents) to (tables + lowTables)
    }

    private fun windowEvent(
        sample: AribEvent,
        source: AribProgramSource,
        id: Int,
        start: Long,
        minutes: IntRange,
    ): AribEvent =
        sample.copy(
            eventId = id,
            stableIdentity = ProviderDataBridge.buildProgramKey(sample.serviceKey, id),
            startTimeMillis = start + minutes.first * 60_000L,
            durationMillis = (minutes.last + 1 - minutes.first) * 60_000L,
            title = "番組$id",
            source = source,
        )

    private fun pauseProgramPublication(resume: CountDownLatch) {
        val worker = ReflectionHelpers.getStaticField<ExecutorService>(LiveProgramPublisher::class.java, "worker")
        val blocked = CountDownLatch(1)
        worker.execute {
            blocked.countDown()
            check(resume.await(10, TimeUnit.SECONDS))
        }
        check(blocked.await(5, TimeUnit.SECONDS))
    }

    @Test(timeout = 30_000)
    fun blockedOwnerDoesNotDelayReleaseOrNeedAnotherRequest() {
        val context = RuntimeEnvironment.getApplication()
        val session = MaleicacidLiveSession(context, context, "terminal", "terminal")
        val executor = ReflectionHelpers.getField<LifecycleSerialExecutor>(session, "sessionExecutor")
        val entered = CountDownLatch(1)
        val resume = CountDownLatch(1)
        executor.executeControl {
            entered.countDown()
            check(resume.await(15, TimeUnit.SECONDS))
        }
        try {
            check(entered.await(5, TimeUnit.SECONDS))
            val type = android.media.tv.TvTrackInfo.TYPE_AUDIO
            check(!session.onSelectTrack(type, "first"))
            val returned = CountDownLatch(1)
            val caller =
                java.util.concurrent.FutureTask {
                    check(!session.onSelectTrack(type, "second"))
                    check(!session.onSetSurface(null))
                    repeat(2) { session.onRelease() }
                    returned.countDown()
                }
            Thread(caller).start()
            check(returned.await(1, TimeUnit.SECONDS))
            caller.get(1, TimeUnit.SECONDS)
            check(!session.onTune(TvContract.buildChannelUri(1L)))
            check(!executor.isShutdown)
        } finally {
            resume.countDown()
        }
        check(executor.awaitTermination(5, TimeUnit.SECONDS))
        val cleanup = ReflectionHelpers.getField<ResourceCleanup>(session, "releaseCleanup")
        cleanup.requireComplete()
    }

    @Test(timeout = 30_000)
    fun overlappingReleaseRetrySurvivesFirstFailure() {
        verifyOverlappingReleaseRetry(tifRelease = false)
        verifyOverlappingReleaseRetry(tifRelease = true)
    }

    private fun verifyOverlappingReleaseRetry(tifRelease: Boolean) {
        val context = RuntimeEnvironment.getApplication()
        val entered = CountDownLatch(1)
        val resume = CountDownLatch(1)
        val attempts = AtomicInteger()
        val wrapper =
            object : android.content.ContextWrapper(context) {
                override fun getApplicationContext(): android.content.Context = this

                override fun unregisterReceiver(receiver: android.content.BroadcastReceiver) {
                    if (attempts.incrementAndGet() == 1) {
                        entered.countDown()
                        check(resume.await(8, TimeUnit.SECONDS))
                        error("一度だけ登録解除に失敗")
                    }
                    super.unregisterReceiver(receiver)
                }
            }
        val session = MaleicacidLiveSession(wrapper, context, "probe", "probe")
        val owner = ReflectionHelpers.getField<LifecycleSerialExecutor>(session, "sessionExecutor")
        try {
            val first = Thread { session.onRelease() }
            first.start()
            check(entered.await(5, TimeUnit.SECONDS))
            if (tifRelease) session.onRelease() else session.retryReleaseIfPending()
            resume.countDown()
            first.join()
            val terminated = owner.awaitTermination(2, TimeUnit.SECONDS)
            check(terminated && attempts.get() == 2) {
                "解放中に届いた再試行が消失 attempts=${attempts.get()} terminated=$terminated"
            }
        } finally {
            resume.countDown()
            session.releaseAndAwait()
        }
    }

    @Test(timeout = 30_000)
    fun stalledSurfaceReattachKeepsLatestValidSurface() {
        for (replace in listOf(false, true)) {
            verifyStalledSurfaceReattach(replace, surfaceTimesOutFirst = false)
            verifyStalledSurfaceReattach(replace, surfaceTimesOutFirst = true)
        }
        verifyStartedSurfaceRequestTimesOut()
    }

    private fun verifyStartedSurfaceRequestTimesOut() {
        val context = RuntimeEnvironment.getApplication()
        val session = MaleicacidLiveSession(context, context, "probe", "probe")
        val controller = ReflectionHelpers.getField<TunerController>(session, "tunerController")
        val pipeline = ReflectionHelpers.getField<PlaybackPipeline>(controller, "playbackPipeline")
        val playback = ReflectionHelpers.getField<LifecycleSerialExecutor>(pipeline, "executor")
        val owner = ReflectionHelpers.getField<LifecycleSerialExecutor>(session, "sessionExecutor")
        val entered = CountDownLatch(1)
        val resume = CountDownLatch(1)
        val texture = android.graphics.SurfaceTexture(0)
        val surface = android.view.Surface(texture)
        try {
            check(surface.isValid && session.onSetSurface(surface))
            playback.executeControl {
                entered.countDown()
                check(resume.await(8, TimeUnit.SECONDS))
            }
            check(entered.await(5, TimeUnit.SECONDS))
            check(!session.onSetSurface(null))
            check(ReflectionHelpers.getField<android.view.Surface?>(session, "surface") == null)
            check(ReflectionHelpers.getField<AtomicBoolean>(session, "releaseOnce").get())
            resume.countDown()
            check(owner.awaitTermination(5, TimeUnit.SECONDS))
        } finally {
            resume.countDown()
            session.releaseAndAwait()
            surface.release()
            texture.release()
        }
    }

    private fun verifyStalledSurfaceReattach(
        replace: Boolean,
        surfaceTimesOutFirst: Boolean,
    ) {
        val context = RuntimeEnvironment.getApplication()
        val session = MaleicacidLiveSession(context, context, "probe", "probe")
        val owner = ReflectionHelpers.getField<LifecycleSerialExecutor>(session, "sessionExecutor")
        val entered = CountDownLatch(1)
        val resume = CountDownLatch(1)
        val texture = android.graphics.SurfaceTexture(0)
        val newSurface = android.view.Surface(texture)
        val previousSurface = android.view.Surface(texture)
        try {
            check(newSurface.isValid && previousSurface.isValid) { "試験用Surfaceが無効" }
            check(session.onSetSurface(previousSurface))
            owner.executeControl {
                entered.countDown()
                check(resume.await(8, TimeUnit.SECONDS))
            }
            check(entered.await(5, TimeUnit.SECONDS))
            if (!surfaceTimesOutFirst) check(!session.onSelectTrack(android.media.tv.TvTrackInfo.TYPE_AUDIO, "first"))
            check(!session.onSetSurface(null))
            val invalidSurface = android.view.Surface(texture)
            check(!session.onSetSurface(invalidSurface))
            invalidSurface.release()
            if (replace) check(!session.onSetSurface(newSurface))
            resume.countDown()
            owner.callControl(5_000L) {
                val current = ReflectionHelpers.getField<android.view.Surface?>(session, "surface")
                check(
                    current === (if (replace) newSurface else null),
                ) { "Surface再適用失敗 surfaceTimesOutFirst=$surfaceTimesOutFirst replace=$replace current=$current" }
            }
            check(session.onSetSurface(newSurface))
        } finally {
            resume.countDown()
            session.releaseAndAwait()
            previousSurface.release()
            newSurface.release()
            texture.release()
        }
    }

    @Test(timeout = 60_000)
    fun initialSectionDenialRollsBackAndOnlyCurrentTuneRetriesOnce() {
        for (action in AfterDenial.entries) verifyInitialDenial(action)
        for (returned in listOf(false, true)) verifyReleaseWhileRetryWaitsForAdmission(returned)
    }

    @Test(timeout = 60_000)
    fun dynamicPmtDenialWithoutReturningLiveTunerDoesNotRetry() {
        DynamicDenialFixture().use { fixture ->
            fixture.tune()
            fixture.denyWhileOldTunerHeld()
            fixture.ingestClearPmtFacts()
            fixture.drainRefresh()
            check(fixture.retryWait(expectedDenials = 1) == null)
            check(TsPid(0x101) in ReflectionHelpers.getField<Set<TsPid>>(fixture.controller, "failedDynamicPmtPids"))
            fixture.releaseOldTuner()
            fixture.owner.callControl(5_000L) { check(fixture.sdk.requested.size == 1) }
        }
    }

    @Test(timeout = 60_000)
    fun dynamicPmtDenialRetriesAfterReturningLiveTuner() {
        DynamicDenialFixture().use { fixture ->
            fixture.tune()
            val wait = startReturningPmtDenial(fixture)
            fixture.awaitRetry(wait)
        }
    }

    @Test(timeout = 60_000)
    fun dynamicPmtDenialAfterRetryTerminatesWithoutThirdTune() {
        DynamicDenialFixture().use { fixture ->
            fixture.tune()
            val wait = startReturningPmtDenial(fixture)
            fixture.awaitRetry(wait)
            val unknown = countUnknownNotifications(fixture.session)
            val before = fixture.denials.get()
            val pmtPid = TsPid(0x101)
            fixture.owner.callControl(5_000L) {
                check(pmtPid in ReflectionHelpers.getField<Set<TsPid>>(fixture.session, "retryPendingPids"))
            }
            fixture.sdk.sectionFilterCapacityReached = {
                fixture.denials.incrementAndGet()
                true
            }
            val retryStartedAt = System.nanoTime()
            // 再選局でSIは初期化済み。PATだけでなくONIDを解決するSDT actualも再受信する。
            fixture.ingestClearPmtFacts()
            check(fixture.owner.awaitTermination(5, TimeUnit.SECONDS))
            shadowOf(Looper.getMainLooper()).idle()
            check(unknown.get() == 1)
            check(fixture.denials.get() > before && fixture.sdk.requested.size == 2)
            val rejectedAgain =
                ShadowLog.getLogsForTag(LogTags.TIS).mapNotNull {
                    it.throwable as? TunerController.SectionOpenDenied
                }
            check(rejectedAgain.any { it.pid == pmtPid && it.attemptStartedAtNanos - retryStartedAt >= 0 })
            fixture.assertFiltersClosed()
            check(fixture.sdk.fullClosed == 1)
        }
    }

    private fun startReturningPmtDenial(fixture: DynamicDenialFixture): CompletableFuture<*> {
        fixture.old.onRelease()
        fixture.denyWhileOldTunerHeld()
        fixture.ingestClearPmtFacts()
        fixture.drainRefresh()
        val wait = checkNotNull(fixture.retryWait(expectedDenials = 1))
        fixture.assertFiltersClosed()
        return wait
    }

    @Test(timeout = 60_000)
    @Config(shadows = [FailureMediaCas::class, FailureCasSession::class])
    fun dynamicEcmDenialRollsBackCasBeforeRetry() {
        withCasDenialFixture { fixture ->
            fixture.tune()
            fixture.ingestEncryptedPmtFacts()
            prepareCasDenial(fixture, CAS_RETRY_PMT)
            check(fixture.session.onSelectTrack(TvTrackInfo.TYPE_AUDIO, "audio:${TsPid(0x104)}"))
            fixture.session.onSetCaptionEnabled(true)
            selectRetrySubtitle(fixture, null, audioDisabled = false)
            processCasDenial(fixture)
            assertDeniedCasPids(listOf(TsPid(0x120)))
            val wait = checkNotNull(fixture.retryWait(expectedDenials = 1))
            finishSuccessfulCasRetry(fixture, wait, audioDisabled = false, subtitleDisabled = true)
        }
    }

    @Test(timeout = 60_000)
    @Config(shadows = [FailureMediaCas::class, FailureCasSession::class])
    fun dynamicEcmAndEmmDenialsRetractTracksAndKeepSelectionAfterRetry() {
        withCasDenialFixture { fixture ->
            val tracks = RetryTrackNotifications(fixture.session)
            fixture.tune()
            fixture.ingestEncryptedPmtFacts()
            fixture.ingest(TsPid.CAT, "01b00f0001c1000009040005e130dd2f07f6")
            prepareCasDenial(fixture, CAS_RETRY_CAPTION_PMT)
            check(fixture.session.onSelectTrack(TvTrackInfo.TYPE_AUDIO, "audio:${TsPid(0x104)}"))
            fixture.session.onSetCaptionEnabled(true)
            val subtitleId = publishRetryCaption(fixture.session, fixture.controller)
            fixture.drainRefresh()
            selectRetrySubtitle(fixture, subtitleId, audioDisabled = true)
            processCasDenial(fixture)
            assertDeniedCasPids(listOf(TsPid(0x120), TsPid(0x130)))
            val wait = checkNotNull(fixture.retryWait(expectedDenials = 2))
            // 旧Sessionの返却前、同じ選局の公開だけ撤回されていることを実通知で検査する。
            shadowOf(Looper.getMainLooper()).idle()
            tracks.assertRetracted(subtitleId)
            fixture.owner.callControl(5_000L) {
                val wanted =
                    checkNotNull(
                        ReflectionHelpers.getField<TunerController.SubtitleIntent?>(
                            fixture.session,
                            "selectedSubtitleIntent",
                        ),
                    )
                check(wanted.input == null)
                val wantedId = TunerSelectionPolicy.trackIdForSubtitle(wanted.stream, wanted.languageId)
                check(wantedId == subtitleId)
            }
            finishSuccessfulCasRetry(fixture, wait, audioDisabled = true, subtitleDisabled = false)
            // 新PMTに字幕がない場合も旧字幕選択は復活せず、新一覧には映像・音声だけを公開する。
            shadowOf(Looper.getMainLooper()).idle()
            tracks.assertRepublishedWithoutSubtitle()
        }
    }

    @Test(timeout = 60_000)
    @Config(shadows = [FailureMediaCas::class, FailureCasSession::class])
    fun dynamicCasCleanupFailureDoesNotRetry() {
        withCasDenialFixture { fixture ->
            fixture.tune()
            fixture.ingestEncryptedPmtFacts()
            fixture.ingest(TsPid.CAT, "01b00f0001c1000009040005e130dd2f07f6")
            prepareCasDenial(fixture, CAS_RETRY_PMT)
            FailureMediaCas.Faults.pluginFailure = true
            processCasDenial(fixture)
            assertDeniedCasPids(listOf(TsPid(0x120), TsPid(0x130)))
            check(fixture.denials.get() >= 2)
            check(FailureMediaCas.Faults.pluginCloses >= 1)
            check(ReflectionHelpers.getField<CompletableFuture<*>?>(fixture.session, "filterRetry") == null)
            fixture.releaseOldTuner()
            check(fixture.sdk.requested.size == 1)
        }
    }

    @Test(timeout = 60_000)
    @Config(shadows = [FailureMediaCas::class, FailureCasSession::class])
    fun dynamicEmmDenialAfterReturnDuringEcmDenialTerminates() {
        withCasDenialFixture { fixture ->
            fixture.tune()
            fixture.ingestEncryptedPmtFacts()
            fixture.ingest(TsPid.CAT, "01b00f0001c1000009040005e130dd2f07f6")
            prepareCasDenial(fixture, CAS_RETRY_PMT)
            val eitPids = ReflectionHelpers.getField<List<TsPid>>(fixture.controller, "requestedEitPids").toSet()
            // 最初のECMの最終SDK open中に旧Sessionが返却を完了する。後続EMMはそれでも拒否する。
            val lastEcmAttempt = if (fixture.controller.unopenedSectionPids(eitPids) == eitPids) 1 else 2
            val unknown = countUnknownNotifications(fixture.session)
            fixture.sdk.sectionFilterCapacityReached = {
                if (fixture.denials.incrementAndGet() == lastEcmAttempt) fixture.releaseOldTuner()
                true
            }
            shadowOf(Looper.getMainLooper()).idle()
            check(fixture.owner.awaitTermination(5, TimeUnit.SECONDS))
            shadowOf(Looper.getMainLooper()).idle()
            assertDeniedCasPids(listOf(TsPid(0x120), TsPid(0x130)))
            check(fixture.denials.get() > lastEcmAttempt && fixture.oldSdk.fullClosed == 1)
            check(unknown.get() == 1 && fixture.sdk.requested.size == 1 && fixture.sdk.fullClosed == 1)
        }
    }

    private fun withCasDenialFixture(action: (DynamicDenialFixture) -> Unit) {
        FailureMediaCas.Faults.reset()
        try {
            DynamicDenialFixture().use { fixture ->
                shadowOf(RuntimeEnvironment.getApplication()).setSystemService(
                    Context.TV_TUNER_RESOURCE_MGR_SERVICE,
                    fixture.sdk.resourceManager(),
                )
                try {
                    action(fixture)
                } finally {
                    FailureMediaCas.Faults.pluginFailure = false
                }
            }
        } finally {
            FailureMediaCas.Faults.reset()
        }
    }

    private fun prepareCasDenial(
        fixture: DynamicDenialFixture,
        pmt: String,
    ) {
        fixture.drainRefresh()
        check(TsPid(0x101) in ReflectionHelpers.getField<Set<TsPid>>(fixture.controller, "dynamicPmtPids"))
        check(FailureMediaCas.Faults.creates == 0)
        fixture.old.onRelease()
        fixture.denyWhileOldTunerHeld()
        // program CA descriptorのECM PID 0x120、映像と二つの音声ESの準備済みPMTを更新する。
        fixture.ingest(TsPid(0x101), pmt)
        fixture.drainRefresh()
        // 管理MediaCasのconstructor、同じinstanceの初期容量、Controller通知、Session再評価の順に進める。
        check(fixture.denials.get() == 0)
    }

    private fun selectRetrySubtitle(
        fixture: DynamicDenialFixture,
        subtitleId: String?,
        audioDisabled: Boolean,
    ) {
        check(fixture.session.onSelectTrack(TvTrackInfo.TYPE_SUBTITLE, subtitleId))
        fixture.owner.callControl(5_000L) {
            // 縮退済みの状態も別の対照で維持する。
            ReflectionHelpers.setField(fixture.session, "audioFallbackDisabled", audioDisabled)
            ReflectionHelpers.setField(
                fixture.session,
                "dualMonoPresentation",
                PlaybackPipeline.DualMonoPresentation.SUB,
            )
        }
    }

    private fun processCasDenial(fixture: DynamicDenialFixture) {
        shadowOf(Looper.getMainLooper()).idle()
        fixture.controller.currentGeneration()
        fixture.drainRefresh()
    }

    private fun finishSuccessfulCasRetry(
        fixture: DynamicDenialFixture,
        wait: CompletableFuture<*>,
        audioDisabled: Boolean,
        subtitleDisabled: Boolean,
    ) {
        check(FailureMediaCas.Faults.creates == 1)
        check(FailureMediaCas.Faults.pluginCloses == 1)
        check(FailureMediaCas.Faults.typedRequests.size == 1)
        check(FailureMediaCas.Faults.sessionCloses == 1)
        fixture.assertFiltersClosed()
        fixture.awaitRetry(wait)
        fixture.owner.callControl(5_000L) {
            assertRetrySelection(fixture.session, audioDisabled, subtitleDisabled)
            val presentation =
                ReflectionHelpers.getField<PlaybackPipeline.DualMonoPresentation>(
                    fixture.session,
                    "dualMonoPresentation",
                )
            check(presentation == PlaybackPipeline.DualMonoPresentation.SUB)
        }
        fixture.ingestEncryptedPmtFacts()
        fixture.drainRefresh()
        fixture.ingest(TsPid(0x101), CAS_RETRY_PMT)
        fixture.drainRefresh()
        fixture.owner.callControl(5_000L) {
            assertRetrySelection(fixture.session, audioDisabled, subtitleDisabled)
        }
    }

    // 2 Sessionの寿命、SI投入、SDK拒否の注入だけを対照間で共用する。
    private class DynamicDenialFixture : AutoCloseable {
        private val context = RuntimeEnvironment.getApplication()

        init {
            val provider = ChannelOnlyProvider("dynamic-overlap", ServiceKey(0x7fe0, 0x7fe0, 2))
            provider.attachInfo(context, ProviderInfo().apply { authority = TvContract.AUTHORITY })
            ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
        }

        val old = MaleicacidLiveSession(context, context, "dynamic-overlap", "old")
        val oldSdk = checkNotNull(TunerFrontendLeaseTransitionTest.NativeTuner.current)
        val session = MaleicacidLiveSession(context, context, "dynamic-overlap", "new")
        val sdk = checkNotNull(TunerFrontendLeaseTransitionTest.NativeTuner.current)
        private val oldOwner = ReflectionHelpers.getField<LifecycleSerialExecutor>(old, "sessionExecutor")
        val owner = ReflectionHelpers.getField<LifecycleSerialExecutor>(session, "sessionExecutor")
        val controller = ReflectionHelpers.getField<TunerController>(session, "tunerController")
        private val entered = CountDownLatch(1)
        private val resume = CountDownLatch(1)
        val denials = AtomicInteger()
        private var generation = 0L

        fun tune() {
            TunerFrontendLeaseTransitionTest.NativeTuner.successfulTunes = true
            check(old.onTune(TvContract.buildChannelUri(1L)))
            oldOwner.executeControl {
                entered.countDown()
                check(resume.await(10, TimeUnit.SECONDS))
            }
            check(entered.await(5, TimeUnit.SECONDS))
            check(session.onTune(TvContract.buildChannelUri(2L)))
            owner.callControl(5_000L) { check(sdk.requested.size == 1) }
            generation = controller.currentGeneration()
        }

        // 対象局のCRC付きPSI/SIを実JNIに投入し、通常のSI更新callbackから必須Filterを要求する。
        fun ingest(
            pid: TsPid,
            hex: String,
        ) {
            controller.onSection(pid, hex.chunked(2).map { it.toInt(16).toByte() }.toByteArray(), generation)
        }

        fun ingestClearPmtFacts() {
            ingest(TsPid.PAT, "00b00d7fe0c100000002e1013d78e5a3")
            ingest(TsPid.SDT_BAT, "42f0187fe0c100007fe0000002fc8007480501000254328edf93e2")
        }

        fun ingestEncryptedPmtFacts() {
            ingest(TsPid.PAT, "00b00d7fe0c100000002e1013d78e5a3")
            ingest(TsPid.SDT_BAT, "42f0187fe0c100007fe0000002fc900748050100025432969a883f")
            ingest(TsPid.NIT, "40b01c7fe0c10000f004fe020300f00b7fe07fe0f0054103000201000231c5")
        }

        fun drainRefresh() {
            repeat(2) {
                val drained = CountDownLatch(1)
                owner.executeData { drained.countDown() }
                check(drained.await(5, TimeUnit.SECONDS))
            }
        }

        fun denyWhileOldTunerHeld() {
            ShadowLog.clear()
            sdk.sectionFilterCapacityReached = {
                (oldSdk.fullClosed == 0).also { if (it) denials.incrementAndGet() }
            }
        }

        fun retryWait(expectedDenials: Int): CompletableFuture<*>? =
            owner.callControl(5_000L) {
                check(denials.get() >= expectedDenials)
                check(sdk.requested.size == 1)
                ReflectionHelpers.getField<CompletableFuture<*>?>(session, "filterRetry")
            }

        fun assertFiltersClosed() {
            check(sdk.filters.all { Shadow.extract<TunerFrontendLeaseTransitionTest.NativeFilter>(it).closes == 1 })
        }

        fun releaseOldTuner() {
            resume.countDown()
            old.releaseAndAwait()
        }

        fun awaitRetry(wait: CompletableFuture<*>) {
            releaseOldTuner()
            check(wait.get(1, TimeUnit.SECONDS) == true)
            owner.callControl(5_000L) {
                check(sdk.requested.size == 2)
                val nextGeneration = controller.currentGeneration()
                check(nextGeneration != generation)
                generation = nextGeneration
            }
        }

        override fun close() {
            releaseOldTuner()
            session.releaseAndAwait()
        }
    }

    private fun publishRetryCaption(
        session: MaleicacidLiveSession,
        controller: TunerController,
    ): String {
        val snapshot = ReflectionHelpers.getField<LivePlaybackSnapshot>(session, "latestLiveSnapshot")
        val key = ReflectionHelpers.getField<ServiceKey>(session, "currentService")
        val stream =
            snapshot.services
                .single { it.serviceKey == key }
                .streams
                .single(TunerSelectionPolicy::isCaptionStream)
        val input =
            ReflectionHelpers.callInstanceMethod<PlaybackPipeline.CaptionInput>(
                controller,
                "beginCaptionInput",
                ClassParameter.from(AribElementaryStream::class.java, stream),
            )
        val pipeline = ReflectionHelpers.getField<PlaybackPipeline>(controller, "playbackPipeline")
        val callback: (Long, String, PlaybackPipeline.CaptionInput, ByteArray, CaptionTimestamp) -> Unit =
            ReflectionHelpers.getField(pipeline, "onSubtitlePes")
        // 管理PESから実字幕parserを通し、通常の受信callbackで言語trackを公開する。
        val pes = "80fff0000000000a3f011a6a706ea00000008736".chunked(2).map { it.toInt(16).toByte() }.toByteArray()
        callback(
            pipeline.playbackGeneration,
            input.sourceId,
            input,
            pes,
            CaptionTimestamp.Pts(CaptionPtsMillis(1_000L)),
        )
        return TunerSelectionPolicy.trackIdForSubtitle(stream)
    }

    private class RetryTrackNotifications(
        session: MaleicacidLiveSession,
    ) {
        private val lists = mutableListOf<List<TvTrackInfo>>()
        private val selections = mutableListOf<Pair<Int, String?>>()

        init {
            val type = Class.forName("android.media.tv.ITvInputSessionCallback")
            val callback =
                java.lang.reflect.Proxy.newProxyInstance(type.classLoader, arrayOf(type)) { _, method, arguments ->
                    when (method.name) {
                        "onTracksChanged" -> lists += (arguments!![0] as List<*>).filterIsInstance<TvTrackInfo>()
                        "onTrackSelected" -> selections += (arguments!![0] as Int) to (arguments[1] as String?)
                    }
                    null
                }
            ReflectionHelpers.setField(session, "mSessionCallback", callback)
            ReflectionHelpers.setField(session, "mHandler", Handler(Looper.getMainLooper()))
        }

        fun assertRetracted(subtitleId: String) {
            check(lists.any { list -> list.any { it.type == TvTrackInfo.TYPE_SUBTITLE && it.id == subtitleId } })
            check(lists.last().isEmpty())
            check(lists.count { it.isEmpty() } == 1)
            check((TvTrackInfo.TYPE_SUBTITLE to subtitleId) in selections)
            for (type in listOf(TvTrackInfo.TYPE_VIDEO, TvTrackInfo.TYPE_AUDIO, TvTrackInfo.TYPE_SUBTITLE)) {
                val ids = selections.filter { it.first == type }.map { it.second }
                check(ids.any { it != null } && ids.last() == null && ids.count { it == null } == 1)
            }
        }

        fun assertRepublishedWithoutSubtitle() {
            check(lists.last().map { it.type }.toSet() == setOf(TvTrackInfo.TYPE_VIDEO, TvTrackInfo.TYPE_AUDIO))
            check(selections.last { it.first == TvTrackInfo.TYPE_SUBTITLE }.second == null)
        }
    }

    private fun assertRetrySelection(
        session: MaleicacidLiveSession,
        audioDisabled: Boolean,
        subtitleDisabled: Boolean,
    ) {
        check(ReflectionHelpers.getField<String>(session, "preferredAudioTrackId") == "audio:${TsPid(0x104)}")
        check(ReflectionHelpers.getField<Boolean>(session, "audioFallbackDisabled") == audioDisabled)
        check(ReflectionHelpers.getField<Boolean>(session, "subtitleExplicitlyDisabled") == subtitleDisabled)
    }

    private fun assertDeniedCasPids(pids: List<TsPid>) {
        val denied =
            ShadowLog
                .getLogsForTag(LogTags.TIS)
                .mapNotNull { it.throwable as? TunerController.SectionOpenDenied }
        for (pid in pids) {
            check(denied.any { it.message?.endsWith("pid=$pid") == true })
        }
    }

    @Test(timeout = 60_000)
    fun onlyMandatoryInitialFilterAndReturningTunerCanTriggerRetry() {
        verifyRelevantReturn(eit = true)
        verifyRelevantReturn(eit = false, peer = UnrelatedPeer.NO_LEASE)
        verifyRelevantReturn(eit = false, receiverFailure = true)
        verifyRelevantReturn(eit = false, lateAcquire = true)
        verifyRelevantReturn(eit = false, peer = UnrelatedPeer.RESETS)
        verifyRelevantReturn(eit = false, peer = UnrelatedPeer.RETURNS_EARLY)
        verifyRelevantReturn(eit = true, peer = UnrelatedPeer.RETURNS_EARLY)
        verifyRelevantReturn(eit = false, returnOnRefusal = true)
        verifyRelevantReturn(eit = true, returnOnRefusal = true)
        verifyRelevantReturn(eit = false, peer = UnrelatedPeer.FILTERS_RETURNED)
        verifyRelevantReturn(eit = true, peer = UnrelatedPeer.FILTERS_RETURNED)
        verifyRelevantReturn(eit = false, peer = UnrelatedPeer.STOP_FAILED)
        verifyRelevantReturn(eit = true, peer = UnrelatedPeer.STOP_FAILED)
        for (registerDuringOpen in listOf(false, true)) {
            verifyPeerRegistersDuringTune(returnBeforeNull = false, registerDuringOpen = registerDuringOpen)
            verifyPeerRegistersDuringTune(returnBeforeNull = true, registerDuringOpen = registerDuringOpen)
        }
        for (result in FirstSectionOpen.entries) verifyReleaseDuringFirstSectionOpen(result)
    }

    private enum class FirstSectionOpen { ALLOCATED, NOT_ALLOCATED, REPEATED_REPLACEMENT }

    // 共有16枠で最初のFilter取得がControllerに返る前に解放を受け付ける。
    @Suppress("LongMethod", "ReturnCount")
    private fun verifyReleaseDuringFirstSectionOpen(result: FirstSectionOpen) {
        val allocated = result != FirstSectionOpen.NOT_ALLOCATED
        val context = RuntimeEnvironment.getApplication()
        val provider = ChannelOnlyProvider("first-open")
        provider.attachInfo(context, ProviderInfo().apply { authority = TvContract.AUTHORITY })
        ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
        val holder = MaleicacidLiveSession(context, context, "first-open", "B")
        val holderSdk = checkNotNull(TunerFrontendLeaseTransitionTest.NativeTuner.current)
        val returning = MaleicacidLiveSession(context, context, "first-open", "A")
        val returningSdk = checkNotNull(TunerFrontendLeaseTransitionTest.NativeTuner.current)
        val session = MaleicacidLiveSession(context, context, "first-open", "C")
        val sdk = checkNotNull(TunerFrontendLeaseTransitionTest.NativeTuner.current)
        val owner = ReflectionHelpers.getField<LifecycleSerialExecutor>(session, "sessionExecutor")
        val holderOwner = ReflectionHelpers.getField<LifecycleSerialExecutor>(holder, "sessionExecutor")
        val entered = CountDownLatch(1)
        val resume = CountDownLatch(1)
        TunerFrontendLeaseTransitionTest.NativeTuner.successfulTunes = true
        try {
            check(holder.onTune(TvContract.buildChannelUri(1L)))
            holderOwner.callControl(5_000L) {
                val controller = ReflectionHelpers.getField<TunerController>(holder, "tunerController")
                repeat(if (allocated) 3 else 4) {
                    check(controller.openProgramMapFilter(TsPid(0x100 + it)).isOpen)
                }
            }
            val pauseFirstOpen = {
                entered.countDown()
                check(resume.await(12, TimeUnit.SECONDS))
            }
            if (allocated) {
                returningSdk.onSectionFilterOpened = {
                    returningSdk.onSectionFilterOpened = null
                    pauseFirstOpen()
                }
            } else {
                returningSdk.sectionFilterCapacityReached = {
                    pauseFirstOpen()
                    true
                }
            }
            check(returning.onTune(TvContract.buildChannelUri(1L)))
            check(entered.await(5, TimeUnit.SECONDS))
            check(returningSdk.filters.size == if (allocated) 1 else 0)
            returning.onRelease()
            sdk.sectionFilterCapacityReached = {
                val open =
                    sdk.filters.count { Shadow.extract<TunerFrontendLeaseTransitionTest.NativeFilter>(it).closes == 0 }
                returningSdk.fullClosed == 0 && holderSdk.filters.size + returningSdk.filters.size + open == 16
            }
            check(session.onTune(TvContract.buildChannelUri(2L)))
            val wait =
                owner.callControl(5_000L) {
                    check(sdk.requested.size == 1)
                    ReflectionHelpers.getField<java.util.concurrent.CompletableFuture<*>>(session, "filterRetry")
                }
            if (result == FirstSectionOpen.REPEATED_REPLACEMENT) {
                verifyReplacingTuneRemovesReturnWaiters(session, owner, returning, sdk)
                return
            }
            resume.countDown()
            returning.releaseAndAwait()
            check(wait.get(1, TimeUnit.SECONDS) == allocated)
            if (allocated) {
                owner.callControl(5_000L) {
                    check(sdk.requested.size == 2)
                    check(ReflectionHelpers.getField<ServiceKey?>(session, "currentService") == ServiceKey(4, 1, 2))
                }
            } else {
                check(owner.awaitTermination(5, TimeUnit.SECONDS))
                check(sdk.requested.size == 1)
            }
        } finally {
            resume.countDown()
            returning.releaseAndAwait()
            holder.releaseAndAwait()
            session.releaseAndAwait()
        }
    }

    private fun verifyReplacingTuneRemovesReturnWaiters(
        session: MaleicacidLiveSession,
        owner: LifecycleSerialExecutor,
        returning: MaleicacidLiveSession,
        sdk: TunerFrontendLeaseTransitionTest.NativeTuner,
    ) {
        check(sectionReturnWaiterCount(returning) == 1)
        repeat(31) { index ->
            check(session.onTune(TvContract.buildChannelUri(2L)))
            owner.callControl(5_000L) {
                check(sdk.requested.size == index + 2)
                val count = sectionReturnWaiterCount(returning)
                check(count == 1) { "選局置換後に旧待機が残っています index=$index count=$count" }
            }
        }
        session.releaseAndAwait()
        check(sectionReturnWaiterCount(returning) == 0)
    }

    private fun sectionReturnWaiterCount(session: MaleicacidLiveSession): Int {
        val waiters = ReflectionHelpers.getField<Set<*>>(session, "sectionReturnWaiters")
        return synchronized(waiters) { waiters.size }
    }

    private enum class UnrelatedPeer { NONE, NO_LEASE, RESETS, RETURNS_EARLY, FILTERS_RETURNED, STOP_FAILED }

    // 取得・返却・入替えの一連の所有権順序を同一fixtureで検査する。
    @Suppress("LongMethod", "CyclomaticComplexMethod", "NestedBlockDepth")
    private fun verifyRelevantReturn(
        eit: Boolean,
        peer: UnrelatedPeer = UnrelatedPeer.NONE,
        receiverFailure: Boolean = false,
        lateAcquire: Boolean = false,
        returnOnRefusal: Boolean = false,
    ) {
        val context = RuntimeEnvironment.getApplication()
        val provider = ChannelOnlyProvider("probe")
        provider.attachInfo(context, ProviderInfo().apply { authority = TvContract.AUTHORITY })
        ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
        TunerFrontendLeaseTransitionTest.NativeTuner.successfulTunes = true
        val failed = AtomicBoolean()
        val wrapper =
            object : android.content.ContextWrapper(context) {
                override fun getApplicationContext(): android.content.Context = this

                override fun unregisterReceiver(receiver: android.content.BroadcastReceiver) {
                    if (failed.compareAndSet(false, true)) error("一度だけ登録解除に失敗")
                    super.unregisterReceiver(receiver)
                }
            }
        val old = MaleicacidLiveSession(if (receiverFailure) wrapper else context, context, "probe", "A")
        val oldSdk = checkNotNull(TunerFrontendLeaseTransitionTest.NativeTuner.current)
        val empty = if (peer == UnrelatedPeer.NONE) null else MaleicacidLiveSession(context, context, "probe", "B")
        val emptySdk = TunerFrontendLeaseTransitionTest.NativeTuner.current.takeIf { empty != null }
        val closingOnlyTuner = CountDownLatch(1)
        val closesFiltersEarly = peer in setOf(UnrelatedPeer.FILTERS_RETURNED, UnrelatedPeer.STOP_FAILED)
        val peerChanges = closesFiltersEarly || peer in setOf(UnrelatedPeer.RESETS, UnrelatedPeer.RETURNS_EARLY)
        val pauseTune = lateAcquire || peerChanges
        val session = MaleicacidLiveSession(context, context, "probe", "C")
        val sdk = checkNotNull(TunerFrontendLeaseTransitionTest.NativeTuner.current)

        fun ownerOf(s: MaleicacidLiveSession): LifecycleSerialExecutor =
            ReflectionHelpers.getField(
                s,
                "sessionExecutor",
            )
        val owner = ownerOf(session)
        val oldOwner = ownerOf(old)
        val resume = CountDownLatch(1)
        val resumeEmpty = CountDownLatch(1)
        val attempts = AtomicInteger()
        val oldTuneEntered = CountDownLatch(1)
        val resumeOldTune = CountDownLatch(1)
        val newTuneEntered = CountDownLatch(1)
        val resumeNewTune = CountDownLatch(1)
        val earlyRetry = AtomicBoolean()
        val refused = AtomicBoolean()
        if (returnOnRefusal) {
            val controller = ReflectionHelpers.getField<TunerController>(session, "tunerController")
            val checkCancellation: () -> Boolean = {
                if (refused.getAndSet(false)) {
                    resume.countDown()
                    check(oldOwner.awaitTermination(5, TimeUnit.SECONDS))
                }
                false
            }
            ReflectionHelpers.setField(controller, "isSetupCancelled", checkCancellation)
        }
        val seen = java.util.concurrent.CopyOnWriteArrayList<List<Int>>()

        fun pause(
            s: MaleicacidLiveSession,
            latch: CountDownLatch,
        ) {
            val entered = CountDownLatch(1)
            ownerOf(s).executeControl {
                entered.countDown()
                check(latch.await(12, TimeUnit.SECONDS))
            }
            check(entered.await(5, TimeUnit.SECONDS))
            s.onRelease()
        }
        try {
            if (lateAcquire) {
                TunerFrontendLeaseTransitionTest.NativeTuner.onTuneRequest = {
                    oldTuneEntered.countDown()
                    check(resumeOldTune.await(10, TimeUnit.SECONDS))
                }
            }
            check(old.onTune(TvContract.buildChannelUri(1L)))
            if (lateAcquire) {
                check(oldTuneEntered.await(5, TimeUnit.SECONDS))
            } else {
                if (closesFiltersEarly) {
                    oldOwner.callControl(5_000L) {
                        val controller = ReflectionHelpers.getField<TunerController>(old, "tunerController")
                        repeat(if (eit) 3 else 1) { check(controller.openProgramMapFilter(TsPid(0x100 + it)).isOpen) }
                    }
                }
                pause(old, resume)
                val expected = if (closesFiltersEarly) (if (eit) 10 else 8) else 7
                check(oldSdk.filters.size == expected) { "旧所有者が保持した数=${oldSdk.filters.size}" }
            }
            if (empty != null) {
                if (peerChanges) {
                    check(empty.onTune(TvContract.buildChannelUri(1L)))
                    ownerOf(empty).callControl(5_000L) { Unit }
                } else {
                    pause(empty, resumeEmpty)
                }
            }
            TunerFrontendLeaseTransitionTest.NativeTuner.onTuneRequest = {
                val n = attempts.incrementAndGet()
                val before = sdk.filters.size
                if (n == 1 && pauseTune) {
                    newTuneEntered.countDown()
                    check(resumeNewTune.await(10, TimeUnit.SECONDS))
                }
                if (n > 1 && oldSdk.fullClosed == 0) earlyRetry.set(true)
                sdk.sectionFilterCapacityReached = {
                    val denied = oldSdk.fullClosed == 0 && sdk.filters.size - before == (if (eit) 6 else 5)
                    if (denied) {
                        if (returnOnRefusal) refused.set(true)
                        seen +=
                            sdk.filters.drop(before).map { filter ->
                                (
                                    Shadow
                                        .extract<TunerFrontendLeaseTransitionTest.NativeFilter>(
                                            filter,
                                        ).configuration as TsFilterConfiguration
                                ).tpid
                            }
                    }
                    denied
                }
            }
            check(session.onTune(TvContract.buildChannelUri(2L)))
            if (pauseTune) {
                check(newTuneEntered.await(5, TimeUnit.SECONDS))
                if (lateAcquire) {
                    resumeOldTune.countDown()
                    pause(old, resume)
                    check(oldSdk.filters.size == 7)
                }
                if (peer == UnrelatedPeer.RESETS) {
                    val peer = checkNotNull(empty)
                    check(peer.onTune(TvContract.buildChannelUri(999L)))
                    pause(peer, resumeEmpty)
                    check(!ReflectionHelpers.getField<TunerController>(peer, "tunerController").hasSectionFilterLease)
                }
                if (peer == UnrelatedPeer.RETURNS_EARLY) {
                    val peer = checkNotNull(empty)
                    peer.releaseAndAwait()
                    check(!ReflectionHelpers.getField<TunerController>(peer, "tunerController").hasSectionFilterLease)
                }
                if (closesFiltersEarly) {
                    val sdk = checkNotNull(emptySdk)
                    val peerSession = checkNotNull(empty)
                    if (peer == UnrelatedPeer.STOP_FAILED) {
                        val filter = Shadow.extract<TunerFrontendLeaseTransitionTest.NativeFilter>(sdk.filters.first())
                        filter.rejectStop = true
                        peerSession.onRelease()
                        ownerOf(peerSession).callControl(5_000L) { check(sdk.closeCalls == 0) }
                    } else {
                        sdk.onReleaseStep = { step ->
                            if (step == "close") {
                                closingOnlyTuner.countDown()
                                check(resumeEmpty.await(5, TimeUnit.SECONDS))
                            }
                        }
                        peerSession.onRelease()
                        check(closingOnlyTuner.await(5, TimeUnit.SECONDS))
                    }
                    val closedFilters =
                        sdk.filters.count { filter ->
                            Shadow.extract<TunerFrontendLeaseTransitionTest.NativeFilter>(filter).closes == 1
                        }
                    check(closedFilters == sdk.filters.size)
                }
                resumeNewTune.countDown()
            }
            if (!returnOnRefusal) {
                owner.callControl(5_000L) {
                    check(attempts.get() == 1 && seen.size == 1)
                    check((ReflectionHelpers.getField<Any?>(session, "filterRetry") != null) == !eit)
                }
            }
            if (empty != null) {
                if (peer == UnrelatedPeer.STOP_FAILED) empty.retryReleaseIfPending()
                resumeEmpty.countDown()
                check(ownerOf(empty).awaitTermination(5, TimeUnit.SECONDS))
                if (closesFiltersEarly) {
                    owner.callControl(5_000L) {
                        check(attempts.get() == 1 && !earlyRetry.get())
                        check((ReflectionHelpers.getField<Any?>(session, "filterRetry") != null) == !eit)
                    }
                } else {
                    runCatching { owner.callControl(5_000L) { Unit } }
                }
            }
            if (!returnOnRefusal) resume.countDown()
            if (receiverFailure) {
                oldOwner.callControl(5000) { check(failed.get() && oldSdk.fullClosed == 1) }
            } else {
                check(oldOwner.awaitTermination(5, TimeUnit.SECONDS))
            }
            // 返却時点で初回選局がまだ巻き戻し中なら、その後に再試行がキューへ入る。
            repeat(2) {
                if (!owner.isShutdown) owner.callControl(5_000L) { Unit }
            }
            val current = ReflectionHelpers.getField<ServiceKey?>(session, "currentService")
            check(!earlyRetry.get() && attempts.get() == (if (eit) 1 else 2) && current == ServiceKey(4, 1, 2)) {
                "選局失敗 eit=$eit peer=$peer deniedAfter=$seen attempts=${attempts.get()} " +
                    "earlyRetry=${earlyRetry.get()} shutdown=${owner.isShutdown} current=$current"
            }
        } finally {
            resumeOldTune.countDown()
            resumeNewTune.countDown()
            resumeEmpty.countDown()
            resume.countDown()
            TunerFrontendLeaseTransitionTest.NativeTuner.onTuneRequest = null
            old.releaseAndAwait()
            empty?.releaseAndAwait()
            session.releaseAndAwait()
        }
    }

    // Cの初回選局・拒否と、選局後に登録したAの解放をラッチで順序づける。
    @Suppress("LongMethod")
    private fun verifyPeerRegistersDuringTune(
        returnBeforeNull: Boolean,
        registerDuringOpen: Boolean,
    ) {
        val context = RuntimeEnvironment.getApplication()
        val provider = ChannelOnlyProvider("late-peer")
        provider.attachInfo(context, ProviderInfo().apply { authority = TvContract.AUTHORITY })
        ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
        val session = MaleicacidLiveSession(context, context, "late-peer", "C")
        val sdk = checkNotNull(TunerFrontendLeaseTransitionTest.NativeTuner.current)
        val owner = ReflectionHelpers.getField<LifecycleSerialExecutor>(session, "sessionExecutor")
        val entered = CountDownLatch(1)
        val resume = CountDownLatch(1)
        val closing = CountDownLatch(1)
        val resumeClose = CountDownLatch(1)
        val openEntered = CountDownLatch(1)
        val resumeOpen = CountDownLatch(1)
        val firstTune = AtomicBoolean(true)
        var peer: MaleicacidLiveSession? = null
        TunerFrontendLeaseTransitionTest.NativeTuner.successfulTunes = true
        TunerFrontendLeaseTransitionTest.NativeTuner.onTuneRequest = {
            if (firstTune.getAndSet(false)) {
                entered.countDown()
                check(resume.await(5, TimeUnit.SECONDS))
            }
        }
        try {
            check(session.onTune(TvContract.buildChannelUri(2L)))
            check(entered.await(5, TimeUnit.SECONDS))
            val refuse = AtomicBoolean(true)
            sdk.sectionFilterCapacityReached = {
                if (sdk.filters.size == 5 && refuse.getAndSet(false)) {
                    openEntered.countDown()
                    check(resumeOpen.await(5, TimeUnit.SECONDS))
                    if (returnBeforeNull) {
                        closing.countDown()
                        check(resumeClose.await(5, TimeUnit.SECONDS))
                    } else {
                        val filter = Shadow.extract<TunerFrontendLeaseTransitionTest.NativeFilter>(sdk.filters.first())
                        filter.onClose = {
                            closing.countDown()
                            check(resumeClose.await(5, TimeUnit.SECONDS))
                        }
                    }
                    true
                } else {
                    false
                }
            }
            if (registerDuringOpen) {
                resume.countDown()
                check(openEntered.await(5, TimeUnit.SECONDS))
            }
            val returning = MaleicacidLiveSession(context, context, "late-peer", "A").also { peer = it }
            val returningSdk = checkNotNull(TunerFrontendLeaseTransitionTest.NativeTuner.current)
            val returningOwner = ReflectionHelpers.getField<LifecycleSerialExecutor>(returning, "sessionExecutor")
            check(returning.onTune(TvContract.buildChannelUri(1L)))
            returningOwner.callControl(5_000L) {
                val controller = ReflectionHelpers.getField<TunerController>(returning, "tunerController")
                check(controller.openProgramMapFilter(TsPid(0x100)).isOpen)
            }
            check(returningSdk.filters.size == 8)
            resumeOpen.countDown()
            resume.countDown()
            check(closing.await(5, TimeUnit.SECONDS))
            // SDKがnullを返す前、または巻き戻し中に返却と登録解除を完了させる。
            returning.releaseAndAwait()
            resumeClose.countDown()
            owner.callControl(5_000L) { Unit }
            owner.callControl(5_000L) {
                check(sdk.requested.size == 2)
                check(ReflectionHelpers.getField<ServiceKey?>(session, "currentService") == ServiceKey(4, 1, 2))
            }
        } finally {
            resume.countDown()
            resumeOpen.countDown()
            resumeClose.countDown()
            TunerFrontendLeaseTransitionTest.NativeTuner.onTuneRequest = null
            peer?.releaseAndAwait()
            session.releaseAndAwait()
        }
    }

    private fun verifyReleaseWhileRetryWaitsForAdmission(returned: Boolean) {
        val context = RuntimeEnvironment.getApplication()
        val provider = ChannelOnlyProvider("overlap")
        provider.attachInfo(context, ProviderInfo().apply { authority = TvContract.AUTHORITY })
        ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
        val session = MaleicacidLiveSession(context, context, "overlap", "release-during-admission")
        val owner = ReflectionHelpers.getField<LifecycleSerialExecutor>(session, "sessionExecutor")
        val lock = ReflectionHelpers.getField<Any>(session, "tuneRequestLock")
        val entered = CompletableFuture<Thread>()
        val unknown = countUnknownNotifications(session)
        val denied = TunerController.SectionOpenDenied(TsPid.TDT, System.nanoTime())
        val timeout = if (returned) null else java.util.concurrent.TimeoutException()
        val attempts = AtomicInteger()
        TunerFrontendLeaseTransitionTest.NativeTuner.onTuneRequest = { attempts.incrementAndGet() }
        try {
            synchronized(lock) {
                owner.executeControl {
                    entered.complete(Thread.currentThread())
                    ReflectionHelpers.callInstanceMethod<Unit>(
                        session,
                        "completeFilterRetry",
                        ClassParameter.from(Uri::class.java, TvContract.buildChannelUri(2L)),
                        ClassParameter.from(TunerController.SectionOpenDenied::class.java, denied),
                        ClassParameter.from(Boolean::class.javaPrimitiveType, returned),
                        ClassParameter.from(Throwable::class.java, timeout),
                    )
                }
                val thread = entered.get(5, TimeUnit.SECONDS)
                val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(5)
                while (thread.state != Thread.State.BLOCKED && System.nanoTime() < deadline) Thread.yield()
                check(thread.state == Thread.State.BLOCKED)
                session.onRelease()
            }
            check(owner.awaitTermination(5, TimeUnit.SECONDS))
            org.robolectric.Shadows
                .shadowOf(android.os.Looper.getMainLooper())
                .idle()
            check(attempts.get() == 0)
            check(unknown.get() == 0)
            check(denied.suppressed.isEmpty())
        } finally {
            TunerFrontendLeaseTransitionTest.NativeTuner.onTuneRequest = null
            session.releaseAndAwait()
        }
    }

    private enum class AfterDenial {
        RETRY,
        REPLACE,
        RELEASE,
        DENY_AGAIN,
        TIMEOUT,
        REPLACE_AFTER_TIMEOUT,
        INDEPENDENT,
        REPLACE_DURING_RETRY,
        RETRY_TUNE_REJECTED,
        REPLACE_DURING_REJECTED_RETRY,
        RELEASE_DURING_REJECTED_RETRY,
        REPLACE_DURING_RETRY_CONFIGURE_FAILURE,
        REPLACE_DURING_RETRY_RECLAIM,
        REPLACE_DURING_RETRY_START_FAILURE,
        REPLACE_AFTER_RETRY_START_AND_PAT_STOP_FAILURE,
        REPLACE_AFTER_RETRY_START_AND_STOP_FAILURE,
        REPLACE_DURING_RETRY_SETUP_CLEANUP_FAILURE,
        REPLACE_DURING_INITIAL_DENIAL,
        ROLLBACK_FAILURE,
    }

    // 拒否後の再試行と終了の各条件を同じ選局fixtureで比較する。
    @Suppress("LongMethod", "CyclomaticComplexMethod", "ReturnCount")
    private fun verifyInitialDenial(action: AfterDenial) {
        val context = RuntimeEnvironment.getApplication()
        val provider = ChannelOnlyProvider("overlap")
        provider.attachInfo(context, ProviderInfo().apply { authority = TvContract.AUTHORITY })
        ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
        val old = MaleicacidLiveSession(context, context, "overlap", "old")
        val session = MaleicacidLiveSession(context, context, "overlap", "new")
        val owner = ReflectionHelpers.getField<LifecycleSerialExecutor>(session, "sessionExecutor")
        val oldOwner = ReflectionHelpers.getField<LifecycleSerialExecutor>(old, "sessionExecutor")
        val entered = CountDownLatch(1)
        val resume = CountDownLatch(1)
        val attempts = AtomicInteger()
        val retryEntered = CountDownLatch(1)
        val retryResume = CountDownLatch(1)
        var failedTimeFilters = emptyList<TunerFrontendLeaseTransitionTest.NativeFilter>()
        TunerFrontendLeaseTransitionTest.NativeTuner.successfulTunes = true
        try {
            check(old.onTune(TvContract.buildChannelUri(1L)))
            oldOwner.executeControl {
                entered.countDown()
                check(resume.await(10, TimeUnit.SECONDS))
            }
            check(entered.await(5, TimeUnit.SECONDS))
            if (action !in setOf(AfterDenial.INDEPENDENT, AfterDenial.REPLACE_DURING_INITIAL_DENIAL)) {
                old.onRelease()
            }
            val replaceDuringRetry =
                action in
                    setOf(
                        AfterDenial.REPLACE_DURING_RETRY,
                        AfterDenial.REPLACE_DURING_REJECTED_RETRY,
                        AfterDenial.REPLACE_DURING_RETRY_CONFIGURE_FAILURE,
                        AfterDenial.REPLACE_DURING_RETRY_RECLAIM,
                        AfterDenial.REPLACE_DURING_RETRY_START_FAILURE,
                        AfterDenial.REPLACE_AFTER_RETRY_START_AND_PAT_STOP_FAILURE,
                        AfterDenial.REPLACE_AFTER_RETRY_START_AND_STOP_FAILURE,
                        AfterDenial.REPLACE_DURING_RETRY_SETUP_CLEANUP_FAILURE,
                    )
            val heldAttempt =
                when {
                    action == AfterDenial.REPLACE_DURING_INITIAL_DENIAL -> 1
                    replaceDuringRetry || action == AfterDenial.RELEASE_DURING_REJECTED_RETRY -> 2
                    else -> null
                }
            val retryTuneRejected =
                action == AfterDenial.RETRY_TUNE_REJECTED || action == AfterDenial.REPLACE_DURING_REJECTED_RETRY ||
                    action == AfterDenial.RELEASE_DURING_REJECTED_RETRY
            val unknownNotifications = if (retryTuneRejected) countUnknownNotifications(session) else null
            TunerFrontendLeaseTransitionTest.NativeTuner.onTuneRequest = {
                val sdk = checkNotNull(TunerFrontendLeaseTransitionTest.NativeTuner.current)
                val attempt = attempts.incrementAndGet()
                TunerFrontendLeaseTransitionTest.NativeTuner.successfulTunes = !(retryTuneRejected && attempt == 2)
                if (attempt == heldAttempt) {
                    retryEntered.countDown()
                    check(retryResume.await(10, TimeUnit.SECONDS))
                }
                val before = sdk.filters.size
                sdk.onSectionFilterOpened = {
                    if (attempt == 2) {
                        val filter = Shadow.extract<TunerFrontendLeaseTransitionTest.NativeFilter>(sdk.filters.last())
                        filter.rejectConfigure = action == AfterDenial.REPLACE_DURING_RETRY_CONFIGURE_FAILURE
                        filter.rejectStart =
                            action == AfterDenial.REPLACE_DURING_RETRY_START_FAILURE ||
                            action == AfterDenial.REPLACE_DURING_RETRY_SETUP_CLEANUP_FAILURE
                        filter.rejectClose = action == AfterDenial.REPLACE_DURING_RETRY_SETUP_CLEANUP_FAILURE
                        if (action == AfterDenial.REPLACE_DURING_RETRY_RECLAIM) {
                            sdk.filters.last().close()
                            sdk.loseResources()
                        }
                        if (action == AfterDenial.REPLACE_AFTER_RETRY_START_AND_STOP_FAILURE ||
                            action == AfterDenial.REPLACE_AFTER_RETRY_START_AND_PAT_STOP_FAILURE
                        ) {
                            failedTimeFilters =
                                failTimeFilterStartAndStop(
                                    sdk,
                                    before,
                                    filter,
                                    patStop = action == AfterDenial.REPLACE_AFTER_RETRY_START_AND_PAT_STOP_FAILURE,
                                )
                        }
                    }
                }
                // EITと時刻の取得順に依存せず、同じPIDの二つ目の取得で拒否する。
                sdk.sectionFilterCapacityReached = {
                    (
                        attempt == 1 || action == AfterDenial.DENY_AGAIN ||
                            (attempt == 2 && action == AfterDenial.REPLACE_DURING_RETRY)
                    ) &&
                        sdk.filters.size > before &&
                        lastFilterIsTime(sdk).also { denied ->
                            if (denied && action == AfterDenial.ROLLBACK_FAILURE) {
                                Shadow
                                    .extract<TunerFrontendLeaseTransitionTest.NativeFilter>(
                                        sdk.filters.first(),
                                    ).rejectClose = true
                            }
                        }
                }
            }
            check(session.onTune(TvContract.buildChannelUri(2L)))
            if (action == AfterDenial.REPLACE_DURING_INITIAL_DENIAL) {
                check(retryEntered.await(5, TimeUnit.SECONDS))
                check(session.onTune(TvContract.buildChannelUri(1L)))
                retryResume.countDown()
                owner.callControl(5_000L) { Unit }
                verifyRetryOutcome(session, action, attempts, owner)
                return
            }
            if (action == AfterDenial.ROLLBACK_FAILURE) {
                val sdk = checkNotNull(TunerFrontendLeaseTransitionTest.NativeTuner.current)
                owner.callControl(5_000L) {
                    check(ReflectionHelpers.getField<AtomicBoolean>(session, "releaseOnce").get())
                    check(ReflectionHelpers.getField<Any?>(session, "filterRetry") == null)
                    sdk.filters.forEach {
                        Shadow.extract<TunerFrontendLeaseTransitionTest.NativeFilter>(it).rejectClose = false
                    }
                }
                resume.countDown()
                old.releaseAndAwait()
                session.retryReleaseIfPending()
                check(owner.awaitTermination(5, TimeUnit.SECONDS))
                check(attempts.get() == 1)
                return
            }
            if (action == AfterDenial.INDEPENDENT) {
                check(owner.awaitTermination(5, TimeUnit.SECONDS))
                check(attempts.get() == 1)
                return
            }
            owner.callControl(5_000L) {
                check(attempts.get() == 1)
                val sdk = checkNotNull(TunerFrontendLeaseTransitionTest.NativeTuner.current)
                val filters = sdk.filters
                check(filters.isNotEmpty() && lastFilterIsTime(sdk))
                check(filters.all { Shadow.extract<TunerFrontendLeaseTransitionTest.NativeFilter>(it).closes == 1 })
                check(ReflectionHelpers.getField<ServiceKey?>(session, "currentService") == null)
            }
            if (action == AfterDenial.REPLACE) {
                check(session.onTune(TvContract.buildChannelUri(1L)))
                owner.callControl(5_000L) { check(attempts.get() == 2) }
            }
            if (action == AfterDenial.RELEASE) session.releaseAndAwait()
            if (action == AfterDenial.TIMEOUT) {
                check(owner.awaitTermination(5, TimeUnit.SECONDS))
                check(sectionReturnWaiterCount(old) == 0)
                check(attempts.get() == 1)
                return
            }
            if (action == AfterDenial.REPLACE_AFTER_TIMEOUT) replaceAfterQueuedTimeout(session, owner)
            resume.countDown()
            check(oldOwner.awaitTermination(5, TimeUnit.SECONDS))
            if (action == AfterDenial.RELEASE_DURING_REJECTED_RETRY) {
                check(retryEntered.await(5, TimeUnit.SECONDS))
                session.onRelease()
                retryResume.countDown()
                check(owner.awaitTermination(5, TimeUnit.SECONDS))
                check(attempts.get() == 2)
            } else if (replaceDuringRetry) {
                check(retryEntered.await(5, TimeUnit.SECONDS))
                check(session.onTune(TvContract.buildChannelUri(1L)))
                retryResume.countDown()
                if (action == AfterDenial.REPLACE_DURING_RETRY_SETUP_CLEANUP_FAILURE) {
                    owner.callControl(5_000L) {
                        check(ReflectionHelpers.getField<AtomicBoolean>(session, "releaseOnce").get())
                        check(attempts.get() == 2)
                        checkNotNull(TunerFrontendLeaseTransitionTest.NativeTuner.current).filters.forEach {
                            Shadow.extract<TunerFrontendLeaseTransitionTest.NativeFilter>(it).rejectClose = false
                        }
                    }
                } else {
                    owner.callControl(5_000L) {
                        check(attempts.get() == 3)
                        check(ReflectionHelpers.getField<ServiceKey>(session, "currentService") == ServiceKey(4, 2, 1))
                        if (action == AfterDenial.REPLACE_AFTER_RETRY_START_AND_PAT_STOP_FAILURE ||
                            action == AfterDenial.REPLACE_AFTER_RETRY_START_AND_STOP_FAILURE
                        ) {
                            check(failedTimeFilters.size == 2)
                            check(failedTimeFilters.all { it.closes == 1 })
                            check(failedTimeFilters.first().stopFailures == 1)
                            check(failedTimeFilters.last().startFailures == 1)
                        }
                    }
                }
            } else {
                verifyRetryOutcome(session, action, attempts, owner)
            }
            if (unknownNotifications != null) {
                org.robolectric.Shadows
                    .shadowOf(android.os.Looper.getMainLooper())
                    .idle()
                val expected = if (action == AfterDenial.RETRY_TUNE_REJECTED) 1 else 0
                check(unknownNotifications.get() == expected)
            }
        } finally {
            retryResume.countDown()
            resume.countDown()
            TunerFrontendLeaseTransitionTest.NativeTuner.onTuneRequest = null
            old.releaseAndAwait()
            session.releaseAndAwait()
        }
    }

    private fun countUnknownNotifications(session: MaleicacidLiveSession): AtomicInteger {
        val count = AtomicInteger()
        val type = Class.forName("android.media.tv.ITvInputSessionCallback")
        val callback =
            java.lang.reflect.Proxy.newProxyInstance(type.classLoader, arrayOf(type)) { _, method, arguments ->
                if (method.name == "onVideoUnavailable" &&
                    arguments?.firstOrNull() == android.media.tv.TvInputManager.VIDEO_UNAVAILABLE_REASON_UNKNOWN
                ) {
                    count.incrementAndGet()
                }
                null
            }
        ReflectionHelpers.setField(session, "mSessionCallback", callback)
        return count
    }

    private fun failTimeFilterStartAndStop(
        sdk: TunerFrontendLeaseTransitionTest.NativeTuner,
        before: Int,
        current: TunerFrontendLeaseTransitionTest.NativeFilter,
        patStop: Boolean,
    ): List<TunerFrontendLeaseTransitionTest.NativeFilter> {
        if (sdk.filters.size - before < 2) return emptyList()
        val previous =
            Shadow.extract<TunerFrontendLeaseTransitionTest.NativeFilter>(
                sdk.filters[sdk.filters.lastIndex - 1],
            )
        return if ((previous.configuration as TsFilterConfiguration).tpid == TsPid.TDT.value) {
            // 二つ目の時刻Filterの開始に失敗させ、開始済みの一つ目の停止だけを拒否する。
            val stopped =
                if (patStop) {
                    Shadow.extract<TunerFrontendLeaseTransitionTest.NativeFilter>(sdk.filters[before])
                } else {
                    previous
                }
            stopped.rejectStop = true
            current.rejectStart = true
            listOf(stopped, current)
        } else {
            emptyList()
        }
    }

    private fun replaceAfterQueuedTimeout(
        session: MaleicacidLiveSession,
        owner: LifecycleSerialExecutor,
    ) {
        val wait = ReflectionHelpers.getField<java.util.concurrent.CompletableFuture<*>>(session, "filterRetry")
        val paused = CountDownLatch(1)
        val resume = CountDownLatch(1)
        owner.executeControl {
            paused.countDown()
            check(resume.await(5, TimeUnit.SECONDS))
        }
        try {
            check(paused.await(5, TimeUnit.SECONDS))
            // TIMEOUT側で実際の期限を別に検査し、ここでは期限通知のキュー順だけを固定する。
            check(wait.completeExceptionally(java.util.concurrent.TimeoutException()))
            check(session.onTune(TvContract.buildChannelUri(1L)))
        } finally {
            resume.countDown()
        }
    }

    private fun lastFilterIsTime(sdk: TunerFrontendLeaseTransitionTest.NativeTuner): Boolean {
        val last = Shadow.extract<TunerFrontendLeaseTransitionTest.NativeFilter>(sdk.filters.last())
        return (last.configuration as TsFilterConfiguration).tpid == TsPid.TDT.value
    }

    private fun verifyRetryOutcome(
        session: MaleicacidLiveSession,
        action: AfterDenial,
        attempts: AtomicInteger,
        owner: LifecycleSerialExecutor,
    ) {
        if (action in setOf(AfterDenial.RELEASE, AfterDenial.DENY_AGAIN, AfterDenial.RETRY_TUNE_REJECTED)) {
            check(owner.awaitTermination(5, TimeUnit.SECONDS))
            check(attempts.get() == if (action == AfterDenial.RELEASE) 1 else 2)
        } else {
            owner.callControl(5_000L) {
                check(attempts.get() == 2)
                val key = if (action == AfterDenial.RETRY) ServiceKey(4, 1, 2) else ServiceKey(4, 2, 1)
                check(ReflectionHelpers.getField<ServiceKey>(session, "currentService") == key)
            }
        }
    }

    private fun verifyRejectedServicePublication(
        session: MaleicacidLiveSession,
        provider: ChannelOnlyProvider,
    ) {
        val snapshot = snapshotForBothStations()
        val key = ServiceKey(4, 1, 2)
        val facts = snapshot.semanticFactsByServiceKey.getValue(key)
        val invalid = facts.copy(smd = facts.smd.copy(semanticState = SmdSemanticState.UNDEFINED_BROADCAST_CLASS))
        val pending = facts.copy(missingComponents = listOf("SDT"))
        val window =
            snapshot.programs.events.single { it.serviceKey == key }.let {
                AribEpgUpdateWindow(
                    serviceKey = key,
                    windowStartMillis = it.startTimeMillis,
                    windowEndMillis = it.startTimeMillis + it.durationMillis,
                    validProgramStableIdentities = listOf(checkNotNull(it.stableIdentity)),
                    deletionAuthoritative = true,
                )
            }
        for ((i, rejected) in listOf(facts.copy(serviceType = 0xff), invalid, pending, facts).withIndex()) {
            val current = snapshot.semanticFactsByServiceKey + (key to rejected)
            // 別TSの番組変更により、各snapshotで実際に公開が起きることも確認する。
            val events = snapshot.programs.events.map { if (it.serviceKey == key) it else it.copy(title = "新番組$i") }
            val programs =
                snapshot.programs.copy(
                    semanticFactsByServiceKey = current,
                    events = events,
                    updateWindows = listOf(window),
                )
            ReflectionHelpers.setField(
                session,
                "latestLiveSnapshot",
                snapshot.copy(semanticFactsByServiceKey = current, programs = programs),
            )
            provider.writtenChannelIds.clear()
            val obsoleteBefore = provider.obsoleteQueries
            publishFixtureSnapshot(session)
            awaitLivePublication()
            if (rejected == facts) {
                check(provider.writtenChannelIds.sorted() == listOf(1L, 2L))
                check(provider.obsoleteQueries == obsoleteBefore + 1)
            } else {
                check(provider.writtenChannelIds == listOf(1L))
                check(provider.obsoleteQueries == obsoleteBefore)
            }
        }
    }

    private fun verifyVideoUpdatePreservesSchedule(
        session: MaleicacidLiveSession,
        provider: ChannelOnlyProvider,
    ) {
        provider.trackProgramRows = true
        val queriesBeforeFull = provider.obsoleteQueries
        val snapshot = snapshotForBothStations()
        val key = ServiceKey(4, 1, 2)
        val now = System.currentTimeMillis()
        val present =
            snapshot.programs.events
                .single { it.serviceKey == key }
                .copy(startTimeMillis = now - 5_000L)
        val schedule =
            present.copy(
                eventId = 103,
                stableIdentity = ProviderDataBridge.buildProgramKey(key, 103),
                startTimeMillis = now + 60_000L,
                source = present.source.copy(tableId = 0x50),
            )
        val window =
            AribEpgUpdateWindow(
                serviceKey = key,
                windowStartMillis = present.startTimeMillis,
                windowEndMillis = present.startTimeMillis + present.durationMillis,
                validProgramStableIdentities = listOf(checkNotNull(present.stableIdentity)),
                deletionAuthoritative = true,
            )
        val programs = snapshot.programs.copy(events = listOf(present, schedule), updateWindows = listOf(window))
        ReflectionHelpers.setField(session, "latestLiveSnapshot", snapshot.copy(programs = programs))
        publishFixtureSnapshot(session)
        awaitLivePublication()
        check(provider.obsoleteQueries > queriesBeforeFull)
        val queriesBeforeVideo = provider.obsoleteQueries
        val channelsBeforeVideo = provider.writtenChannelIds.toList()
        val rowsBeforeVideo = provider.programRows.mapValues { ContentValues(it.value) }
        val presentId =
            rowsBeforeVideo.entries
                .single {
                    it.value.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID) == present.eventId
                }.key
        check(rowsBeforeVideo.values.any { it.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID) == schedule.eventId })
        val signature = AvPlaybackSignature(key, null, TsPid(0x101), 0x1b, null, null, true, false)
        ReflectionHelpers.setField(session, "playbackState", PlaybackStartState.Started(signature, 7L))
        val video = PlaybackPipeline.VideoFormatInfo(0x1b, "video/avc", 1920, 1080)
        ReflectionHelpers.callInstanceMethod<Unit>(
            session,
            "updateCurrentProgramVideoMetadata",
            ClassParameter.from(Long::class.javaPrimitiveType, 7L),
            ClassParameter.from(PlaybackPipeline.VideoFormatInfo::class.java, video),
        )
        awaitLivePublication()
        val updatedPresent =
            ContentValues(rowsBeforeVideo.getValue(presentId)).apply {
                put(TvContract.Programs.COLUMN_VIDEO_WIDTH, video.width)
                put(TvContract.Programs.COLUMN_VIDEO_HEIGHT, video.height)
            }
        check(provider.writtenChannelIds == channelsBeforeVideo)
        check(provider.programRows == rowsBeforeVideo + (presentId to updatedPresent))
        check(provider.obsoleteQueries == queriesBeforeVideo)

        verifyReusedEventIdentity(session, provider, present, snapshot.copy(programs = programs))
    }

    private fun verifyReusedEventIdentity(
        session: MaleicacidLiveSession,
        provider: ChannelOnlyProvider,
        present: AribEvent,
        snapshot: LivePlaybackSnapshot,
    ) {
        // 同じ実測値を保持したまま event_id が別の放送回に再利用された場合も、
        // ownerとworkerの両snapshotが新しい回なら実測時の開始時刻との照合が必要。
        val reused = present.copy(startTimeMillis = present.startTimeMillis + TimeUnit.DAYS.toMillis(2))
        val newPrograms = snapshot.programs.copy(events = listOf(reused), updateWindows = emptyList())
        ReflectionHelpers.setField(session, "latestLiveSnapshot", snapshot.copy(programs = newPrograms))
        publishFixtureSnapshot(session)
        awaitLivePublication()
        val reusedRow =
            provider.programRows.values.single {
                it.getAsLong(TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS) == reused.startTimeMillis
            }
        check(reusedRow.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID) == present.eventId)
        check(reusedRow.getAsInteger(TvContract.Programs.COLUMN_VIDEO_WIDTH) == null)
        check(reusedRow.getAsInteger(TvContract.Programs.COLUMN_VIDEO_HEIGHT) == null)
    }
}

// JNIをロードするSI shadow構成はforkEveryによる独立JVMの単位に分ける。
@RunWith(RobolectricTestRunner::class)
@Config(
    sdk = [35],
    shadows = [
        TunerFrontendLeaseTransitionTest.NativeTuner::class,
        TunerFrontendLeaseTransitionTest.NativeFilter::class,
        TunerFrontendLeaseTransitionTest.NativeTrm::class,
        TunerFrontendLeaseTransitionTest.SiEngineBoundary::class,
    ],
)
class LiveDeferredPublicationRetuneTest {
    @Test(timeout = 30_000)
    fun deferredPublicationCanRetuneWhileOldSnapshotIsBlocked() {
        val context = RuntimeEnvironment.getApplication()
        val inputId = "deferred-publication"
        val provider = ChannelOnlyProvider(inputId).apply { trackProgramRows = true }
        provider.attachInfo(context, ProviderInfo().apply { authority = TvContract.AUTHORITY })
        ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
        val session = MaleicacidLiveSession(context, context, inputId, inputId)
        val owner = ReflectionHelpers.getField<LifecycleSerialExecutor>(session, "sessionExecutor")
        val controller = ReflectionHelpers.getField<TunerController>(session, "tunerController")
        val engine = ReflectionHelpers.getField<AribSiEngine>(session, "aribSiEngine")
        val si = Shadow.extract<TunerFrontendLeaseTransitionTest.SiEngineBoundary>(engine)
        val entered = CountDownLatch(1)
        val resume = CountDownLatch(1)
        val native = TunerFrontendLeaseTransitionTest.NativeTuner
        val old = publicationSnapshotForStation(ServiceKey(4, 2, 1))
        val fresh = publicationSnapshotForStation(ServiceKey(4, 1, 2))
        si.liveSnapshot = old.copy(programs = old.programs.copy(events = emptyList()))
        native.successfulTunes = true
        try {
            check(session.onTune(TvContract.buildChannelUri(1L)))
            owner.callControl(5_000L) {
                check(ReflectionHelpers.getField<ServiceKey>(session, "currentService") == ServiceKey(4, 2, 1))
            }
            awaitLivePublication()
            check(provider.writtenChannelIds.isEmpty())

            // 実ControllerのSI受理通知からSession→公開workerへ進め、全量読出しだけを停止する。
            si.liveSnapshot = old
            si.beforePublicationRead = { snapshot ->
                if (snapshot === old) {
                    entered.countDown()
                    check(resume.await(10, TimeUnit.SECONDS))
                }
            }
            val oldGeneration = controller.currentGeneration()
            controller.onSection(TsPid.NIT, byteArrayOf(0x41), oldGeneration)
            check(entered.await(5, TimeUnit.SECONDS))

            si.liveSnapshot = fresh
            check(session.onTune(TvContract.buildChannelUri(2L)))
            // 停止解除前の実SDK受付と選局世代の成立を検査する。Sessionの状態は変更しない。
            owner.callControl(5_000L) {
                check(ReflectionHelpers.getField<ServiceKey>(session, "currentService") == ServiceKey(4, 1, 2))
                check(checkNotNull(native.current).requested.size == 2)
                val generation = controller.currentGeneration()
                check(generation != oldGeneration)
                check(ReflectionHelpers.getField<Long>(session, "currentGeneration") == generation)
                check(provider.writtenChannelIds.isEmpty())
            }
            resume.countDown()
            awaitLivePublication()
            check(provider.writtenChannelIds.isNotEmpty() && provider.writtenChannelIds.all { it == 2L })
            val event = fresh.programs.events.single()
            check(
                provider.programRows.values
                    .single()
                    .getAsInteger(TvContract.Programs.COLUMN_EVENT_ID) == event.eventId,
            )
        } finally {
            resume.countDown()
            session.releaseAndAwait()
        }
    }

    private fun publicationSnapshotForStation(key: ServiceKey): LivePlaybackSnapshot {
        val full = snapshotForBothStations()
        val snapshot =
            full.copy(
                programs = full.programs.copy(events = full.programs.events.filter { it.serviceKey == key }),
                services = full.services.map { it.copy(serviceKey = key) },
            )
        check(
            com.maleicacid.tvinput.aribsi.ServicePolicyEvaluator
                .evaluateLive(snapshot, key)
                .registrationReady,
        )
        return snapshot
    }
}

@Suppress("LongMethod")
private fun snapshotForBothStations(): LivePlaybackSnapshot {
    val key = ServiceKey(4, 1, 2)
    val otherKey = ServiceKey(4, 2, 1)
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
    val factsByService = mapOf(key to facts, otherKey to facts.copy(serviceKey = otherKey))
    val events =
        (1..2).map { id ->
            val eventKey = if (id == 1) otherKey else key
            AribEvent(
                serviceKey = eventKey,
                stableIdentity = ProviderDataBridge.buildProgramKey(eventKey, 100 + id),
                eventId = 100 + id,
                startTimeMillis = 1_700_000_000_000L,
                durationMillis = 60_000L,
                title = "局$id の番組",
                description = "現在番組",
                source = AribProgramSource(tableId = if (id == 1) 0x4f else 0x4e),
            )
        }
    val programs =
        ProgramPublishSnapshot(
            discoveryProfile = SiDiscoveryProfile.ISDB_T,
            ingestSequence = 1L,
            events = events,
            updateWindows = emptyList(),
            semanticFactsByServiceKey = factsByService,
            descriptorDiagnostics = emptyList(),
            parserDiagnostics = emptyList(),
        )
    return LivePlaybackSnapshot(
        programs = programs,
        ingestSequence = 1L,
        services = listOf(AribService(key, "局2", serviceType = 1, streams = listOf(video))),
        caMetadata = emptyList(),
        pmtPids = emptyMap(),
        catEmmPids = emptyList(),
        semanticFactsByServiceKey = factsByService,
        descriptorDiagnostics = emptyList(),
        parserDiagnostics = emptyList(),
    )
}

private class ChannelOnlyProvider(
    private val inputId: String,
    private val secondKey: ServiceKey = ServiceKey(4, 1, 2),
    private val satelliteBand: String? = null,
) : ContentProvider() {
    val channelReads = AtomicInteger()
    val writtenChannelIds = mutableListOf<Long>()
    val writtenProgramEventIds = mutableListOf<Int>()
    val intervals = mutableListOf<Pair<Int, Long>>()
    var recordIntervals = false
    var retainOldProgram = false
    var trackBatchRows = false
    var trackProgramRows = false
    var programRatingSatellite = false
    var secondChannelKey = secondKey
    val programRows = mutableMapOf<Long, ContentValues>()
    val previewRanges = mutableListOf<Pair<Long, Long>>()
    val batchRows = mutableMapOf<Long, ByteArray>()
    var beforeBatch: (Int) -> Unit = {}

    override fun applyBatch(operations: ArrayList<ContentProviderOperation>): Array<ContentProviderResult> {
        beforeBatch(operations.size)
        return super.applyBatch(operations)
    }

    var saved: ContentValues? = null
    var retainCurrentRating = false
    var notifyProgramWrites = false
    var ratingRow: ContentValues? = null
    val ranges = mutableListOf<Long>()
    var beforeProgramQuery: () -> Unit = {}
    var beforeInsert: () -> Unit = {}
    var beforeDelete: () -> Unit = {}
    var obsoleteQueries = 0
    var lastVideoWidth: Int? = null
    val videoWidthsByEvent = mutableMapOf<Int, Int?>()

    override fun onCreate() = true

    // Providerのクエリ種類ごとの応答を同一の試験記録で照合する。
    @Suppress("LongMethod", "CyclomaticComplexMethod", "NestedBlockDepth", "ReturnCount")
    override fun query(
        uri: Uri,
        projection: Array<out String>?,
        selection: String?,
        selectionArgs: Array<out String>?,
        sortOrder: String?,
    ): Cursor {
        if (uri.pathSegments.firstOrNull() != "channel") {
            beforeProgramQuery()
            if (retainCurrentRating && projection?.contains(TvContract.Programs.COLUMN_CONTENT_RATING) == true) {
                return MatrixCursor(projection.toList().toTypedArray()).apply {
                    ratingRow?.let { row ->
                        addRow(
                            projection
                                .map { if (it == TvContract.Programs._ID) 1001L else row.get(it) }
                                .toTypedArray(),
                        )
                    }
                }
            }
            if (projection?.toList() ==
                listOf(
                    TvContract.Programs._ID,
                    TvContract.Programs.COLUMN_PACKAGE_NAME,
                    TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA,
                )
            ) {
                obsoleteQueries++
                requireNotNull(uri.getQueryParameter("start_time"))
                requireNotNull(uri.getQueryParameter("end_time"))
                if (trackProgramRows) {
                    val end = requireNotNull(uri.getQueryParameter("end_time")).toLong()
                    ranges += (end - 1_700_000_000_000L) / 60_000L
                }
                if (trackBatchRows) {
                    return MatrixCursor(projection.toList().toTypedArray()).apply {
                        batchRows.forEach { (id, bytes) ->
                            addRow(arrayOf<Any?>(id, RuntimeEnvironment.getApplication().packageName, bytes))
                        }
                    }
                }
                if (retainOldProgram) {
                    val start = requireNotNull(uri.getQueryParameter("start_time")).toLong()
                    val end = requireNotNull(uri.getQueryParameter("end_time")).toLong()
                    ranges += (end - 1_700_000_000_000L) / 60_000L
                    return MatrixCursor(projection.toList().toTypedArray()).apply {
                        val program = saved
                        if (program != null &&
                            program.getAsLong(TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS) < end &&
                            program.getAsLong(TvContract.Programs.COLUMN_END_TIME_UTC_MILLIS) > start
                        ) {
                            addRow(
                                arrayOf<Any?>(
                                    1002L,
                                    RuntimeEnvironment.getApplication().packageName,
                                    program.getAsByteArray(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA),
                                ),
                            )
                        }
                    }
                }
            }
            if (trackProgramRows) return queryProgramRows(uri, checkNotNull(projection), sortOrder)
            return MatrixCursor(checkNotNull(projection).toList().toTypedArray())
        }
        channelReads.incrementAndGet()
        return MatrixCursor(checkNotNull(projection).toList().toTypedArray()).apply {
            val ids =
                uri.lastPathSegment?.toLongOrNull()?.let {
                    listOf(it).filter { id -> id in 1L..2L }
                } ?: listOf(1L, 2L)
            ids.forEach { id ->
                val key = if (id == 1L) ServiceKey(4, 2, 1) else secondChannelKey
                val channel =
                    ChannelRecord(
                        key,
                        1,
                        id.toString(),
                        "局$id",
                        FrequencyHz(
                            when {
                                id != 2L || satelliteBand == null -> 473_142_857L
                                satelliteBand == "110CS" -> 1_613_000_000L
                                else -> 1_318_000_000L
                            },
                        ),
                        deliverySystem =
                            if (id == 2L &&
                                satelliteBand != null
                            ) {
                                ChannelRecord.DELIVERY_SYSTEM_ISDB_S
                            } else {
                                ChannelRecord.DELIVERY_SYSTEM_ISDB_T
                            },
                        satelliteBand = satelliteBand.takeIf { id == 2L },
                        casFactsCanonicalJson = testCasFacts(false),
                    )
                val payload =
                    (ProviderDataBridge.buildChannelProviderData(channel) as ProviderDataBridge.Success).bytes
                val values =
                    mapOf(
                        TvContract.Channels._ID to id,
                        TvContract.Channels.COLUMN_INPUT_ID to inputId,
                        TvContract.Channels.COLUMN_TYPE to
                            TvContract.Channels.TYPE_ISDB_S.takeIf { programRatingSatellite },
                        TvContract.Channels.COLUMN_ORIGINAL_NETWORK_ID to key.originalNetworkId,
                        TvContract.Channels.COLUMN_TRANSPORT_STREAM_ID to key.transportStreamId,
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

    private fun queryProgramRows(
        uri: Uri,
        projection: Array<out String>,
        sortOrder: String?,
    ): Cursor =
        MatrixCursor(projection.toList().toTypedArray()).apply {
            val start = uri.getQueryParameter("start_time")?.toLongOrNull() ?: Long.MIN_VALUE
            val end = uri.getQueryParameter("end_time")?.toLongOrNull() ?: Long.MAX_VALUE
            val channelId = uri.getQueryParameter("channel")?.toLongOrNull()
            if (TvContract.Programs.COLUMN_PACKAGE_NAME in projection &&
                TvContract.Programs.COLUMN_CONTENT_RATING in projection
            ) {
                previewRanges += start to end
            }
            val rows =
                if (sortOrder?.startsWith(TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS) == true) {
                    programRows.entries.sortedWith(
                        compareByDescending<Map.Entry<Long, ContentValues>> {
                            it.value.getAsLong(TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS)
                        }.thenBy { it.value.getAsLong(TvContract.Programs.COLUMN_END_TIME_UTC_MILLIS) }
                            .thenByDescending { it.key },
                    )
                } else {
                    programRows.entries
                }
            rows.forEach { (id, program) ->
                if (channelId != null && program.getAsLong(TvContract.Programs.COLUMN_CHANNEL_ID) != channelId) {
                    return@forEach
                }
                if (start >= program.getAsLong(TvContract.Programs.COLUMN_END_TIME_UTC_MILLIS) ||
                    end <= program.getAsLong(TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS)
                ) {
                    return@forEach
                }
                val row =
                    ContentValues(program).apply {
                        put(TvContract.Programs._ID, id)
                        val owner = getAsString(TvContract.Programs.COLUMN_PACKAGE_NAME)
                        put(TvContract.Programs.COLUMN_PACKAGE_NAME, owner ?: checkNotNull(context).packageName)
                    }
                addRow(projection.map(row::get).toTypedArray())
            }
        }

    override fun getType(uri: Uri): String? = null

    override fun insert(
        uri: Uri,
        values: ContentValues?,
    ): Uri? {
        beforeInsert()
        val program = checkNotNull(values)
        if (retainOldProgram && program.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID) in setOf(103, 105)) {
            saved = ContentValues(program)
        }
        if (retainCurrentRating && ratingRow == null) ratingRow = ContentValues(program)
        writtenChannelIds += program.getAsLong(TvContract.Programs.COLUMN_CHANNEL_ID)
        program.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID)?.let(writtenProgramEventIds::add)
        if (recordIntervals) {
            val duration =
                program.getAsLong(TvContract.Programs.COLUMN_END_TIME_UTC_MILLIS) -
                    program.getAsLong(TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS)
            intervals += program.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID) to duration
        }
        lastVideoWidth = program.getAsInteger(TvContract.Programs.COLUMN_VIDEO_WIDTH)
        videoWidthsByEvent[program.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID)] = lastVideoWidth
        val next = 1000L + writtenChannelIds.size
        val id = if (trackProgramRows) maxOf(next, (programRows.keys.maxOrNull() ?: 1000L) + 1L) else next
        if (trackProgramRows) programRows[id] = ContentValues(program)
        if (trackBatchRows) {
            batchRows[id] = checkNotNull(program.getAsByteArray(TvContract.Programs.COLUMN_INTERNAL_PROVIDER_DATA))
        }
        return ContentUris.withAppendedId(TvContract.Programs.CONTENT_URI, id).also { programUri ->
            if (notifyProgramWrites) requireNotNull(context).contentResolver.notifyChange(programUri, null)
        }
    }

    override fun update(
        uri: Uri,
        values: ContentValues?,
        selection: String?,
        selectionArgs: Array<out String>?,
    ): Int {
        check(trackProgramRows) { "現在局の新規Programだけを書き込むはずです" }
        val stored = programRows.getValue(ContentUris.parseId(uri))
        stored.putAll(checkNotNull(values))
        stored.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID)?.let(writtenProgramEventIds::add)
        return 1
    }

    override fun delete(
        uri: Uri,
        selection: String?,
        selectionArgs: Array<out String>?,
    ): Int {
        val tracked =
            if (trackProgramRows) {
                programRows
            } else if (trackBatchRows) {
                batchRows
            } else {
                null
            }
        if (tracked != null) {
            beforeDelete()
            return if (tracked.remove(ContentUris.parseId(uri)) != null) 1 else 0
        }
        check(retainOldProgram && uri.lastPathSegment == "1002")
        beforeDelete()
        saved = null
        return 1
    }
}

internal fun awaitLivePublication() {
    val worker =
        ReflectionHelpers.getStaticField<ExecutorService>(LiveProgramPublisher::class.java, "worker")
    worker.submit {}.get(10, TimeUnit.SECONDS)
}

internal fun MaleicacidLiveSession.releaseAndAwait() {
    val executor = ReflectionHelpers.getField<LifecycleSerialExecutor>(this, "sessionExecutor")
    onRelease()
    check(executor.awaitTermination(5, TimeUnit.SECONDS))
}
