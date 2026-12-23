package com.maleicacid.tvinput.aribsi

import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.tis.TunerSelectionPolicy

/**
 * TvProvider 登録用のサービス snapshot を構築する。
 * Rust が返す放送由来の意味事実に、現行 product capability を適用する。
 */
class ServiceListBuilder(
    private val engine: AribSiEngine,
) {
    data class ServiceCompleteness(
        val decision: ServicePolicyDecision,
    ) {
        val serviceKey: ServiceKey get() = decision.serviceKey
        val registrationReady: Boolean get() = decision.registrationReady
        val clearLivePlaybackStaticallyEligible: Boolean get() = decision.clearLivePlaybackStaticallyEligible
        val requiresCas: Boolean get() = decision.requiresCas
        val reasons: List<String> get() = decision.reasons
    }

    data class ServiceSnapshotSummary(
        val completeness: List<ServiceCompleteness>,
    ) {
        val totalKeys: Set<ServiceKey> get() = completeness.mapTo(linkedSetOf()) { it.serviceKey }
        val clearLivePlaybackStaticallyEligibleKeys: Set<ServiceKey>
            // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
            @Suppress("MaxLineLength")
            get() = completeness.filterTo(mutableListOf()) { it.clearLivePlaybackStaticallyEligible }.mapTo(linkedSetOf()) { it.serviceKey }
        val registrationReadyKeys: Set<ServiceKey>
            // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
            @Suppress("MaxLineLength")
            get() = completeness.filterTo(mutableListOf()) { it.registrationReady }.mapTo(linkedSetOf()) { it.serviceKey }
        val total: Int get() = totalKeys.size
        val clearLivePlaybackStaticallyEligible: Int get() = clearLivePlaybackStaticallyEligibleKeys.size
        val registrationReady: Int get() = registrationReadyKeys.size
    }

    fun snapshot(): List<AribService> = engine.serviceRegistrationSnapshot().services

    companion object {
        fun completenessForModel(
            service: AribService,
            facts: ServiceSemanticFacts?,
            expectedSmdBroadcastSystem: BroadcastSystem? = null,
        ): ServiceCompleteness {
            val diagnostic =
                ServicePolicyEvaluator.evaluate(
                    facts = facts,
                    fallbackKey = service.serviceKey,
                    expectedSmdBroadcastSystem = expectedSmdBroadcastSystem,
                )
            return ServiceCompleteness(diagnostic)
        }
    }
}

object ServicePolicyEvaluator {
    private const val SERVICE_TYPE_DIGITAL_TV = 0x01
    private const val SERVICE_TYPE_DIGITAL_AUDIO = 0x02
    private const val SERVICE_TYPE_DATA = 0xc0

    fun expectedSmdBroadcastSystem(profile: Int): BroadcastSystem? =
        when (profile) {
            SiDiscoveryProfile.ISDB_T -> BroadcastSystem.ISDB_T
            SiDiscoveryProfile.BS -> BroadcastSystem.ISDB_S_BS
            SiDiscoveryProfile.CS110 -> BroadcastSystem.ISDB_S_110CS
            else -> null
        }

    // NIT actualで登録済み局の実TSを確認できた場合、残るSDTの受信を再生開始条件にしない。
    fun evaluateLive(
        snapshot: LivePlaybackSnapshot?,
        key: ServiceKey?,
    ): ServicePolicyDecision {
        val facts = snapshot?.semanticFactsByServiceKey?.get(key)
        val system = snapshot?.programs?.discoveryProfile?.let(::expectedSmdBroadcastSystem)
        val earlySdtException =
            snapshot != null && key != null && facts != null && system != null &&
                facts.onlySdtActualMissing && canUseCurrentServiceBeforeSdt(snapshot, key)
        return evaluateWithTablePolicy(
            facts,
            key,
            hasPhysicalTune = true,
            hasInternalTuneKey = true,
            expectedSmdBroadcastSystem = system,
            earlySdtException = earlySdtException,
        )
    }

    private fun canUseCurrentServiceBeforeSdt(
        snapshot: LivePlaybackSnapshot,
        key: ServiceKey,
    ): Boolean =
        snapshot.semanticFactsByServiceKey.keys.none {
            it.transportStreamId == key.transportStreamId && it.serviceId == key.serviceId && it != key
        }

    fun evaluate(
        facts: ServiceSemanticFacts?,
        fallbackKey: ServiceKey? = facts?.serviceKey,
        hasPhysicalTune: Boolean = true,
        hasInternalTuneKey: Boolean = true,
        expectedSmdBroadcastSystem: BroadcastSystem? = null,
    ): ServicePublishabilityDiagnostic =
        evaluateWithTablePolicy(
            facts,
            fallbackKey,
            hasPhysicalTune,
            hasInternalTuneKey,
            expectedSmdBroadcastSystem,
            earlySdtException = false,
        )

    // 同じ入力に対する分岐・項目写像を保持し、処理分割による状態の受け渡しを増やさない。
    // 同じ入力と資源寿命を扱う手順を一続きに確認できる形に保つ。
    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    // 既存の独立した判定入力を、別の状態保持型へ移さない。
    @Suppress("CyclomaticComplexMethod", "LongMethod", "MaxLineLength", "LongParameterList")
    private fun evaluateWithTablePolicy(
        facts: ServiceSemanticFacts?,
        fallbackKey: ServiceKey?,
        hasPhysicalTune: Boolean,
        hasInternalTuneKey: Boolean,
        expectedSmdBroadcastSystem: BroadcastSystem?,
        earlySdtException: Boolean,
    ): ServicePolicyDecision {
        val key = facts?.serviceKey ?: fallbackKey ?: ServiceKey(0, 0, 0)
        if (facts == null) {
            return ServicePolicyDecision(
                serviceKey = key,
                registrationReady = false,
                requiresCas = false,
                caDescriptorsResolved = false,
                reasons = listOf("NO_CURRENT_SERVICE_SEMANTIC_FACTS"),
                state = ServicePolicyState.PENDING,
            )
        }

        var pending = false
        var unsupported = false
        val registrationReasons = mutableListOf<String>()
        registrationReasons += facts.missingComponents
        if (facts.serviceType == null) {
            pending = true
            registrationReasons += "SERVICE_TYPE_UNRESOLVED"
        } else if (
            facts.serviceType !in setOf(SERVICE_TYPE_DIGITAL_TV, SERVICE_TYPE_DIGITAL_AUDIO) &&
            !(facts.serviceType == SERVICE_TYPE_DATA && facts.partialReception)
        ) {
            unsupported = true
            registrationReasons += "UNSUPPORTED_SERVICE_TYPE"
        }
        if (!facts.pmtPidResolved) {
            pending = true
            registrationReasons += "NO_PMT_PID"
        }
        if (!facts.pmtParsed) {
            pending = true
            registrationReasons += "NO_VALID_PMT"
        }
        if (!facts.pcrPidResolved) {
            pending = true
            registrationReasons += "NO_PCR_PID"
        }
        val streams = facts.elementaryStreams
        when (facts.serviceType) {
            SERVICE_TYPE_DIGITAL_TV, SERVICE_TYPE_DATA -> {
                if (streams.none(TunerSelectionPolicy::isSupportedVideoStream)) {
                    registrationReasons +=
                        if (streams.any { it.codecKind == ElementaryStreamKind.VIDEO }) {
                            unsupported = true
                            "NO_SUPPORTED_VIDEO_CODEC"
                        } else {
                            pending = true
                            "NO_VIDEO_ES"
                        }
                }
            }

            SERVICE_TYPE_DIGITAL_AUDIO -> {
                if (streams.none(TunerSelectionPolicy::isSupportedAudioStream)) {
                    registrationReasons +=
                        if (streams.any { it.codecKind == ElementaryStreamKind.AUDIO }) {
                            unsupported = true
                            "NO_SUPPORTED_AUDIO_CODEC"
                        } else {
                            pending = true
                            "NO_AUDIO_ES"
                        }
                }
            }
        }
        if (facts.smd.semanticState != SmdSemanticState.SUPPORTED_BROADCAST) {
            registrationReasons += facts.smd.semanticState.wireValue
        } else if (
            expectedSmdBroadcastSystem != null &&
            facts.smd.broadcastSystem != expectedSmdBroadcastSystem
        ) {
            unsupported = true
            registrationReasons += "UNSUPPORTED_BROADCAST_SYSTEM"
        }
        if (!hasPhysicalTune) registrationReasons += "NO_PHYSICAL_TUNE"
        if (!hasInternalTuneKey) registrationReasons += "NO_INTERNAL_TUNE_KEY"
        val normalizedRegistrationReasons = registrationReasons.distinct().sorted()
        val inputState =
            when {
                unsupported || facts.smd.semanticState == SmdSemanticState.NON_BROADCAST ||
                    facts.smd.semanticState == SmdSemanticState.UNSUPPORTED_BROADCAST_SYSTEM -> ServicePolicyState.UNSUPPORTED

                facts.smd.semanticState == SmdSemanticState.UNDEFINED_BROADCAST_CLASS -> ServicePolicyState.INVALID

                pending || !hasPhysicalTune || !hasInternalTuneKey ||
                    facts.smd.semanticState != SmdSemanticState.SUPPORTED_BROADCAST -> ServicePolicyState.PENDING

                else -> ServicePolicyState.READY
            }
        val state =
            if (inputState == ServicePolicyState.READY && facts.missingComponents.isNotEmpty()) {
                ServicePolicyState.PENDING
            } else {
                inputState
            }
        val registrationReady = state == ServicePolicyState.READY
        return ServicePolicyDecision(
            serviceKey = key,
            registrationReady = registrationReady,
            earlyLiveInputVerified = earlySdtException && inputState == ServicePolicyState.READY,
            requiresCas = facts.requiresCas,
            caDescriptorsResolved = facts.caDescriptorsResolved,
            state = state,
            reasons =
                (
                    normalizedRegistrationReasons +
                        facts.semanticDiagnostics +
                        (if (!facts.caDescriptorsResolved) listOf("CA_DESCRIPTOR_UNRESOLVED") else emptyList())
                ).distinct().sorted(),
        )
    }
}
