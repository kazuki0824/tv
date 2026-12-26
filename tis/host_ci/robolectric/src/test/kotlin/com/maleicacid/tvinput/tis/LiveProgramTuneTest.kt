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
import android.media.tv.tuner.filter.TsFilterConfiguration
import android.net.Uri
import android.util.Log
import com.maleicacid.tvinput.aribsi.AribElementaryStream
import com.maleicacid.tvinput.aribsi.AribEpgUpdateWindow
import com.maleicacid.tvinput.aribsi.AribEvent
import com.maleicacid.tvinput.aribsi.AribParentalRating
import com.maleicacid.tvinput.aribsi.AribProgramSource
import com.maleicacid.tvinput.aribsi.AribRatingMapper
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
import com.maleicacid.tvinput.common.LogTags
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.common.TsPid
import com.maleicacid.tvinput.db.ChannelRecord
import com.maleicacid.tvinput.db.ProgramRecord
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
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

    @Test(timeout = 30_000)
    fun deferredPublicationCanRetuneWhileOldSnapshotIsBlocked() {
        val context = RuntimeEnvironment.getApplication()
        val inputId = "deferred-publication"
        val provider = ChannelOnlyProvider(inputId)
        provider.attachInfo(context, ProviderInfo().apply { authority = TvContract.AUTHORITY })
        ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
        val session = MaleicacidLiveSession(context, context, inputId, inputId)
        val owner = ReflectionHelpers.getField<LifecycleSerialExecutor>(session, "sessionExecutor")
        val publisher = ReflectionHelpers.getField<LiveProgramPublisher>(session, "programPublisher")
        val entered = CountDownLatch(1)
        val resume = CountDownLatch(1)
        val snapshot = snapshotForBothStations()
        val key = ServiceKey(4, 1, 2)
        try {
            owner.callControl(5_000L) {
                ReflectionHelpers.setField(session, "currentService", key)
                ReflectionHelpers.setField(session, "currentGeneration", 1L)
                ReflectionHelpers.setField(session, "latestLiveSnapshot", snapshot)
                val read: () -> LivePlaybackSnapshot = {
                    entered.countDown()
                    check(resume.await(10, TimeUnit.SECONDS))
                    snapshot
                }
                ReflectionHelpers.callInstanceMethod<Unit>(
                    session,
                    "requestProgramPublication",
                    ClassParameter.from(Set::class.java, null),
                    ClassParameter.from(Function0::class.java, read),
                )
            }
            check(entered.await(5, TimeUnit.SECONDS))
            owner.callControl(5_000L) {
                publisher.reset()
                ReflectionHelpers.setField(session, "currentGeneration", 2L)
                val fresh = snapshot.copy(programs = snapshot.programs.copy(events = emptyList()))
                ReflectionHelpers.setField(session, "latestLiveSnapshot", fresh)
                publishFixtureSnapshot(session)
            }
            resume.countDown()
            awaitLivePublication()
            check(provider.writtenChannelIds.isEmpty())
        } finally {
            resume.countDown()
            session.releaseAndAwait()
        }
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
        val entered = CountDownLatch(1)
        val resume = CountDownLatch(1)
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
        } finally {
            resume.countDown()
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
        verifyPublicationRating(RatingPublication.NEW_PROGRAM, blockRated = true)
        verifyUnrelatedProviderNotificationWithParentalControlsDisabled()
        for (replacement in RatingReplacement.entries) {
            for (blockRated in listOf(false, true)) {
                verifyPublicationRating(RatingPublication.COMPLETE, replacement, blockRated)
            }
        }
    }

    private enum class RatingPublication { COMPLETE, PARTIAL, UNKNOWN, VIDEO, FULL_QUEUE, NEW_PROGRAM }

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
        val application = RuntimeEnvironment.getApplication()
        val provider =
            ChannelOnlyProvider("rating").apply {
                retainCurrentRating = true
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
        val manager =
            TvInputManager(
                object : ITvInputManager.Default() {
                    override fun getTvInputList(userId: Int): List<android.media.tv.TvInputInfo> = emptyList()

                    override fun isParentalControlsEnabled(userId: Int) = true

                    override fun isRatingBlocked(
                        rating: String,
                        userId: Int,
                    ) = if (blockRated) {
                        TvContentRating.unflattenFromString(rating)?.mainRating == "ISDB_12"
                    } else {
                        rating == TvContentRating.UNRATED.flattenToString()
                    }
                },
                0,
            )
        val context =
            object : ContextWrapper(application) {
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
            owner.callControl(5_000L) {
                val full = snapshotForBothStations()
                val sample = full.programs.events.single { it.serviceKey == key }
                val now = System.currentTimeMillis()
                val event =
                    sample.copy(
                        startTimeMillis = now - 1_000L,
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
                mapOf(firstKey to firstFormat),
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
            publisher.submit(
                initial.copy(video = initial.video + (secondKey to secondFormat), videoKeys = setOf(secondKey)),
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
                a.submit(
                    mixed.copy(
                        videoKeys = setOf(ownIdentity),
                        video = mapOf(ownIdentity to PlaybackPipeline.VideoFormatInfo(0x1b, "video/avc", 1920, 1080)),
                    ),
                )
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
    fun coalescedVersionRetainsUnpublishedDeletionWindow() {
        verifyBounds(DeletionQueueMode.SERIAL)
        verifyBounds(DeletionQueueMode.COALESCED)
        verifyBounds(DeletionQueueMode.COALESCED, partial = true)
        verifyBounds(DeletionQueueMode.COALESCED, empty = true)
        verifyBounds(DeletionQueueMode.COALESCED, partial = true, publishPartial = true)
        verifySeparateDeletionWindows()
        verifySeparateDeletionWindows(bounded = true)
        verifyBounds(DeletionQueueMode.COALESCED, failFirstC = true)
        verifyBounds(DeletionQueueMode.REPLAY_COMMITTED)
        verifyBounds(DeletionQueueMode.IN_FLIGHT)
    }

    // 保留・公開と削除後の同じProvider行を一続きで確認する。
    @Suppress("LongMethod")
    private fun verifySeparateDeletionWindows(bounded: Boolean = false) {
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
            val windows = if (bounded) limit + 2 else 2
            for (index in 0 until windows) {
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
                publisher.submit(
                    input.copy(
                        snapshot =
                            input.snapshot.copy(
                                events = emptyList(),
                                updateWindows = listOf(window),
                                eitInstances = listOf(instance),
                                authoritativeProgramKeysByService = mapOf(key to emptySet()),
                            ),
                    ),
                )
            }
            val coverage = ReflectionHelpers.getField<Set<*>>(publisher, "deletionCoverage")
            check(coverage.size == minOf(limit, windows))
            startPublish.countDown()
            awaitLivePublication()
            val ranges = (maxOf(0, windows - limit) until windows).map { it * 120L + 60L }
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

    private enum class DeletionQueueMode { SERIAL, COALESCED, REPLAY_COMMITTED, IN_FLIGHT }

    private fun verifyCommittedDeletionSkipped(
        publisher: LiveProgramPublisher,
        provider: ChannelOnlyProvider,
        dirty: AtomicBoolean,
        submit: (Int, Int, Int) -> Unit,
    ) {
        check(provider.saved == null)
        dirty.set(true)
        submit(2, 15, 20)
        awaitLivePublication()
        submit(2, 15, 20)
        awaitLivePublication()
        check(ReflectionHelpers.getField<Set<*>>(publisher, "deletionCoverage").isEmpty())
        dirty.set(true)
        submit(3, 16, 20)
        awaitLivePublication()
        check(provider.ranges.last() == 20L)
    }

    // 完成・不完全版と削除範囲を同じ試験時系列で照合する。
    @Suppress("CyclomaticComplexMethod")
    private fun verifyBounds(
        queueMode: DeletionQueueMode,
        partial: Boolean = false,
        empty: Boolean = false,
        publishPartial: Boolean = false,
        failFirstC: Boolean = false,
    ) {
        val context = RuntimeEnvironment.getApplication()
        val provider = ChannelOnlyProvider("window").apply { retainOldProgram = true }
        provider.attachInfo(context, ProviderInfo().apply { authority = TvContract.AUTHORITY })
        ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
        val dirty = AtomicBoolean()
        val publisher = LiveProgramPublisher(context, "window", AtomicBoolean(), dirty)
        val policy =
            com.maleicacid.tvinput.aribsi
                .EpgPublicationPolicy()
        val full = snapshotForBothStations()
        val key = ServiceKey(4, 1, 2)
        val facts =
            mapOf(
                key to full.semanticFactsByServiceKey.getValue(key).copy(eitLayerFlags = 4, eitPresentFollowing = true),
            )
        val start = 1_700_000_000_000L
        val ends = mutableListOf<Long>()

        val sample = full.programs.events.single { it.serviceKey == key }

        fun submitVersion(
            v: Int,
            split: Int,
            end: Int,
            complete: Boolean = true,
        ) {
            val source = AribProgramSource(tableId = 0x4e, version = v, lastSectionNumber = 1)
            val events =
                if (empty && v != 1) {
                    emptyList()
                } else {
                    val following =
                        when {
                            v == 1 -> 103
                            queueMode == DeletionQueueMode.IN_FLIGHT && v == 3 -> 106
                            else -> 104
                        }
                    buildList {
                        add(windowEvent(sample, source, 102, start, 0 until split))
                        if (complete) {
                            add(windowEvent(sample, source.copy(sectionNumber = 1), following, start, split until end))
                        }
                    }
                }
            val instances =
                listOf(
                    com.maleicacid.tvinput.aribsi.EitInstanceState(
                        key,
                        0x4e,
                        v,
                        true,
                        1,
                        if (complete) listOf(0, 1) else listOf(0),
                        if (complete) emptyList() else listOf(1),
                        if (complete) listOf(0, 1) else listOf(0),
                        complete,
                        false,
                    ),
                )
            val data = policy.project(SiDiscoveryProfile.ISDB_T, events, instances, facts)
            ends += data.windows.singleOrNull()?.let { (it.windowEndMillis - start) / 60_000 } ?: -1L
            val snap =
                full.programs.copy(
                    ingestSequence = v.toLong(),
                    events = data.events,
                    updateWindows = data.windows,
                    semanticFactsByServiceKey = facts,
                    eitInstances = instances,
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
                ),
            )
        }
        val resume = CountDownLatch(1)
        try {
            submitVersion(1, 30, 60)
            awaitLivePublication()
            check(provider.saved != null) { "Aの次番組の保存失敗 rows=${provider.writtenChannelIds} ranges=${provider.ranges}" }
            if (queueMode == DeletionQueueMode.COALESCED) pauseProgramPublication(resume)
            if (queueMode == DeletionQueueMode.IN_FLIGHT) {
                return verifyInFlightDeletion(provider, resume) { v, split, end -> submitVersion(v, split, end) }
            }
            submitVersion(2, 15, 20)
            if (queueMode != DeletionQueueMode.COALESCED) awaitLivePublication()
            if (queueMode == DeletionQueueMode.REPLAY_COMMITTED) {
                return verifyCommittedDeletionSkipped(publisher, provider, dirty) { v, split, end ->
                    submitVersion(v, split, end)
                }
            }
            if (partial) {
                submitVersion(3, 16, 20, complete = false)
                if (publishPartial) {
                    resume.countDown()
                    awaitLivePublication()
                    check(provider.saved != null)
                }
            }
            if (failFirstC) failNextProgramBatch(provider)
            submitVersion(3, 16, 20)
            resume.countDown()
            awaitLivePublication()
            if (failFirstC) check(provider.saved != null)
            submitVersion(3, 16, 20)
            awaitLivePublication()
            checkBoundsResult(ends, partial, empty, provider.saved)
        } finally {
            resume.countDown()
            publisher.reset()
        }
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

    private fun verifyInFlightDeletion(
        provider: ChannelOnlyProvider,
        resume: CountDownLatch,
        submit: (Int, Int, Int) -> Unit,
    ) {
        val entered = CountDownLatch(1)
        provider.beforeProgramQuery = {
            entered.countDown()
            check(resume.await(10, TimeUnit.SECONDS))
        }
        submit(2, 15, 20)
        check(entered.await(5, TimeUnit.SECONDS))
        submit(3, 16, 20)
        resume.countDown()
        awaitLivePublication()
        check(provider.saved == null)
        check(provider.ranges.takeLast(2) == listOf(60L, 20L))
    }

    private fun pauseProgramPublication(resume: CountDownLatch) {
        val worker = ReflectionHelpers.getStaticField<ExecutorService>(LiveProgramPublisher::class.java, "worker")
        val blocked = CountDownLatch(1)
        worker.execute {
            blocked.countDown()
            check(resume.await(10, TimeUnit.SECONDS))
        }
        check(blocked.await(5, TimeUnit.SECONDS))
    }

    private fun checkBoundsResult(
        ends: List<Long>,
        partial: Boolean,
        empty: Boolean,
        saved: ContentValues?,
    ) {
        val finalEnd = if (empty) -1L else 20L
        val expected = listOf(60L, 60L) + (if (partial) listOf(-1L) else emptyList()) + listOf(finalEnd, finalEnd)
        check(ends == expected) { "ends=$ends expected=$expected" }
        check(saved == null) { "版Aの次番組 103 が残る" }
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
    fun dynamicPmtDenialRetriesOnlyAfterReturningLiveTuner() {
        for (returning in listOf(false, true)) verifyDynamicDenial(returning, encrypted = false)
    }

    @Test(timeout = 60_000)
    @Config(shadows = [FailureMediaCas::class, FailureCasSession::class])
    fun dynamicEcmDenialRollsBackCasBeforeRetry() {
        FailureMediaCas.Faults.reset()
        try {
            verifyDynamicDenial(returning = true, encrypted = true)
        } finally {
            FailureMediaCas.Faults.reset()
        }
    }

    @Suppress("LongMethod")
    private fun verifyDynamicDenial(
        returning: Boolean,
        encrypted: Boolean,
    ) {
        val context = RuntimeEnvironment.getApplication()
        val provider = ChannelOnlyProvider("dynamic-overlap", ServiceKey(0x7fe0, 0x7fe0, 2))
        provider.attachInfo(context, ProviderInfo().apply { authority = TvContract.AUTHORITY })
        ShadowContentResolver.registerProviderInternal(TvContract.AUTHORITY, provider)
        val old = MaleicacidLiveSession(context, context, "dynamic-overlap", "old")
        val oldSdk = checkNotNull(TunerFrontendLeaseTransitionTest.NativeTuner.current)
        val session = MaleicacidLiveSession(context, context, "dynamic-overlap", "new")
        val sdk = checkNotNull(TunerFrontendLeaseTransitionTest.NativeTuner.current)
        val oldOwner = ReflectionHelpers.getField<LifecycleSerialExecutor>(old, "sessionExecutor")
        val owner = ReflectionHelpers.getField<LifecycleSerialExecutor>(session, "sessionExecutor")
        val controller = ReflectionHelpers.getField<TunerController>(session, "tunerController")
        val entered = CountDownLatch(1)
        val resume = CountDownLatch(1)
        val denials = AtomicInteger()
        TunerFrontendLeaseTransitionTest.NativeTuner.successfulTunes = true
        try {
            check(old.onTune(TvContract.buildChannelUri(1L)))
            oldOwner.executeControl {
                entered.countDown()
                check(resume.await(10, TimeUnit.SECONDS))
            }
            check(entered.await(5, TimeUnit.SECONDS))
            check(session.onTune(TvContract.buildChannelUri(2L)))
            owner.callControl(5_000L) { check(sdk.requested.size == 1) }
            val generation = controller.currentGeneration()

            // 対象局のCRC付きPSI/SIを実JNIに投入し、通常のSI更新callbackから必須Filterを要求する。
            fun ingest(
                pid: TsPid,
                hex: String,
            ) {
                controller.onSection(pid, hex.chunked(2).map { it.toInt(16).toByte() }.toByteArray(), generation)
            }

            fun drainRefresh() {
                repeat(2) {
                    val drained = CountDownLatch(1)
                    owner.executeData { drained.countDown() }
                    check(drained.await(5, TimeUnit.SECONDS))
                }
            }
            if (encrypted) {
                ingest(TsPid.PAT, "00b00d7fe0c100000002e1013d78e5a3")
                ingest(TsPid.SDT_BAT, "42f0187fe0c100007fe0000002fc900748050100025432969a883f")
                ingest(TsPid.NIT, "40b01c7fe0c10000f004fe020300f00b7fe07fe0f0054103000201000231c5")
                drainRefresh()
                check(TsPid(0x101) in ReflectionHelpers.getField<Set<TsPid>>(controller, "dynamicPmtPids"))
                check(FailureMediaCas.Faults.creates == 0)
            }
            if (returning) old.onRelease()
            sdk.sectionFilterCapacityReached = {
                (oldSdk.fullClosed == 0).also { if (it) denials.incrementAndGet() }
            }
            if (encrypted) {
                // program CA descriptorのECM PID 0x120、映像/音声ESの準備済みPMTを更新する。
                ingest(TsPid(0x101), "02b01d0002c10000e102f00609040005e1201be102f0000fe103f000e4ba9e7b")
            } else {
                ingest(TsPid.PAT, "00b00d7fe0c100000002e1013d78e5a3")
                ingest(TsPid.SDT_BAT, "42f0187fe0c100007fe0000002fc8007480501000254328edf93e2")
            }
            drainRefresh()
            val wait =
                owner.callControl(5_000L) {
                    check(denials.get() > 0)
                    check(sdk.requested.size == 1)
                    ReflectionHelpers.getField<CompletableFuture<*>?>(session, "filterRetry")
                }
            check((wait != null) == returning)
            if (encrypted) {
                check(FailureMediaCas.Faults.creates == 1)
                check(FailureMediaCas.Faults.pluginCloses == 1)
            } else if (!returning) {
                check(TsPid(0x101) in ReflectionHelpers.getField<Set<TsPid>>(controller, "failedDynamicPmtPids"))
            }
            if (returning) {
                check(sdk.filters.all { Shadow.extract<TunerFrontendLeaseTransitionTest.NativeFilter>(it).closes == 1 })
            }
            resume.countDown()
            old.releaseAndAwait()
            if (returning) {
                check(checkNotNull(wait).get(1, TimeUnit.SECONDS) == true)
                owner.callControl(5_000L) {
                    check(sdk.requested.size == 2)
                    check(controller.currentGeneration() != generation)
                }
            } else {
                owner.callControl(5_000L) { check(sdk.requested.size == 1) }
            }
        } finally {
            resume.countDown()
            old.releaseAndAwait()
            session.releaseAndAwait()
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
                        if (failedTimeFilters.isNotEmpty()) {
                            check(failedTimeFilters.all { it.closes == 1 })
                            check(failedTimeFilters.first().stopFailures == 1)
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
        for ((i, rejected) in listOf(facts.copy(serviceType = 0xff), invalid).withIndex()) {
            val current = snapshot.semanticFactsByServiceKey + (key to rejected)
            // 別TSの番組変更により、各snapshotで実際に公開が起きることも確認する。
            val events = snapshot.programs.events.map { if (it.serviceKey == key) it else it.copy(title = "新番組$i") }
            val programs = snapshot.programs.copy(semanticFactsByServiceKey = current, events = events)
            ReflectionHelpers.setField(
                session,
                "latestLiveSnapshot",
                snapshot.copy(semanticFactsByServiceKey = current, programs = programs),
            )
            provider.writtenChannelIds.clear()
            publishFixtureSnapshot(session)
            awaitLivePublication()
            check(provider.writtenChannelIds == listOf(1L))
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
    ) : ContentProvider() {
        val channelReads = AtomicInteger()
        val writtenChannelIds = mutableListOf<Long>()
        val intervals = mutableListOf<Pair<Int, Long>>()
        var recordIntervals = false
        var retainOldProgram = false
        var trackBatchRows = false
        var trackProgramRows = false
        val programRows = mutableMapOf<Long, ContentValues>()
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
                if (trackProgramRows) return queryProgramRows(uri, checkNotNull(projection))
                return MatrixCursor(checkNotNull(projection).toList().toTypedArray())
            }
            channelReads.incrementAndGet()
            return MatrixCursor(checkNotNull(projection).toList().toTypedArray()).apply {
                val ids =
                    uri.lastPathSegment?.toLongOrNull()?.let {
                        listOf(it).filter { id -> id in 1L..2L }
                    } ?: listOf(1L, 2L)
                ids.forEach { id ->
                    val key = if (id == 1L) ServiceKey(4, 2, 1) else secondKey
                    val channel =
                        ChannelRecord(
                            key,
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
        ): Cursor =
            MatrixCursor(projection.toList().toTypedArray()).apply {
                val start = uri.getQueryParameter("start_time")?.toLongOrNull() ?: Long.MIN_VALUE
                val end = uri.getQueryParameter("end_time")?.toLongOrNull() ?: Long.MAX_VALUE
                val channelId = uri.getQueryParameter("channel")?.toLongOrNull()
                programRows.forEach { (id, program) ->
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
                            put(TvContract.Programs.COLUMN_PACKAGE_NAME, checkNotNull(context).packageName)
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
            if (retainOldProgram && program.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID) == 103) {
                saved = ContentValues(program)
            }
            if (retainCurrentRating && ratingRow == null) ratingRow = ContentValues(program)
            writtenChannelIds += program.getAsLong(TvContract.Programs.COLUMN_CHANNEL_ID)
            if (recordIntervals) {
                val duration =
                    program.getAsLong(TvContract.Programs.COLUMN_END_TIME_UTC_MILLIS) -
                        program.getAsLong(TvContract.Programs.COLUMN_START_TIME_UTC_MILLIS)
                intervals += program.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID) to duration
            }
            lastVideoWidth = program.getAsInteger(TvContract.Programs.COLUMN_VIDEO_WIDTH)
            videoWidthsByEvent[program.getAsInteger(TvContract.Programs.COLUMN_EVENT_ID)] = lastVideoWidth
            val id = 1000L + writtenChannelIds.size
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
            if (tracked != null) return if (tracked.remove(ContentUris.parseId(uri)) != null) 1 else 0
            check(retainOldProgram && uri.lastPathSegment == "1002")
            saved = null
            return 1
        }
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
