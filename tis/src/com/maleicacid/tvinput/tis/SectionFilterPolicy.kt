package com.maleicacid.tvinput.tis

import com.maleicacid.tvinput.aribsi.CaMetadata
import com.maleicacid.tvinput.common.ServiceKey

// 境界呼出しの失敗を漏らさず扱い、既存の診断・解放・失敗伝播へ渡す。

/** Android Tuner資源の所有から分離したsection-filterの判定・集合更新・配送。 */
object SectionFilterPolicy {
    // CAT/EMMは放送factとして保持するが、CAS不要の現在サービスではpluginを
    // 初期化せず、EMM専用plugin失敗を平文再生の失敗にしない。
    internal fun metadataForLiveService(
        requiresCas: Boolean,
        serviceKey: ServiceKey?,
        metadata: List<CaMetadata>,
    ): List<CaMetadata> = metadata.filter { requiresCas && (it.serviceKey == null || it.serviceKey == serviceKey) }

    fun metadataForCasDecision(
        ready: Boolean,
        metadata: List<CaMetadata>,
    ): List<CaMetadata> = if (ready) metadata else emptyList()

    /** registryの所有はTunerControllerに残し、解放成功まで置換しない。 */
    internal fun openOwnedFilter(
        pid: com.maleicacid.tvinput.common.TsPid,
        handles: MutableMap<com.maleicacid.tvinput.common.TsPid, TunerController.SectionFilterHandle>,
        create: () -> TunerController.SectionFilterHandle,
    ): TunerController.SectionFilterHandle {
        handles[pid]?.takeIf { it.isOpen }?.let { return it }
        reclaimInactiveFilter(pid, handles)
        val handle = create()
        if (handle.isOpen) handles[pid] = handle
        return handle
    }

    internal fun reclaimInactiveFilter(
        pid: com.maleicacid.tvinput.common.TsPid,
        handles: MutableMap<com.maleicacid.tvinput.common.TsPid, TunerController.SectionFilterHandle>,
    ) {
        handles[pid]?.takeUnless { it.isOpen }?.let { existing ->
            existing.close()
            handles.remove(pid)
        }
    }

    @Suppress("LongParameterList")
    fun replaceDynamicPids(
        current: MutableSet<com.maleicacid.tvinput.common.TsPid>,
        next: Set<com.maleicacid.tvinput.common.TsPid>,
        close: (com.maleicacid.tvinput.common.TsPid) -> Unit,
        open: (com.maleicacid.tvinput.common.TsPid) -> Boolean,
        isOpen: (com.maleicacid.tvinput.common.TsPid) -> Boolean,
        failedWhileRequested: MutableSet<com.maleicacid.tvinput.common.TsPid> = linkedSetOf(),
        reclaim: (com.maleicacid.tvinput.common.TsPid) -> Unit = { pid ->
            if (pid in current && !isOpen(pid)) close(pid)
        },
    ) {
        retireDynamicPids(current, next, close, failedWhileRequested)
        acquireDynamicPids(current, next, reclaim, open, isOpen, failedWhileRequested)
    }

    /**
     * 他の解放を省略せず、最初の失敗に後続失敗を添えて返す。
     * actions は同一例外を再throwし得るため、addSuppressed(self) を避ける同一性検査を保持する。
     */
    @Suppress("KotlinConstantConditions", "TooGenericExceptionCaught")
    fun completeCleanup(vararg actions: () -> Unit) {
        var failure: Exception? = null
        for (action in actions) {
            try {
                action()
            } catch (error: Exception) {
                val primary = failure
                if (primary == null) {
                    failure = error
                } else if (primary !== error) {
                    primary.addSuppressed(error)
                }
            }
        }
        failure?.let { throw it }
    }

    // 境界呼出しの失敗を漏らさず扱い、既存の診断・解放・失敗伝播へ渡す。

    /** 同一controller executor内でmetadata成功後だけfilterを公開し、両方の失敗を清掃する。 */
    @Suppress("TooGenericExceptionCaught")
    internal fun commitCasAndFilters(
        updateCas: () -> CasController.UpdateResult,
        commitFilters: (CasController.UpdateResult) -> Unit,
        reject: () -> Unit,
    ): CasController.UpdateResult {
        val result: CasController.UpdateResult
        try {
            result = updateCas()
            if (result.diagnostics.none { it.state == CasController.State.ERROR }) {
                commitFilters(result)
                return result
            }
        } catch (failure: Exception) {
            try {
                reject()
            } catch (cleanup: Exception) {
                if (cleanup !== failure) failure.addSuppressed(cleanup)
            }
            throw failure
        }
        reject()
        return result
    }

    // 独立した既存入力を明示し、引数数だけを理由に別の状態保持型を導入しない。
    @Suppress("LongParameterList")
    fun dispatchSection(
        pid: com.maleicacid.tvinput.common.TsPid,
        siPids: Set<com.maleicacid.tvinput.common.TsPid>,
        ecmPids: Set<com.maleicacid.tvinput.common.TsPid>,
        emmPids: Set<com.maleicacid.tvinput.common.TsPid>,
        onSi: () -> Unit,
        onEcm: () -> Unit,
        onEmm: () -> Unit,
    ) {
        if (pid in siPids) onSi()
        if (pid in ecmPids) onEcm()
        if (pid in emmPids) onEmm()
    }

    const val MAX_SECTION_EVENT_BYTES = 4096L

    enum class ReadDecision { INGEST, SHORT_READ, READ_ERROR, STALE_SOURCE }

    enum class DataLengthDecision { ACCEPT, MALFORMED, OVERSIZED }

    fun readDecision(
        expected: Int,
        actual: Int,
        sourceIsCurrent: Boolean,
    ): ReadDecision =
        when {
            !sourceIsCurrent -> ReadDecision.STALE_SOURCE
            expected <= 0 -> ReadDecision.READ_ERROR
            actual == expected -> ReadDecision.INGEST
            actual > 0 -> ReadDecision.SHORT_READ
            else -> ReadDecision.READ_ERROR
        }

    fun dataLengthDecision(dataLength: Long): DataLengthDecision =
        when {
            dataLength <= 0L -> DataLengthDecision.MALFORMED
            dataLength > MAX_SECTION_EVENT_BYTES -> DataLengthDecision.OVERSIZED
            else -> DataLengthDecision.ACCEPT
        }
}

// 動的な引数列を既存の可変長APIへ渡すため、一時配列のコピーを許容する。
@Suppress("SpreadOperator")
internal fun retireDynamicPids(
    current: MutableSet<com.maleicacid.tvinput.common.TsPid>,
    next: Set<com.maleicacid.tvinput.common.TsPid>,
    close: (com.maleicacid.tvinput.common.TsPid) -> Unit,
    failedWhileRequested: MutableSet<com.maleicacid.tvinput.common.TsPid>,
) {
    val noLongerRequested = failedWhileRequested - next
    val cleanupTargets = (current - next) + noLongerRequested
    // 要求終了で開始失敗印を消しても、回収の責任はclose成功まで既存集合に残す。
    current += noLongerRequested
    failedWhileRequested.removeAll(noLongerRequested)
    SectionFilterPolicy.completeCleanup(
        *cleanupTargets
            .map { pid ->
                {
                    close(pid)
                    current.remove(pid)
                    Unit
                }
            }.toTypedArray(),
    )
}

// 回収と開始の境界を別引数で明示し、失敗記録を開始側だけに限定する。
@Suppress("TooGenericExceptionCaught", "LongParameterList")
internal fun acquireDynamicPids(
    current: MutableSet<com.maleicacid.tvinput.common.TsPid>,
    next: Set<com.maleicacid.tvinput.common.TsPid>,
    reclaim: (com.maleicacid.tvinput.common.TsPid) -> Unit,
    open: (com.maleicacid.tvinput.common.TsPid) -> Boolean,
    isOpen: (com.maleicacid.tvinput.common.TsPid) -> Boolean,
    failedWhileRequested: MutableSet<com.maleicacid.tvinput.common.TsPid>,
) {
    next
        .filter { (it !in current || !isOpen(it)) && it !in failedWhileRequested }
        .forEach { pid ->
            // 別用途が同じ更新中に残したhandleも含め、開始失敗の記録外で実体を回収する。
            val hadInactive = pid in current && !isOpen(pid)
            reclaim(pid)
            if (hadInactive) current.remove(pid)
            try {
                if (open(pid)) {
                    current += pid
                    failedWhileRequested.remove(pid)
                } else {
                    failedWhileRequested += pid
                }
            } catch (error: RuntimeException) {
                failedWhileRequested += pid
                throw error
            }
        }
}
