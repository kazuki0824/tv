package com.maleicacid.tvinput.tis

import android.content.Context
import android.util.Log
import com.maleicacid.tvinput.aribsi.AribEpgUpdateWindow
import com.maleicacid.tvinput.aribsi.AribRatingMapper
import com.maleicacid.tvinput.aribsi.EitInstanceState
import com.maleicacid.tvinput.aribsi.EpgPublicationPolicy
import com.maleicacid.tvinput.aribsi.EventModelMapper
import com.maleicacid.tvinput.aribsi.LivePlaybackSnapshot
import com.maleicacid.tvinput.aribsi.ProgramPublishSnapshot
import com.maleicacid.tvinput.aribsi.ServicePolicyDecision
import com.maleicacid.tvinput.aribsi.ServicePolicyEvaluator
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
        val video: Map<String, ProgramVideoMetadataPolicy.Observation>,
        val videoKeys: Set<String>? = null,
        val tuneGeneration: Long = 0,
        val readSnapshot: (() -> LivePlaybackSnapshot)? = null,
    )

    @Volatile private var generation = Any()
    private var pending: Input? = null
    private var queued: Runnable? = null

    private class DeletionCoverage(
        val profile: Int,
        val sources: Map<TsPid, EitInstanceState>,
        val window: AribEpgUpdateWindow,
    ) {
        fun hasContinuousSources(incoming: Map<TsPid, EitInstanceState>?): Boolean =
            incoming != null &&
                sources.all { (pid, source) ->
                    incoming[pid]?.acquisitionSequence == source.acquisitionSequence
                }

        fun covers(
            incoming: AribEpgUpdateWindow,
            incomingProfile: Int,
            incomingSources: Map<TsPid, EitInstanceState>,
        ): Boolean {
            val sameSource = profile == incomingProfile && sources == incomingSources
            return sameSource && window.serviceKey == incoming.serviceKey &&
                window.windowStartMillis <= incoming.windowStartMillis &&
                incoming.windowEndMillis <= window.windowEndMillis
        }

        companion object {
            fun rangesForWrite(coverage: List<DeletionCoverage>): List<Pair<Long, Long>> {
                val bounds = coverage.map { it.window.windowStartMillis to it.window.windowEndMillis }
                // 同じPIDの重複は書込み中に別の提出があった証拠。再試行の個別区間と順序を失わない。
                val overlappingSubmissions =
                    coverage.groupBy { it.sources.keys }.values.any { sourceRanges ->
                        sourceRanges.sortedBy { it.window.windowStartMillis }.zipWithNext().any { (old, next) ->
                            old.window.windowEndMillis >= next.window.windowStartMillis
                        }
                    }
                return if (overlappingSubmissions) {
                    bounds.distinct()
                } else {
                    EpgPublicationPolicy.mergeAdjacentBounds(bounds)
                }
            }
        }
    }

    // 未確定範囲はCoordinatorの失敗履歴と同じ上限。空白を結合せず、超過時は古い提出から破棄する。
    private val deletionCoverage = linkedSetOf<DeletionCoverage>()
    private var writingDeletionCoverage = emptySet<DeletionCoverage>()

    // 現行版を再提出しても旧版由来の区間を追加し直さない。未成功区間の所有者はdeletionCoverageのまま。
    private var submittedDeletionProfile: Int? = null
    private val submittedDeletionSources = mutableMapOf<ServiceKey, Map<TsPid, EitInstanceState>>()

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
        submittedDeletionProfile = null
        submittedDeletionSources.clear()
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
    private fun pfSources(latest: ProgramPublishSnapshot): Map<ServiceKey, Map<TsPid, EitInstanceState>> =
        latest.eitInstances
            .filter { it.tableId == 0x4e && it.currentNextIndicator && !it.inconsistent }
            .groupBy { it.serviceKey }
            .mapValues { (_, instances) -> instances.associateBy { it.pid } }

    // 完成したactual p/fだけを削除根拠とする。不完全版は範囲を保持するだけとする。
    private fun rememberDeletionWindows(latest: ProgramPublishSnapshot) {
        val sourcesByService = pfSources(latest)
        deletionCoverage.removeAll { prior ->
            prior.profile != latest.discoveryProfile ||
                !prior.hasContinuousSources(sourcesByService[prior.window.serviceKey])
        }
        val changed = changedDeletionVersions(latest, sourcesByService)
        latest.updateWindows.filter { it.deletionAuthoritative }.forEach { window ->
            val sources = sourcesByService[window.serviceKey] ?: return@forEach
            window.sourceCoverage(sources, changed[window.serviceKey].orEmpty()).forEach { (range, provenance) ->
                rememberCoverage(range, latest.discoveryProfile, provenance)
            }
        }
    }

    private fun rememberCoverage(
        incoming: AribEpgUpdateWindow,
        profile: Int,
        sources: Map<TsPid, EitInstanceState>,
    ) {
        // 書込み中の同じPID・版・区間は、成功なら既存根拠と一緒に消費される。
        if (writingDeletionCoverage.any { it.covers(incoming, profile, sources) }) return
        val overlaps =
            deletionCoverage.filter { prior ->
                val window = prior.window
                prior !in writingDeletionCoverage && prior.sources.keys == sources.keys &&
                    window.serviceKey == incoming.serviceKey &&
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
                currentVersionBoundsByPid = null,
                previousVersionBoundsByPid = emptyMap(),
            )
        deletionCoverage.add(DeletionCoverage(profile, sources, merged))
        if (deletionCoverage.size > ProgramPublishCoordinator.MAX_DIRTY_WINDOWS) {
            deletionCoverage.remove(deletionCoverage.first())
        }
    }

    private fun changedDeletionVersions(
        latest: ProgramPublishSnapshot,
        sourcesByService: Map<ServiceKey, Map<TsPid, EitInstanceState>>,
    ): Map<ServiceKey, Set<TsPid>> {
        if (submittedDeletionProfile != latest.discoveryProfile) {
            submittedDeletionSources.clear()
            submittedDeletionProfile = latest.discoveryProfile
        }
        submittedDeletionSources.keys.retainAll(sourcesByService.keys)
        return latest.authoritativeProgramKeysByService.keys.associateWith { key ->
            val sources = sourcesByService[key].orEmpty()
            val prior = submittedDeletionSources.put(key, sources).orEmpty()
            sources.keys.filterTo(mutableSetOf()) { pid ->
                val before = prior[pid]
                val now = sources.getValue(pid)
                before == null || before.acquisitionSequence != now.acquisitionSequence ||
                    before.version != now.version || before.versionSequence != now.versionSequence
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
                DeletionCoverage.rangesForWrite(ranges).map { (start, end) ->
                    AribEpgUpdateWindow(
                        serviceKey = key,
                        windowStartMillis = start,
                        windowEndMillis = end,
                        validProgramStableIdentities = validKeys,
                        deletionAuthoritative = true,
                    )
                }
            }
        // 再提出済みの現版区間は、保持区間に完全に含まれる区間だけ重複を避ける。過去版は再活性化しない。
        val current =
            latest.updateWindows
                .flatMap { window ->
                    val bounds = window.currentVersionBoundsByPid ?: return@flatMap listOf(window)
                    EpgPublicationPolicy.mergeAdjacentBounds(bounds.values.flatten()).map { (start, end) ->
                        window.copy(
                            windowStartMillis = start,
                            windowEndMillis = end,
                            currentVersionBoundsByPid = null,
                            previousVersionBoundsByPid = emptyMap(),
                        )
                    }
                }.filterNot { current ->
                    windows.any { prior ->
                        prior.serviceKey == current.serviceKey &&
                            prior.windowStartMillis <= current.windowStartMillis &&
                            current.windowEndMillis <= prior.windowEndMillis
                    }
                }
        return input.copy(snapshot = latest.copy(updateWindows = current + windows))
    }

    private fun retireCommittedWindows(
        attempted: List<DeletionCoverage>,
        result: ProgramPublishCoordinator.ProgramPublishResult,
    ) {
        if (result.committedDeletionWindows.isEmpty()) return
        val committed =
            attempted
                .filter { prior ->
                    result.committedDeletionWindows.any { window ->
                        window.serviceKey == prior.window.serviceKey &&
                            window.windowStartMs <= prior.window.windowStartMillis &&
                            prior.window.windowEndMillis <= window.windowEndMs
                    }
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
                val effective = if (input.videoKeys == null) withRetainedWindows(input, attempted) else input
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
                val sources = pfSources(input.snapshot)
                deletionCoverage.filter {
                    it.window.serviceKey in services && it.profile == input.snapshot.discoveryProfile &&
                        it.hasContinuousSources(sources[it.window.serviceKey])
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
            observed.authoritativeProgramKeysByService == latest.authoritativeProgramKeysByService &&
            currentPfBounds(observed) == currentPfBounds(latest) &&
            actualPfTimings(observed) == actualPfTimings(latest)

    private fun currentPfBounds(snapshot: ProgramPublishSnapshot): Map<ServiceKey, List<Pair<Long, Long>>> =
        snapshot.updateWindows
            .filter { it.deletionAuthoritative }
            .groupBy { it.serviceKey }
            .mapValues { (_, windows) ->
                EpgPublicationPolicy.mergeAdjacentBounds(
                    windows.flatMap {
                        it.currentVersionBoundsByPid?.values?.flatten()
                            ?: listOf(it.windowStartMillis to it.windowEndMillis)
                    },
                )
            }.filterValues { it.isNotEmpty() }

    @Suppress("MagicNumber")
    private fun actualPfTimings(snapshot: ProgramPublishSnapshot) =
        snapshot.events
            .filter { it.source.tableId == 0x4e }
            .groupBy { it.serviceKey to it.source }
            .mapValues { (_, events) ->
                events.associate { it.eventId to Triple(it.timingState, it.startTimeMillis, it.durationMillis) }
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
        val allowed =
            when {
                input.videoKeys != null -> {
                    setOf(key)
                }

                !input.decision.registrationReady -> {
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

// 保存する範囲は送出元ごとに分け、削除の実行時まで互いに結合しない。
private fun AribEpgUpdateWindow.sourceCoverage(
    sources: Map<TsPid, EitInstanceState>,
    changedPids: Set<TsPid>,
): List<Pair<AribEpgUpdateWindow, Map<TsPid, EitInstanceState>>> {
    val current = currentVersionBoundsByPid ?: return listOf(this to sources)
    val previous = previousVersionBoundsByPid.filterKeys { it in changedPids }
    return (current.keys + previous.keys).flatMap { pid ->
        val source = sources[pid] ?: return@flatMap emptyList()
        EpgPublicationPolicy.mergeAdjacentBounds(current[pid].orEmpty() + previous[pid].orEmpty()).map { (start, end) ->
            copy(windowStartMillis = start, windowEndMillis = end) to mapOf(pid to source)
        }
    }
}
