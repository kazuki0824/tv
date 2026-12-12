package com.maleicacid.tvinput.aribsi

import android.util.Log
import com.maleicacid.tvinput.aribsi.generated.AacAdtsConfigurationDto
import com.maleicacid.tvinput.aribsi.generated.AacConfigurationMatchDto
import com.maleicacid.tvinput.aribsi.generated.AacConfigurationProbeDto
import com.maleicacid.tvinput.aribsi.generated.AacFramePresentationDto
import com.maleicacid.tvinput.aribsi.generated.AacFrontPairDto
import com.maleicacid.tvinput.aribsi.generated.AacProbeStatusDto
import com.maleicacid.tvinput.aribsi.generated.AdtsConfigurationDto
import com.maleicacid.tvinput.aribsi.generated.SiCollectionSnapshotDto
import com.maleicacid.tvinput.common.LogTags
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.common.TsPid

class NativeParserCleanupException(
    val status: Int,
) : IllegalStateException("ネイティブ解析器の解放に失敗しました status=$status")

enum class NativeSiFailureReason {
    MODULE_ABNORMAL,
    REGISTRY_POISONED,
    PARSER_POISONED,
    INVALID_HANDLE,
    IDENTITY_EXHAUSTED,
    JNI_INPUT,
    JNI_OUTPUT,
}

class NativeSiException(
    reasonCode: String,
    message: String,
) : IllegalStateException(message) {
    val reason: NativeSiFailureReason = NativeSiFailureReason.valueOf(reasonCode)
}

class AacConfigurationProbeException(
    message: String,
    val disproved: Boolean,
) : IllegalArgumentException(message)

// 同じ所有者の状態と解放順を維持し、行数だけを理由に責務を分割しない。
// 同じ状態・境界を扱う操作群を一つの所有者に保つ。
@Suppress("LargeClass", "TooManyFunctions")
class NativeAribSiParser : AutoCloseable {
    private var handle: Long = nativeCreate()
    private var discoveryProfile: Int = 0
    private val epgPublication = EpgPublicationPolicy()

    fun buildChannelProviderData(requestJson: String): String {
        val result = nativeBuildChannelProviderData(requestJson)
        return requireNativeString(result)
    }

    fun buildProgramProviderData(
        requestJson: String,
        existing: ByteArray?,
    ): String {
        val result = nativeBuildProgramProviderData(requestJson, existing)
        return requireNativeString(result)
    }

    fun buildProgramKey(
        onid: Int,
        tsid: Int,
        sid: Int,
        eventId: Int,
    ): String = requireNativeString(nativeBuildProgramKey(onid, tsid, sid, eventId))

    fun extractProgramKeyResult(providerData: ByteArray): String {
        val result = nativeExtractProgramKeyResult(providerData)
        return requireNativeString(result)
    }

    fun decodeChannelProviderData(providerData: ByteArray): String {
        val result = nativeDecodeChannelProviderData(providerData)
        return requireNativeString(result)
    }

    fun ingestSection(
        pid: TsPid,
        section: ByteArray,
    ): Int {
        check(handle != 0L) { "ネイティブ解析器は終了済みです" }
        return nativeIngestSection(handle, pid.value, section)
    }

    internal fun hasCompletePmtSection(
        pid: TsPid,
        serviceId: Int,
        section: ByteArray,
    ): Boolean {
        check(handle != 0L) { "ネイティブ解析器は終了済みです" }
        val result = nativeHasCompletePmtSection(handle, pid.value, serviceId, section)
        if (result !in 0..1) throw NativeSiException("JNI_OUTPUT", "PMT sectionの照合結果を受信できませんでした")
        return result == 1
    }

    @Synchronized
    fun broadcastClockSnapshot(): AribBroadcastClockFact? = readNativeTransaction().broadcastClock

    @Synchronized
    fun pmtPidsForSectionFilters(): Set<TsPid> {
        check(handle != 0L) { "ネイティブ解析器は終了済みです" }
        val values =
            nativeSnapshotPmtPidsForSectionFilters(handle)
                ?: throw NativeSiException("JNI_OUTPUT", "JNIがPMT PID snapshotを返しませんでした")
        return values.mapIndexedTo(linkedSetOf()) { index, value ->
            requireNotNull(TsPid.fromOrNull(value)) {
                "native PMT PID が範囲外です index=$index"
            }
        }
    }

    fun setDiscoveryProfile(profile: Int) {
        check(nativeSetDiscoveryProfile(handle, profile) == SiStatus.OK) {
            "SI discovery profileを設定できません profile=$profile"
        }
        discoveryProfile = profile
    }

    @Synchronized
    fun takeProgramPublishSnapshot(): ProgramPublishSnapshot = buildProgramPublishSnapshot(readNativeTransaction())

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Synchronized
    fun serviceRegistrationSnapshot(): ServiceRegistrationSnapshot {
        check(handle != 0L) { "ネイティブ解析器は終了済みです" }
        val snapshot =
            nativeSiCollectionSnapshotTyped(handle)
                ?: throw NativeSiException("JNI_OUTPUT", "JNIがSI collection snapshotを返しませんでした")
        return snapshot.toDomainServiceRegistrationSnapshot()
    }

    @Synchronized
    fun tryServiceRegistrationSnapshot(): ServiceRegistrationSnapshot? {
        check(handle != 0L) { "ネイティブ解析器は終了済みです" }
        val snapshot = nativeTrySiCollectionSnapshotTyped(handle) ?: return null
        return snapshot.toDomainServiceRegistrationSnapshot()
    }

    @Synchronized
    fun casDiscoverySnapshot(): CasDiscoverySnapshot {
        val snapshot = readNativeTransaction()
        return CasDiscoverySnapshot(
            services = snapshot.services,
            caMetadata = snapshot.caMetadata,
            pmtPids = snapshot.pmtPids,
            catEmmPids =
                snapshot.catCaMetadata
                    .mapNotNull { it.emmPid }
                    .distinct()
                    .sorted(),
            diagnostics = descriptorDiagnosticsFromEvents(snapshot.events),
            malformedCaDescriptorDiagnostics = snapshot.malformedCaDescriptorDiagnostics,
        )
    }

    @Synchronized
    fun livePlaybackSnapshot(): LivePlaybackSnapshot {
        val snapshot = readNativeTransaction()
        return LivePlaybackSnapshot(
            programs = buildProgramPublishSnapshot(snapshot),
            ingestSequence = snapshot.ingestSequence,
            services = snapshot.services,
            caMetadata = snapshot.caMetadata,
            effectiveCaMetadata = snapshot.effectiveCaMetadata + snapshot.catCaMetadata,
            pmtPids = snapshot.pmtPids,
            catEmmPids =
                snapshot.catCaMetadata
                    .mapNotNull { it.emmPid }
                    .distinct()
                    .sorted(),
            semanticFactsByServiceKey = snapshot.serviceSemanticFacts.associateBy { it.serviceKey },
            descriptorDiagnostics = descriptorDiagnosticsFromEvents(snapshot.events),
            parserDiagnostics = snapshot.parserDiagnostics,
            malformedCaDescriptorDiagnostics = snapshot.malformedCaDescriptorDiagnostics,
        )
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    private fun buildProgramPublishSnapshot(snapshot: NativeSiSnapshot): ProgramPublishSnapshot {
        val serviceFacts = snapshot.serviceSemanticFacts.associateBy { it.serviceKey }
        val publication =
            epgPublication.project(
                discoveryProfile,
                snapshot.events,
                snapshot.eitInstances,
                serviceFacts,
            )
        // PMT由来のSID別診断は一意に確認できた受信TSのサービスにだけ対応させる。
        val actual = snapshot.transportSemanticFacts.singleOrNull { it.sdtActual }
        val malformedCaCounts =
            actual
                ?.let { transport ->
                    snapshot.malformedCaDescriptorCountByServiceId.entries.associate { (service, count) ->
                        ServiceKey(transport.originalNetworkId, transport.transportStreamId, service.value) to count
                    }
                }.orEmpty()
        return ProgramPublishSnapshot(
            discoveryProfile = discoveryProfile,
            ingestSequence = snapshot.ingestSequence,
            events = publication.events,
            updateWindows = publication.windows,
            authoritativeProgramKeysByService = publication.authoritativeProgramKeysByService,
            eitInstances = publication.instances,
            excludedEventDescriptorFacts =
                publication.excludedEvents.map { event ->
                    ExcludedEventDescriptorFacts(event.serviceKey, event.stableIdentity, event.eventId, event.source, event.descriptors)
                },
            semanticFactsByServiceKey = serviceFacts,
            descriptorDiagnostics = descriptorDiagnosticsFromEvents(snapshot.events),
            parserDiagnostics = snapshot.parserDiagnostics,
            malformedCaDescriptorCountByServiceKey = malformedCaCounts,
        )
    }

    private fun descriptorDiagnosticsFromEvents(events: List<AribEvent>): List<DescriptorDiagnostic> =
        events.flatMap { event ->
            event.descriptors.diagnostics.descriptorDiagnostics
        }

    private fun readNativeTransaction(): NativeSiSnapshot {
        check(handle != 0L) { "ネイティブ解析器は終了済みです" }
        val transport =
            nativeSnapshotBulkTyped(handle)
                ?: throw NativeSiException("JNI_OUTPUT", "JNIがtyped SI snapshotを返しませんでした")
        val snapshot = transport.toDomainSnapshot()
        return snapshot.copy(
            events = attachServiceComponentsToEvents(snapshot.events, snapshot.serviceSemanticFacts),
        )
    }

    // Service stream事実をevent componentへ投影するTIS policyだけをKotlin側に残す。
    @Suppress("MaxLineLength")
    private fun attachServiceComponentsToEvents(
        events: List<AribEvent>,
        services: List<ServiceSemanticFacts>,
    ): List<AribEvent> {
        if (events.isEmpty() || services.isEmpty()) return events
        val componentsByService =
            services.associate {
                it.serviceKey to
                    AribComponentProjectionPolicy.componentsForStreams(it.elementaryStreams)
            }
        return events.map { event ->
            val serviceComponents = componentsByService[event.serviceKey]
            val components =
                if (serviceComponents == null) {
                    event.descriptors.components
                } else {
                    AribComponentProjectionPolicy.mergeEventAndServiceComponents(
                        event.descriptors.components,
                        serviceComponents,
                    )
                }
            event.copy(descriptors = event.descriptors.copy(components = components))
        }
    }

    fun decodeAribString(bytes: ByteArray): String = requireNativeString(nativeDecodeAribString(bytes))

    override fun close() {
        val current = handle
        if (current != 0L) {
            val status = nativeDestroy(current)
            if (status != SiStatus.OK) throw NativeParserCleanupException(status)
            handle = 0L
        }
    }

    private external fun nativeBuildChannelProviderData(requestJson: String): String?

    private external fun nativeBuildProgramProviderData(
        requestJson: String,
        existing: ByteArray?,
    ): String?

    private external fun nativeBuildProgramKey(
        onid: Int,
        tsid: Int,
        sid: Int,
        eventId: Int,
    ): String?

    private external fun nativeExtractProgramKeyResult(providerData: ByteArray): String?

    private external fun nativeDecodeChannelProviderData(providerData: ByteArray): String?

    private external fun nativeCreate(): Long

    private external fun nativeDestroy(handle: Long): Int

    private external fun nativeIngestSection(
        handle: Long,
        pid: Int,
        section: ByteArray,
    ): Int

    private external fun nativeHasCompletePmtSection(
        handle: Long,
        pid: Int,
        serviceId: Int,
        section: ByteArray,
    ): Int

    private external fun nativeSetDiscoveryProfile(
        handle: Long,
        profile: Int,
    ): Int

    private external fun nativeSnapshotBulkTyped(handle: Long): com.maleicacid.tvinput.aribsi.generated.BulkSnapshotDto?

    private external fun nativeSiCollectionSnapshotTyped(handle: Long): SiCollectionSnapshotDto?

    private external fun nativeTrySiCollectionSnapshotTyped(handle: Long): SiCollectionSnapshotDto?

    private external fun nativeSnapshotPmtPidsForSectionFilters(handle: Long): IntArray?

    private external fun nativeDecodeAribString(bytes: ByteArray): String?

    companion object {
        private const val MAX_SIGNALED_ASC_BYTES = 255

        private fun requireNativeString(value: String?): String {
            if (value == null) {
                throw NativeSiException("JNI_OUTPUT", "JNIが例外なしのnullを返しました")
            }
            return value
        }

        // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
        @Suppress("MagicNumber")
        private fun codecConfigBytes(
            value: String,
            maximumBytes: Int,
        ): ByteArray {
            require(
                value.isNotEmpty() && value.length <= maximumBytes * 2 && value.length % 2 == 0 &&
                    value.all { it.digitToIntOrNull(16) != null },
            ) {
                "AudioSpecificConfigのhexが不正です"
            }
            return value.chunked(2).map { it.toInt(16).toByte() }.toByteArray()
        }

        // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
        // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
        @Suppress("MagicNumber", "MaxLineLength")
        internal fun probeAacConfiguration(
            adts: ByteArray,
            ascHex: String?,
            inferMissingPceLayout: Boolean = false,
            requireVerifiedPce: Boolean = false,
        ): AribAacConfiguration? =
            nativeProbeAacConfiguration(
                adts,
                ascHex?.let { codecConfigBytes(it, MAX_SIGNALED_ASC_BYTES) },
                inferMissingPceLayout,
                requireVerifiedPce,
            ).toAacConfiguration()

        @Suppress("ReturnCount")
        internal fun configurationFromObservation(
            observed: AacFramePresentationDto,
            ascHex: String? = null,
            inferMissingPceLayout: Boolean = false,
        ): AribAacConfiguration? {
            if (ascHex == null) observed.inBandConfiguration?.let { return it.toAacConfiguration() }
            val header = observed.configuration ?: return null
            val order = observed.elementOrder?.takeIf { inferMissingPceLayout && !observed.hasProgramConfig }
            if (ascHex == null && order == null) return null
            if (ascHex != null && (!observed.hasProgramConfig || observed.inBandConfiguration == null)) return null
            return nativeConfigurationFromAacObservation(
                ascHex?.let { codecConfigBytes(it, MAX_SIGNALED_ASC_BYTES) },
                header.mpegId,
                header.profile,
                header.samplingFrequencyIndex,
                header.channelConfiguration,
                order ?: -1,
            ).toAacConfiguration()
        }

        private fun AacConfigurationProbeDto.toAacConfiguration(): AribAacConfiguration? =
            when (status) {
                AacProbeStatusDto.Pending -> {
                    null
                }

                AacProbeStatusDto.Invalid -> {
                    throw AacConfigurationProbeException(checkNotNull(reason), disproved)
                }

                AacProbeStatusDto.Ready -> {
                    checkNotNull(configuration).toAacConfiguration()
                }
            }

        @Suppress("MagicNumber")
        private fun AacAdtsConfigurationDto.toAacConfiguration(): AribAacConfiguration =
            AribAacConfiguration(
                audioObjectType,
                samplingFrequency,
                extensionSamplingFrequency,
                channelConfiguration,
                channelCount,
                codecConfigBytes(audioSpecificConfigHex, 512),
            )

        @JvmStatic private external fun configuredFrontPair(asc: ByteArray): AacFrontPairDto?

        internal fun frontPairForDecoder(asc: ByteArray): AacFrontPairDto? = configuredFrontPair(asc)

        @JvmStatic
        private external fun nativeSameAacDecoderConfiguration(
            first: ByteArray,
            second: ByteArray,
            inBandPce: Boolean,
        ): Boolean

        internal fun sameAacDecoderConfiguration(
            first: ByteArray,
            second: ByteArray,
            inBandPce: Boolean = false,
        ): Boolean = nativeSameAacDecoderConfiguration(first, second, inBandPce)

        @JvmStatic
        private external fun nativeAacAscWithSubmittedMixdown(
            configured: ByteArray,
            submitted: ByteArray,
        ): ByteArray?

        internal fun aacAscWithSubmittedMixdown(
            configured: ByteArray,
            submitted: ByteArray,
        ): ByteArray? = nativeAacAscWithSubmittedMixdown(configured, submitted)

        @JvmStatic
        private external fun nativeSameAacCoreConfiguration(
            first: ByteArray,
            second: ByteArray,
        ): AacConfigurationMatchDto

        internal fun sameAacCoreConfiguration(
            first: ByteArray,
            second: ByteArray,
        ): Boolean? = nativeSameAacCoreConfiguration(first, second).matches

        internal fun sameSignaledAacDecoderConfiguration(
            first: String,
            second: String,
        ): Boolean =
            try {
                sameAacDecoderConfiguration(signaledAacAsc(first), signaledAacAsc(second))
            } catch (_: IllegalArgumentException) {
                false
            } catch (error: NativeSiException) {
                Log.w(LogTags.ARIBSI, "PMTのAAC構成を照合できません reason=${error.reason}", error)
                false
            }

        @JvmStatic
        private external fun nativeSameEffectiveAacDecoderConfiguration(
            configured: ByteArray,
            submitted: ByteArray,
            requested: ByteArray,
        ): Boolean

        internal fun sameEffectiveAacDecoderConfiguration(
            configured: ByteArray,
            submitted: ByteArray?,
            requested: ByteArray,
        ): Boolean =
            if (submitted == null) {
                sameAacDecoderConfiguration(configured, requested)
            } else {
                nativeSameEffectiveAacDecoderConfiguration(configured, submitted, requested)
            }

        internal fun signaledAacAsc(hex: String): ByteArray = codecConfigBytes(hex, MAX_SIGNALED_ASC_BYTES)

        @JvmStatic
        private external fun nativeMatchesInheritedAacConfiguration(
            frame: ByteArray,
            asc: ByteArray,
            headerOnly: Boolean,
        ): AacConfigurationMatchDto

        internal fun inspectInheritedAacConfiguration(
            frame: ByteArray,
            asc: ByteArray,
            headerOnly: Boolean = false,
        ): AacConfigurationMatchDto = nativeMatchesInheritedAacConfiguration(frame, asc, headerOnly)

        internal fun observedAacHeaderMismatch(
            frame: AacFramePresentationDto,
            ascHex: String,
        ): Boolean {
            val configuration = frame.configuration ?: return false
            return nativeMatchesObservedAacConfiguration(
                configuration.samplingFrequencyIndex,
                configuration.channelConfiguration,
                -1,
                signaledAacAsc(ascHex),
            ) == AacConfigurationMatchDto.Mismatch
        }

        internal fun matchesInheritedAacConfiguration(
            frame: ByteArray,
            asc: ByteArray,
            headerOnly: Boolean = false,
        ): Boolean? = inspectInheritedAacConfiguration(frame, asc, headerOnly).matches

        internal fun signaledAacHeaderMismatch(
            frame: ByteArray,
            ascHex: String,
        ): Boolean {
            val asc = codecConfigBytes(ascHex, MAX_SIGNALED_ASC_BYTES)
            return matchesInheritedAacConfiguration(frame, asc, headerOnly = true) == false
        }

        @JvmStatic
        private external fun nativeMatchesObservedAacConfiguration(
            samplingFrequencyIndex: Int,
            channelConfiguration: Int,
            elementOrder: Int,
            asc: ByteArray,
        ): AacConfigurationMatchDto

        internal fun matchesObservedAacConfiguration(
            frame: AacFramePresentationDto,
            asc: ByteArray,
        ): Boolean? {
            val configuration = checkNotNull(frame.configuration)
            return nativeMatchesObservedAacConfiguration(
                configuration.samplingFrequencyIndex,
                configuration.channelConfiguration,
                frame.elementOrder ?: -1,
                asc,
            ).matches
        }

        @JvmStatic private external fun probeDualMono(frame: ByteArray): AacFramePresentationDto?

        internal fun adtsPresentation(frame: ByteArray): AacFramePresentationDto =
            probeDualMono(frame) ?: throw NativeSiException("JNI_OUTPUT", "JNIがAACフレーム判定を返しませんでした")

        // 放送ヘッダのフィールドをJNIで個別に渡す。
        @Suppress("LongParameterList")
        @JvmStatic
        private external fun nativeKeepsFixedAdts(
            prefix: Long,
            protectedPayloadStart: Int,
            frameLength: Int,
            mpegId: Int,
            profile: Int,
            samplingFrequencyIndex: Int,
            channelConfiguration: Int,
        ): Boolean

        internal fun matchesConfirmedAdts(
            prefix: Long,
            protectedPayloadStart: Int,
            frameLength: Int,
            confirmedConfiguration: AdtsConfigurationDto,
        ): Boolean =
            nativeKeepsFixedAdts(
                prefix,
                protectedPayloadStart,
                frameLength,
                confirmedConfiguration.mpegId,
                confirmedConfiguration.profile,
                confirmedConfiguration.samplingFrequencyIndex,
                confirmedConfiguration.channelConfiguration,
            )

        @JvmStatic
        private external fun nativeProbeAacConfiguration(
            adts: ByteArray,
            asc: ByteArray?,
            inferMissingPceLayout: Boolean,
            requireVerifiedPce: Boolean,
        ): AacConfigurationProbeDto

        // 構文確認済みのDTOだけから構成を投影する。AUのbytesは受け取らない。
        @Suppress("LongParameterList")
        @JvmStatic
        private external fun nativeConfigurationFromAacObservation(
            asc: ByteArray?,
            mpegId: Int,
            profile: Int,
            samplingFrequencyIndex: Int,
            channelConfiguration: Int,
            elementOrder: Int,
        ): AacConfigurationProbeDto

        init {
            System.loadLibrary("maleicacid_arib_si_engine_jni")
        }
    }
}

internal val AacConfigurationMatchDto.matches: Boolean?
    get() =
        when (this) {
            AacConfigurationMatchDto.Match -> true
            AacConfigurationMatchDto.Mismatch -> false
            AacConfigurationMatchDto.Corrupt, AacConfigurationMatchDto.Unknown -> null
        }
