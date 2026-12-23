package com.maleicacid.tvinput.aribsi

import com.maleicacid.tvinput.aribsi.generated.CurrentPatPmtPid
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.common.TsPid

object WellKnownSectionPid {
    val PAT: TsPid = TsPid.PAT
    val CAT: TsPid = TsPid.CAT
    val NIT: TsPid = TsPid.NIT
    val SDT_BAT: TsPid = TsPid.SDT_BAT
    val EIT: TsPid = TsPid.EIT
    val TDT: TsPid = TsPid.TDT
}

data class SectionIngestCounter(
    val pid: TsPid,
    val tableId: Int,
    val status: Int,
    val acceptedCount: Int,
    val invalidSectionCount: Int,
    val malformedCount: Int,
    val lastErrorTimeMillis: Long,
)

data class SectionTransportLossSnapshot(
    val inputDeliveryLoss: Int,
    val filterOverflow: Int,
)

@Suppress("TooManyFunctions")
class SectionIngestController(
    private val engine: AribSiEngine,
) {
    private data class MutableCounter(
        var accepted: Int = 0,
        var invalidSection: Int = 0,
        var malformed: Int = 0,
        var lastErrorTimeMillis: Long = 0L,
    )

    @Volatile var inputDeliveryLossCount: Int = 0
        private set

    @Volatile var filterOverflowCount: Int = 0
        private set

    private val droppedByPid = linkedMapOf<TsPid, Int>()
    private var nitActualDroppedCount = 0
    private var nitLastActualDropNs: Long? = null
    private var sdtLastActualDropNs: Long? = null
    private var sdtActualReadCount = 0
    private var sdtOtherReadCount = 0
    private var sdtActualDroppedCount = 0
    private var sdtOtherDroppedCount = 0

    // 同一Session内の別選局でSDT診断値を混同しない。
    @Synchronized
    fun resetForTune() {
        inputDeliveryLossCount = 0
        filterOverflowCount = 0
        droppedByPid.clear()
        resetActualDeliveryDiagnostics()
        sdtActualReadCount = 0
        sdtOtherReadCount = 0
        sdtOtherDroppedCount = 0
        counters.clear()
    }

    // スキャン中も選局ごとにactualの受付拒否を測り、走査全体の喪失数は差分集計に残す。
    @Synchronized
    fun resetActualDeliveryDiagnostics() {
        nitActualDroppedCount = 0
        nitLastActualDropNs = null
        sdtActualDroppedCount = 0
        sdtLastActualDropNs = null
    }

    // 正常長のSDTを既存controller所有者がFilter実体・世代照合後、解析前に観測する。
    // 投入拒否は別の配送喪失数へ記録し、この読取数には含めない。
    @Suppress("MagicNumber")
    @Synchronized
    fun recordSdtRead(
        pid: TsPid,
        tableId: Int,
    ) {
        if (pid != WellKnownSectionPid.SDT_BAT) return
        when (tableId) {
            0x42 -> sdtActualReadCount++
            0x46 -> sdtOtherReadCount++
        }
    }

    @Suppress("MagicNumber")
    @Synchronized
    fun recordInputDeliveryLoss(
        pid: TsPid? = null,
        tableId: Int? = null,
        count: Int = 1,
        lastDropNs: Long? = null,
    ): Boolean {
        var firstActualDrop = false
        inputDeliveryLossCount += count
        if (pid != null) droppedByPid[pid] = (droppedByPid[pid] ?: 0) + count
        if (pid == WellKnownSectionPid.NIT && tableId == 0x40) {
            firstActualDrop = nitActualDroppedCount == 0
            nitActualDroppedCount += count
            nitLastActualDropNs = lastDropNs ?: System.nanoTime()
        }
        if (pid == WellKnownSectionPid.SDT_BAT) {
            when (tableId) {
                0x42 -> {
                    firstActualDrop = sdtActualDroppedCount == 0
                    sdtActualDroppedCount += count
                    sdtLastActualDropNs = lastDropNs ?: System.nanoTime()
                }

                0x46 -> {
                    sdtOtherDroppedCount += count
                }
            }
        }
        return firstActualDrop
    }

    // SDK FilterのoverflowはControllerの入場拒否と別の入力喪失として観測する。
    @Synchronized
    fun recordFilterOverflow() {
        filterOverflowCount++
    }

    @Synchronized
    fun transportLossSnapshot() = SectionTransportLossSnapshot(inputDeliveryLossCount, filterOverflowCount)

    @Suppress("MagicNumber")
    @Synchronized
    fun nitDeliveryDiagnostic(): String {
        val pid = WellKnownSectionPid.NIT
        val actual = counters[Triple(pid, 0x40, SiStatus.OK)]?.accepted ?: 0
        val other = counters[Triple(pid, 0x41, SiStatus.OK)]?.accepted ?: 0
        return "nitActualAccepted=$actual nitOtherAccepted=$other nitPidDropped=${droppedByPid[pid] ?: 0} " +
            nitActualLossDiagnostic()
    }

    private fun nitActualLossDiagnostic(): String =
        "nitActualDropped=$nitActualDroppedCount " +
            "nitLastActualDropNs=$nitLastActualDropNs"

    private fun sdtActualLossTimestamp(): String = sdtLastActualDropNs?.let { " sdtLastActualDropNs=$it" }.orEmpty()

    @Synchronized
    internal fun actualDeliveryLossDiagnostic(): String =
        nitActualLossDiagnostic() + " sdtActualDropped=$sdtActualDroppedCount" + sdtActualLossTimestamp()

    @Suppress("MagicNumber")
    @Synchronized
    fun sdtDeliveryDiagnostic(): String {
        val pid = WellKnownSectionPid.SDT_BAT
        val actual =
            counters.entries
                .filter { it.key.first == pid && it.key.second == 0x42 && it.key.third == SiStatus.OK }
                .sumOf { it.value.accepted }
        val other =
            counters.entries
                .filter { it.key.first == pid && it.key.second == 0x46 && it.key.third == SiStatus.OK }
                .sumOf { it.value.accepted }
        return "sdtActualAccepted=$actual sdtOtherAccepted=$other sdtPidDropped=${droppedByPid[pid] ?: 0} " +
            "sdtActualRead=$sdtActualReadCount sdtOtherRead=$sdtOtherReadCount " +
            "sdtActualDropped=$sdtActualDroppedCount sdtOtherDropped=$sdtOtherDroppedCount" +
            sdtActualLossTimestamp()
    }

    private val counters = linkedMapOf<Triple<TsPid, Int, Int>, MutableCounter>()

    // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
    @Suppress("MagicNumber")
    fun onSection(
        pid: TsPid,
        section: ByteArray,
    ): SiIngestResult {
        val tableId = section.firstOrNull()?.toInt()?.and(0xff) ?: -1
        val result = engine.ingestSection(pid, section)
        record(pid, tableId, result.status)
        return result
    }

    @Synchronized
    fun diagnostics(): List<SectionIngestCounter> =
        counters.map { (key, value) ->
            SectionIngestCounter(
                pid = key.first,
                tableId = key.second,
                status = key.third,
                acceptedCount = value.accepted,
                invalidSectionCount = value.invalidSection,
                malformedCount = value.malformed,
                lastErrorTimeMillis = value.lastErrorTimeMillis,
            )
        }

    @Synchronized
    private fun lossByPidSummary(): String =
        droppedByPid.entries.sortedBy { it.key.value }.joinToString(",") { "${it.key.value}:${it.value}" }

    fun broadcastClockSnapshot(): AribBroadcastClockFact? = engine.broadcastClockSnapshot()

    internal fun registrationForCompletePmt(
        pid: TsPid,
        serviceId: Int,
        section: ByteArray,
    ): ServiceRegistrationSnapshot? = engine.registrationForCompletePmt(pid, serviceId, section)

    internal fun tryRegistrationSnapshot(): ServiceRegistrationSnapshot? = engine.tryServiceRegistrationSnapshot()

    fun pmtPidFromCurrentPat(
        key: ServiceKey,
        section: ByteArray,
    ): CurrentPatPmtPid = engine.pmtPidFromCurrentPat(key, section)

    // 地上SDTの送出種フラグは上位からH・M・L。未確定の局には従来のHを残す。
    @Suppress("MagicNumber")
    internal fun terrestrialEitPids(
        snapshot: ServiceRegistrationSnapshot,
        preferred: Set<ServiceKey>,
        priorOrder: List<TsPid>,
        eitPfActualOnly: Boolean,
        preferBasic: Boolean = false,
    ): List<TsPid> {
        val actual = snapshot.actualTransports.singleOrNull()
        val facts =
            snapshot.semanticFactsByServiceKey.filterKeys {
                TransportKey(it.originalNetwork, it.transportStream) == actual
            }

        val targets = preferred.ifEmpty { facts.keys }
        val complete =
            snapshot.eitInstances
                .filter { EpgSectionPolicy.isComplete(SiDiscoveryProfile.ISDB_T, it) }
                .mapTo(mutableSetOf()) { it.serviceKey to it.pid }
        val pending = mutableSetOf<TsPid>()
        val requested = mutableSetOf<TsPid>()
        for (key in targets) {
            val fact = facts[key]
            val pids =
                EpgSectionPolicy.terrestrialPids(fact?.eitLayerFlags ?: 4).filter {
                    fact?.eitPresentFollowing != false ||
                        (!eitPfActualOnly && it == TsPid.EIT && fact.eitSchedule != false)
                }
            requested += pids
            if (fact?.eitPresentFollowing == true) pending += pids.filter { (key to it) !in complete }
        }
        if (targets.isEmpty()) return listOf(TsPid.EIT)
        val defaultOrder = EpgSectionPolicy.terrestrialPids(7)
        val order = if (preferBasic) defaultOrder.asReversed() else (priorOrder + defaultOrder).distinct()
        // ライブは現在番組の基本送出種を優先する。EPG同期の未完成優先と分離する。
        val initialPriority = if (!preferBasic && priorOrder.isEmpty()) order.filter { it in pending } else emptyList()
        return (initialPriority + order.filter { it in requested }).distinct()
    }

    fun diagnosticSummary(): String =
        "inputDeliveryLoss=$inputDeliveryLossCount filterOverflow=$filterOverflowCount " +
            "lostByPid=${lossByPidSummary()}; " +
            diagnostics().joinToString("; ") { c ->
                "pid=${c.pid.value} table=${c.tableId} status=${c.status} ok=" +
                    "${c.acceptedCount} invalidSection=${c.invalidSectionCount} malformed=${c.malformedCount} " +
                    "lastError=${c.lastErrorTimeMillis}"
            }

    @Synchronized
    private fun record(
        pid: TsPid,
        tableId: Int,
        status: Int,
    ) {
        val counter = counters.getOrPut(Triple(pid, tableId, status)) { MutableCounter() }
        when (statusBucket(status)) {
            "accepted" -> {
                counter.accepted++
            }

            "invalid_section" -> {
                counter.invalidSection++
                counter.lastErrorTimeMillis = System.currentTimeMillis()
            }

            else -> {
                counter.malformed++
                counter.lastErrorTimeMillis = System.currentTimeMillis()
            }
        }
    }

    companion object {
        fun statusBucket(status: Int): String =
            when (status) {
                SiStatus.OK -> "accepted"
                SiStatus.INVALID_SECTION -> "invalid_section"
                else -> "malformed"
            }
    }
}
