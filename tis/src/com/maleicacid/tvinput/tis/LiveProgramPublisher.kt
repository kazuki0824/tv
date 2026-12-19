package com.maleicacid.tvinput.tis

import android.content.Context
import android.util.Log
import com.maleicacid.tvinput.aribsi.AribEpgUpdateWindow
import com.maleicacid.tvinput.aribsi.AribRatingMapper
import com.maleicacid.tvinput.aribsi.EventModelMapper
import com.maleicacid.tvinput.aribsi.ProgramPublishSnapshot
import com.maleicacid.tvinput.aribsi.ServicePolicyDecision
import com.maleicacid.tvinput.aribsi.ServicePolicyState
import com.maleicacid.tvinput.common.LogTags
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.common.TsPid
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.ThreadPoolExecutor
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

/** 視聴中の全セッションで公開を直列化する。待機中はセッションごとに最新の一件だけを残す。 */
internal class LiveProgramPublisher(
    context: Context,
    inputId: String,
    private val released: AtomicBoolean,
    private val providerDirty: AtomicBoolean,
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
    )

    @Volatile private var generation = Any()
    private var pending: Input? = null
    private var queued: Runnable? = null

    private data class DeletionCoverage(
        val profile: Int,
        val acquisitions: Map<TsPid, Long>,
        val windows: List<AribEpgUpdateWindow>,
    )

    // 未着手または不完全版で公開できなかった範囲。正本キーは次の完成版から取得する。
    private val deletionCoverage = mutableMapOf<ServiceKey, DeletionCoverage>()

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
        pending =
            pending?.let {
                if (it.videoKeys == null) it.copy(snapshot = retainDeletionWindows(it.snapshot)) else it
            }
        // 置換後の入力は提出し直した順序に置き、先に並んだ他Sessionの入力を追い越さない。
        queued?.let(worker::remove)
        val task =
            object : Runnable {
                override fun run() = publishPending(this)
            }
        queued = task
        worker.execute(task)
    }

    // 完成したactual p/fだけを削除根拠とする。不完全版は範囲を保持するだけとする。
    // actual p/fの表IDは規格値として直接照合する。
    @Suppress("MagicNumber")
    private fun retainDeletionWindows(latest: ProgramPublishSnapshot): ProgramPublishSnapshot {
        val acquisitions =
            latest.eitInstances
                .filter { it.tableId == 0x4e && it.currentNextIndicator && !it.inconsistent }
                .groupBy { it.serviceKey }
                .mapValues { (_, instances) -> instances.associate { it.pid to it.acquisitionSequence } }
        deletionCoverage.entries.removeAll { (key, prior) ->
            prior.profile != latest.discoveryProfile || prior.acquisitions != acquisitions[key]
        }
        latest.updateWindows.filter { it.deletionAuthoritative }.forEach { window ->
            val sources = acquisitions[window.serviceKey] ?: return@forEach
            val prior = deletionCoverage[window.serviceKey]?.windows.orEmpty()
            val combined = mutableListOf<AribEpgUpdateWindow>()
            (prior + window).sortedBy { it.windowStartMillis }.forEach { next ->
                val last = combined.lastOrNull()
                if (last != null && next.windowStartMillis <= last.windowEndMillis) {
                    combined[combined.lastIndex] =
                        last.copy(windowEndMillis = maxOf(last.windowEndMillis, next.windowEndMillis))
                } else {
                    combined += next
                }
            }
            deletionCoverage[window.serviceKey] = DeletionCoverage(latest.discoveryProfile, sources, combined)
        }
        val windows =
            latest.authoritativeProgramKeysByService.flatMap { (key, keys) ->
                val validKeys = keys.sorted()
                deletionCoverage[key]?.windows.orEmpty().map { it.copy(validProgramStableIdentities = validKeys) }
            }
        // acquisitionを持たない従来の入力の範囲もそのまま公開する。
        val retained = windows.mapTo(hashSetOf()) { it.serviceKey }
        return latest.copy(updateWindows = latest.updateWindows.filterNot { it.serviceKey in retained } + windows)
    }

    private fun publishPending(task: Runnable) {
        val input =
            synchronized(this) {
                // queueから取得済みでも、未着手のうちに置換されたtaskなら何もしない。
                if (queued !== task) return
                val next = checkNotNull(pending)
                queued = null
                pending = null
                if (next.videoKeys == null) {
                    next.snapshot.updateWindows.filter { it.deletionAuthoritative }.forEach {
                        deletionCoverage.remove(it.serviceKey)
                    }
                }
                if (active !== generation) {
                    coordinator.reset()
                    active = generation
                }
                next
            }
        if (!canWrite()) return
        runCatching {
            if (providerDirty.getAndSet(false)) coordinator.invalidateProviderState()
            publish(input)
        }.onFailure {
            coordinator.invalidateProviderState()
            Log.w(LogTags.TIS, "ライブ番組表を更新できません", it)
        }
    }

    // 同一snapshotの書込範囲と結果通知を一続きの公開処理として保つ。
    @Suppress("CyclomaticComplexMethod")
    private fun publish(input: Input) {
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
        if (!canWrite() || (input.videoKeys != null && records.isEmpty())) return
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
            )
        if (result.failures.isNotEmpty()) Log.w(LogTags.TIS, "live Programs 更新失敗=${result.failures}")
        // 後続バッチが失敗しても、視聴中の局には先行バッチが反映済みの場合がある。
        val possiblyPartial =
            result.failures.any {
                it.serviceKey == key && it.operation in setOf("program-insert", "program-update", "program-batch")
            }
        val needsReevaluation = result.changed > 0 || possiblyPartial
        if (needsReevaluation && canWrite()) onPublished(input)
    }

    private companion object {
        val worker =
            ThreadPoolExecutor(1, 1, 0, TimeUnit.MILLISECONDS, LinkedBlockingQueue()) { task ->
                Thread(task, "maleicacid-live-programs")
            }
    }
}
