package com.maleicacid.tvinput.tis

import com.maleicacid.tvinput.aribsi.EpgSectionPolicy
import com.maleicacid.tvinput.aribsi.ServiceRegistrationSnapshot
import com.maleicacid.tvinput.aribsi.SiDiscoveryProfile
import com.maleicacid.tvinput.aribsi.TransportKey
import com.maleicacid.tvinput.common.ServiceKey

/** 有限な走査操作の必要集合。放送由来の完成状態は同じSI collection snapshotから取得する。 */
internal class SiCollectionRequirements(
    private val mode: ChannelScanController.PublishMode,
    private val profile: Int,
    private val fixedServiceKeys: Set<ServiceKey> = emptySet(),
) {
    data class Key(
        val component: String,
        val onid: Int?,
        val tsid: Int?,
        val sid: Int?,
    )

    data class Status(
        val requirements: Map<Key, Boolean>,
    ) {
        val complete: Boolean get() = requirements.isNotEmpty() && requirements.values.all { it }
        val missing: Set<Key> get() = requirements.filterValues { !it }.keys
    }

    val requiresEit: Boolean get() =
        mode == ChannelScanController.PublishMode.BOOT_EPG_SYNC ||
            mode == ChannelScanController.PublishMode.BACKGROUND_CHANNEL_MAINTENANCE

    fun servicesWithoutRequestedEit(snapshot: ServiceRegistrationSnapshot): Set<ServiceKey> =
        fixedServiceKeys.filterTo(linkedSetOf()) { key ->
            snapshot.isActualPfNotBroadcast(key) && snapshot.semanticFactsByServiceKey[key]?.eitSchedule == false
        }

    // 同じ入力に対する分岐・項目写像を保持し、処理分割による状態の受け渡しを増やさない。
    // 同じ入力と資源寿命を扱う手順を一続きに確認できる形に保つ。
    // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("CyclomaticComplexMethod", "LongMethod", "MagicNumber", "MaxLineLength")
    fun evaluate(snapshot: ServiceRegistrationSnapshot): Status {
        val targets =
            if (mode == ChannelScanController.PublishMode.SETUP_SCAN) {
                snapshot.services.map { it.serviceKey }.filterTo(linkedSetOf()) {
                    TransportKey(it.originalNetwork, it.transportStream) in snapshot.actualTransports
                }
            } else {
                fixedServiceKeys
            }
        val programTargets = if (requiresEit) targets - servicesWithoutRequestedEit(snapshot) else targets
        val transports = targets.mapTo(linkedSetOf()) { it.originalNetworkId to it.transportStreamId }
        val result = linkedMapOf<Key, Boolean>()

        fun require(
            key: Key,
            complete: Boolean,
        ) {
            result[key] = result[key] != false && complete
        }

        fun requireTable(
            component: String,
            onid: Int? = null,
            tsid: Int? = null,
            sid: Int? = null,
        ) {
            val rows =
                snapshot.tableRequirements.filter {
                    it.component == component && it.originalNetworkId == onid &&
                        it.transportStreamId == tsid && it.serviceId == sid
                }
            require(Key(component, onid, tsid, sid), rows.isNotEmpty() && rows.all { it.complete })
        }
        requireTable("PAT")
        for ((onid, tsid) in transports) {
            requireTable("SDT", onid, tsid)
            requireTable("NIT", onid, tsid)
        }
        val supplemental =
            when (profile) {
                SiDiscoveryProfile.ISDB_T -> emptyList()
                SiDiscoveryProfile.BS -> listOf("SDT-other")
                SiDiscoveryProfile.CS110 -> listOf("SDT-other", "NIT-other")
                else -> error("未対応のSI収集profileです: $profile")
            }
        for (component in supplemental) {
            val rows = snapshot.tableRequirements.filter { it.component == component && it.required }
            if (rows.isEmpty()) require(Key(component, null, null, null), false)
        }
        // 六つのSI項目は位置ではなく名前で読み、生成DTOのcomponentN順序に結合しない。
        for (@Suppress("DestructuringDeclaration") table in snapshot.tableRequirements.filter { it.required }) {
            val scope = table.originalNetworkId to table.transportStreamId
            val pmtOutsideTargets =
                table.component == "PMT" && table.serviceId != null && targets.isNotEmpty() &&
                    programTargets.none {
                        it.originalNetworkId == scope.first && it.transportStreamId == scope.second &&
                            it.serviceId == table.serviceId
                    }
            val transportOutsideTargets =
                table.component in setOf("SDT", "NIT") && table.transportStreamId != null &&
                    transports.isNotEmpty() && scope !in transports
            val outsideTargets = pmtOutsideTargets || transportOutsideTargets
            if (outsideTargets) {
                continue
            }
            require(Key(table.component, table.originalNetworkId, table.transportStreamId, table.serviceId), table.complete)
        }
        if (targets.isEmpty()) require(Key("TARGET_SERVICE", null, null, null), false)
        for (key in programTargets) {
            requireTable("PMT", key.originalNetworkId, key.transportStreamId, key.serviceId)
            require(
                Key("SERVICE_FACTS", key.originalNetworkId, key.transportStreamId, key.serviceId),
                key in snapshot.semanticFactsByServiceKey,
            )
            if (requiresEit && snapshot.semanticFactsByServiceKey[key]?.eitPresentFollowing != false) {
                require(
                    Key("EIT_PF_ACTUAL", key.originalNetworkId, key.transportStreamId, key.serviceId),
                    EpgSectionPolicy.hasCompleteActualPf(
                        profile,
                        snapshot.eitInstances,
                        key,
                        snapshot.semanticFactsByServiceKey[key]?.eitLayerFlags,
                    ),
                )
            }
            if (requiresEit && snapshot.semanticFactsByServiceKey[key]?.eitSchedule != false) {
                require(
                    Key("EIT_SCHEDULE_ACTUAL", key.originalNetworkId, key.transportStreamId, key.serviceId),
                    snapshot.eitInstances.any {
                        it.serviceKey == key && it.tableId == EpgSectionPolicy.SCHEDULE_ACTUAL_FIRST && it.currentNextIndicator &&
                            it.complete && !it.inconsistent && it.safeSections.containsAll(it.receivedSections)
                    },
                )
            }
        }
        return Status(result)
    }
}

internal fun ServiceRegistrationSnapshot.isActualPfNotBroadcast(key: ServiceKey): Boolean =
    semanticFactsByServiceKey[key]?.eitPresentFollowing == false &&
        TransportKey(key.originalNetwork, key.transportStream) in actualTransports
