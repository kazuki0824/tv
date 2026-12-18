package com.maleicacid.tvinput.tis

import android.content.Context
import android.util.Log
import com.maleicacid.tvinput.aribsi.AribRatingMapper
import com.maleicacid.tvinput.aribsi.EventModelMapper
import com.maleicacid.tvinput.aribsi.ProgramPublishSnapshot
import com.maleicacid.tvinput.aribsi.ServicePolicyDecision
import com.maleicacid.tvinput.aribsi.ServicePolicyState
import com.maleicacid.tvinput.common.LogTags
import com.maleicacid.tvinput.common.ServiceKey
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
) : Runnable {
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

    // 以下は公開スレッドだけが参照・更新する。
    private var active: Any? = null
    private val mapper = EventModelMapper()
    private val coordinator = ProgramPublishCoordinator(TvProviderWriter(context, inputId, ::canWrite))

    private fun canWrite(): Boolean = !released.get() && active === generation

    @Synchronized
    fun reset() {
        generation = Any()
        pending = null
        worker.remove(this)
    }

    @Synchronized
    fun submit(input: Input) {
        if (released.get() || (input.videoKeys != null && !input.decision.registrationReady)) return
        val previous = pending
        // 映像属性も同じ選局の最新の全体像を渡す。全体の再評価が必要なら対象を狭めない。
        pending =
            when {
                previous != null && previous.videoKeys == null -> {
                    input.copy(snapshot = retainDeletionWindows(previous.snapshot, input.snapshot), videoKeys = null)
                }

                previous?.videoKeys != null && input.videoKeys != null -> {
                    input.copy(videoKeys = previous.videoKeys + input.videoKeys)
                }

                else -> {
                    input
                }
            }
        if (previous == null) worker.execute(this)
    }

    // 同じ取得世代の完全なactual p/fだけで、未公開の旧版の削除範囲を維持する。
    private fun retainDeletionWindows(
        previous: ProgramPublishSnapshot,
        latest: ProgramPublishSnapshot,
    ): ProgramPublishSnapshot {
        if (previous.discoveryProfile != latest.discoveryProfile) return latest

        fun acquisitions(
            snapshot: ProgramPublishSnapshot,
            key: ServiceKey,
        ) = snapshot.eitInstances
            .filter { it.serviceKey == key && it.tableId == 0x4e && it.currentNextIndicator }
            .associate { it.pid to it.acquisitionSequence }

        val windows =
            latest.updateWindows.map { window ->
                val sources = acquisitions(latest, window.serviceKey)
                if (!window.deletionAuthoritative || sources.isEmpty() ||
                    sources != acquisitions(previous, window.serviceKey)
                ) {
                    return@map window
                }
                val prior =
                    previous.updateWindows.firstOrNull {
                        it.deletionAuthoritative && it.serviceKey == window.serviceKey && it.sectionNumber == window.sectionNumber
                    } ?: return@map window
                window.copy(
                    windowStartMillis = minOf(prior.windowStartMillis, window.windowStartMillis),
                    windowEndMillis = maxOf(prior.windowEndMillis, window.windowEndMillis),
                )
            }
        return latest.copy(updateWindows = windows)
    }

    override fun run() {
        val input =
            synchronized(this) {
                val next = pending ?: return
                pending = null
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
        if (input.videoKeys == null && result.changed > 0 && canWrite()) onPublished(input)
    }

    private companion object {
        val worker =
            ThreadPoolExecutor(1, 1, 0, TimeUnit.MILLISECONDS, LinkedBlockingQueue()) { task ->
                Thread(task, "maleicacid-live-programs")
            }
    }
}
