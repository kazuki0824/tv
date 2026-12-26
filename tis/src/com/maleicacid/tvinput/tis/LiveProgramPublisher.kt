package com.maleicacid.tvinput.tis

import android.content.Context
import android.util.Log
import com.maleicacid.tvinput.aribsi.AribEpgUpdateWindow
import com.maleicacid.tvinput.aribsi.AribRatingMapper
import com.maleicacid.tvinput.aribsi.EventModelMapper
import com.maleicacid.tvinput.aribsi.LivePlaybackSnapshot
import com.maleicacid.tvinput.aribsi.ProgramPublishSnapshot
import com.maleicacid.tvinput.aribsi.ServicePolicyDecision
import com.maleicacid.tvinput.aribsi.ServicePolicyEvaluator
import com.maleicacid.tvinput.aribsi.ServicePolicyState
import com.maleicacid.tvinput.common.LogTags
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.common.TsPid
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.ThreadPoolExecutor
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

/**
 * 視聴中の全セッションで公開を直列化する。待機中はセッションごとに最新の一件だけを残す。
 * 同じ状態・境界を扱う操作群を一つの所有者に保つ。
 */
@Suppress("TooManyFunctions")
internal class LiveProgramPublisher(
    context: Context,
    inputId: String,
    private val released: AtomicBoolean,
    private val providerDirty: AtomicBoolean,
    private val onOutdated: (Input) -> Unit = {},
    private val onPublished: (Input) -> Unit = {},
) {
    data class Input(
        val snapshot: ProgramPublishSnapshot,
        val service: ServiceKey,
        val profile: AribRatingMapper.BroadcastProfile,
        val decision: ServicePolicyDecision,
        val video: Map<String, PlaybackPipeline.VideoFormatInfo>,
        val videoKeys: Set<String>? = null,
        val tuneGeneration: Long = 0,
        val readSnapshot: (() -> LivePlaybackSnapshot)? = null,
    )

    @Volatile private var generation = Any()
    private var pending: Input? = null
    private var queued: Runnable? = null

    private class DeletionCoverage(
        val profile: Int,
        val acquisitions: Map<TsPid, Long>,
        val window: AribEpgUpdateWindow,
    )

    // 未確定範囲はCoordinatorの失敗履歴と同じ上限。空白を結合せず、超過時は古い提出から破棄する。
    private val deletionCoverage = linkedSetOf<DeletionCoverage>()
    private var writingDeletionCoverage = emptySet<DeletionCoverage>()

    // 以下は公開スレッドだけが参照・更新する。
    private var active: Any? = null
    private val mapper = EventModelMapper()
    private val coordinator = ProgramPublishCoordinator(TvProviderWriter(context, inputId, ::canWrite))

    private fun canWrite(): Boolean = !released.get() && active === generation

    @Synchronized
    fun reset() {
        generation = Any()
        pending = null
        deletionCoverage.clear()
        writingDeletionCoverage = emptySet()
        queued?.let(worker::remove)
        queued = null
    }

    @Synchronized
    fun submit(input: Input) {
        if (released.get() || (input.videoKeys != null && !input.decision.registrationReady)) return
        val previous = pending
        // 映像属性だけでは番組表の受信順を進めず、待機中の全体更新の位置と受信事実を保つ。
        if (previous != null && previous.videoKeys == null && input.videoKeys != null) {
            pending = previous.copy(video = previous.video + input.video)
            return
        }
        pending =
            when {
                previous?.videoKeys != null && input.videoKeys != null -> {
                    input.copy(videoKeys = previous.videoKeys + input.videoKeys)
                }

                else -> {
                    input
                }
            }
        if (input.videoKeys == null) rememberDeletionWindows(input.snapshot)
        // 置換後の入力は提出し直した順序に置き、先に並んだ他Sessionの入力を追い越さない。
        queued?.let(worker::remove)
        val task =
            object : Runnable {
                override fun run() = publishPending(this)
            }
        queued = task
        worker.execute(task)
    }

    // actual p/fの表IDは規格値として直接照合する。
    @Suppress("MagicNumber")
    private fun acquisitions(latest: ProgramPublishSnapshot): Map<ServiceKey, Map<TsPid, Long>> =
        latest.eitInstances
            .filter { it.tableId == 0x4e && it.currentNextIndicator && !it.inconsistent }
            .groupBy { it.serviceKey }
            .mapValues { (_, instances) -> instances.associate { it.pid to it.acquisitionSequence } }

    // 完成したactual p/fだけを削除根拠とする。不完全版は範囲を保持するだけとする。
    private fun rememberDeletionWindows(latest: ProgramPublishSnapshot) {
        val acquisitions = acquisitions(latest)
        deletionCoverage.removeAll { prior ->
            prior.profile != latest.discoveryProfile || prior.acquisitions != acquisitions[prior.window.serviceKey]
        }
        latest.updateWindows.filter { it.deletionAuthoritative }.forEach { incoming ->
            val sources = acquisitions[incoming.serviceKey] ?: return@forEach
            val overlaps =
                deletionCoverage.filter { prior ->
                    val window = prior.window
                    prior !in writingDeletionCoverage && window.serviceKey == incoming.serviceKey &&
                        window.windowStartMillis <= incoming.windowEndMillis &&
                        incoming.windowStartMillis <= window.windowEndMillis
                }
            deletionCoverage.removeAll(overlaps.toSet())
            val start =
                overlaps.fold(incoming.windowStartMillis) { first, range ->
                    minOf(first, range.window.windowStartMillis)
                }
            val end =
                overlaps.fold(incoming.windowEndMillis) { last, range ->
                    maxOf(last, range.window.windowEndMillis)
                }
            val merged =
                incoming.copy(
                    windowStartMillis = start,
                    windowEndMillis = end,
                    validProgramStableIdentities = emptyList(),
                )
            val coverage = DeletionCoverage(latest.discoveryProfile, sources, merged)
            deletionCoverage.add(coverage)
            if (deletionCoverage.size > ProgramPublishCoordinator.MAX_DIRTY_WINDOWS) {
                deletionCoverage.remove(deletionCoverage.first())
            }
        }
    }

    private fun withRetainedWindows(
        input: Input,
        attempted: List<DeletionCoverage>,
    ): Input {
        val latest = input.snapshot
        val retained = attempted.groupBy { it.window.serviceKey }
        val windows =
            retained.flatMap { (key, ranges) ->
                val validKeys = latest.authoritativeProgramKeysByService.getValue(key).sorted()
                ranges.map { it.window.copy(validProgramStableIdentities = validKeys) }
            }
        return input.copy(
            snapshot =
                latest.copy(
                    updateWindows = latest.updateWindows.filterNot { it.serviceKey in retained } + windows,
                ),
        )
    }

    private fun retireCommittedWindows(
        attempted: List<DeletionCoverage>,
        result: ProgramPublishCoordinator.ProgramPublishResult,
    ) {
        if (result.committedDeletionWindows.isEmpty()) return
        val byRange = attempted.groupBy { ProgramPublishCoordinator.EpgUpdateWindow(it.window) }
        val committed =
            result.committedDeletionWindows
                .flatMap { window ->
                    byRange[window.copy(validProgramKeys = emptySet())].orEmpty()
                }.toSet()
        synchronized(this) {
            if (canWrite()) deletionCoverage.removeAll(committed)
        }
    }

    // 未着手・失効・受信版の不一致を発生点で返し、公開を開始しない。
    @Suppress("ReturnCount")
    private fun publishPending(task: Runnable) {
        val requested =
            synchronized(this) {
                // queueから取得済みでも、未着手のうちに置換されたtaskなら何もしない。
                if (queued !== task) return
                val next = checkNotNull(pending)
                queued = null
                pending = null
                if (active !== generation) {
                    coordinator.reset()
                    active = generation
                }
                next
            }
        try {
            if (!canWrite()) return
            runCatching {
                val input = resolvePublicationInput(requested) ?: return
                val attempted = beginDeletionCoverage(input) ?: return
                if (providerDirty.getAndSet(false)) coordinator.invalidateProviderState()
                val effective = if (attempted.isNotEmpty()) withRetainedWindows(input, attempted) else input
                publish(effective)?.let { result ->
                    if (attempted.isNotEmpty()) retireCommittedWindows(attempted, result)
                }
            }.onFailure {
                if (canWrite()) {
                    coordinator.invalidateProviderState()
                    Log.w(LogTags.TIS, "ライブ番組表を更新できません", it)
                }
            }
        } finally {
            synchronized(this) { writingDeletionCoverage = emptySet() }
        }
    }

    // 未確定・失効した公開は書込前に停止し、次のSI更新へ委ねる。
    @Suppress("ReturnCount")
    private fun resolvePublicationInput(requested: Input): Input? {
        val full = requested.readSnapshot?.invoke() ?: return requested
        if (!sameActualPf(requested.snapshot, full.programs)) {
            // owner未観測のp/fを公開すると次の版の削除区間を失う。
            if (synchronized(this) { canWrite() && (pending == null || pending?.videoKeys != null) }) {
                onOutdated(requested)
            }
            return null
        }
        return requested.copy(
            snapshot = full.programs,
            decision = ServicePolicyEvaluator.evaluateLive(full, requested.service),
            video = videoForCurrentEvents(requested, full.programs),
        )
    }

    // 同一世代に属する削除根拠だけを書込開始時に確定する。
    // 未準備を発生点で返し、書込開始の成功経路を深い入れ子にしない。
    @Suppress("ReturnCount")
    @Synchronized
    private fun beginDeletionCoverage(input: Input): List<DeletionCoverage>? {
        if (!canWrite()) return null
        // 後続のp/fが確定済みなら、その削除根拠を旧版に適用しない。
        // scheduleだけが進む場合は公開を止めず、次の提出で追従する。
        val next = pending?.takeIf { it.videoKeys == null }
        if (input.readSnapshot != null && next != null && !sameActualPf(input.snapshot, next.snapshot)) {
            return null
        }
        val coverage =
            if (input.videoKeys != null) {
                emptyList()
            } else {
                val services = input.snapshot.authoritativeProgramKeysByService.keys
                val sources = acquisitions(input.snapshot)
                deletionCoverage.filter {
                    it.window.serviceKey in services && it.acquisitions == sources[it.window.serviceKey]
                }
            }
        writingDeletionCoverage = coverage.toSet()
        return coverage
    }

    // 規格上のactual p/f表と完成版の権威を照合する。scheduleの進行は許容する。
    @Suppress("MagicNumber")
    private fun sameActualPf(
        observed: ProgramPublishSnapshot,
        latest: ProgramPublishSnapshot,
    ): Boolean =
        observed.eitInstances.filter { it.tableId == 0x4e && it.currentNextIndicator } ==
            latest.eitInstances.filter { it.tableId == 0x4e && it.currentNextIndicator } &&
            observed.authoritativeProgramKeysByService == latest.authoritativeProgramKeysByService

    private fun videoForCurrentEvents(
        input: Input,
        snapshot: ProgramPublishSnapshot,
    ): Map<String, PlaybackPipeline.VideoFormatInfo> {
        if (input.video.isEmpty()) return emptyMap()
        val known =
            input.snapshot.events
                .filter { it.serviceKey == input.service && it.stableIdentity?.let(input.video::containsKey) == true }
                .map { it.stableIdentity to it.startTimeMillis }
                .toSet()
        val current =
            snapshot.events
                .filter { it.serviceKey == input.service && (it.stableIdentity to it.startTimeMillis) in known }
                .mapNotNull { it.stableIdentity }
                .toSet()
        return input.video.filterKeys { it in current }
    }

    // 同一snapshotの書込範囲と結果通知を一続きの公開処理として保つ。
    @Suppress("CyclomaticComplexMethod")
    private fun publish(input: Input): ProgramPublishCoordinator.ProgramPublishResult? {
        val snapshot = input.snapshot
        val key = input.service
        val events =
            input.videoKeys?.let { keys ->
                snapshot.events.filter { it.serviceKey == key && it.stableIdentity in keys }
            } ?: snapshot.events
        val profiles =
            events
                .map { it.serviceKey }
                .filter {
                    it.originalNetworkId == key.originalNetworkId && it.transportStreamId == key.transportStreamId
                }.associateWith { input.profile }
        val records =
            mapper.toProgramRecords(
                profile = snapshot.discoveryProfile,
                events = events,
                semanticFactsByServiceKey = snapshot.semanticFactsByServiceKey,
                malformedCaDescriptorCountByServiceKey = snapshot.malformedCaDescriptorCountByServiceKey,
                ratingProfileByServiceKey = profiles,
            )
        if (!canWrite() || (input.videoKeys != null && records.isEmpty())) return null
        val state = input.decision.state
        val allowed =
            when {
                input.videoKeys != null -> {
                    setOf(key)
                }

                state == ServicePolicyState.UNSUPPORTED || state == ServicePolicyState.INVALID -> {
                    (records.map { it.serviceKey } + snapshot.updateWindows.map { it.serviceKey }).toSet() - key
                }

                else -> {
                    null
                }
            }
        val result =
            coordinator.publishWithUpdates(
                mode = ChannelScanController.PublishMode.LIVE_TUNE_REFRESH,
                allPrograms = ProgramVideoMetadataPolicy.merge(records, input.video),
                updateWindows =
                    if (input.videoKeys == null) {
                        snapshot.updateWindows.map(ProgramPublishCoordinator::EpgUpdateWindow)
                    } else {
                        emptyList()
                    },
                allowedServiceKeys = allowed,
                pfNotBroadcast =
                    snapshot.semanticFactsByServiceKey.filterValues { it.eitPresentFollowing == false }.keys,
                videoOnly = input.videoKeys != null,
            )
        if (result.failures.isNotEmpty()) Log.w(LogTags.TIS, "live Programs 更新失敗=${result.failures}")
        // 後続バッチが失敗しても、視聴中の局には先行バッチが反映済みの場合がある。
        val possiblyPartial =
            result.failures.any {
                it.serviceKey == key && it.operation in setOf("program-insert", "program-update", "program-batch")
            }
        val needsReevaluation = result.changed > 0 || possiblyPartial
        if (needsReevaluation && canWrite()) onPublished(input)
        return result
    }

    private companion object {
        val worker =
            ThreadPoolExecutor(1, 1, 0, TimeUnit.MILLISECONDS, LinkedBlockingQueue()) { task ->
                Thread(task, "maleicacid-live-programs")
            }
    }
}
