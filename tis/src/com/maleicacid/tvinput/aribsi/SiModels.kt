package com.maleicacid.tvinput.aribsi

import com.maleicacid.tvinput.common.NetworkId16
import com.maleicacid.tvinput.common.ServiceId16
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.common.TransportStreamId16
import com.maleicacid.tvinput.common.TsPid

object SiStatus {
    const val OK = 0
    const val INVALID_HANDLE = -1
    const val INVALID_SECTION = -3
    const val MALFORMED_DESCRIPTOR = -4
    const val INTERNAL_ERROR = -7
}

object SiDiscoveryProfile {
    const val ISDB_T: Int = 0
    const val BS: Int = 1
    const val CS110: Int = 2
}

data class SiIngestResult(
    val pid: TsPid,
    val status: Int,
)

enum class CaDescriptorScope { PROGRAM, ES }

data class CaDescriptor(
    val caSystemId: Int,
    val caPid: TsPid?,
    val scope: CaDescriptorScope,
    val esPid: TsPid?,
    val rawDescriptor: ByteArray,
    val privateData: ByteArray = ByteArray(0),
) {
    override fun equals(other: Any?): Boolean {
        if (this === other) return true
        if (other !is CaDescriptor) return false
        return caSystemId == other.caSystemId && caPid == other.caPid && scope == other.scope && esPid == other.esPid &&
            rawDescriptor.contentEquals(other.rawDescriptor) &&
            privateData.contentEquals(other.privateData)
    }

    override fun hashCode(): Int {
        var result = caSystemId
        result = 31 * result + (caPid?.value ?: 0)
        result = 31 * result + scope.hashCode()
        result = 31 * result + (esPid?.value ?: 0)
        result = 31 * result + rawDescriptor.contentHashCode()
        result = 31 * result + privateData.contentHashCode()
        return result
    }
}

data class AribAvcSignaling(
    val profileIdc: Int,
    val constraintFlags: Int,
    val levelIdc: Int,
)

data class AribAudioConfigHeader(
    val audioObjectType: Int,
    val samplingFrequency: Int,
    val channelConfiguration: Int,
    val extensionSamplingFrequency: Int?,
    val coreAudioObjectType: Int?,
    val channelCount: Int? = null,
)

data class AribAacConfiguration(
    val audioObjectType: Int,
    val samplingFrequency: Int,
    val extensionSamplingFrequency: Int?,
    val channelConfiguration: Int,
    val channelCount: Int,
    val audioSpecificConfig: ByteArray,
) {
    override fun equals(other: Any?): Boolean {
        if (this === other) return true
        if (other !is AribAacConfiguration) return false
        return audioObjectType == other.audioObjectType &&
            samplingFrequency == other.samplingFrequency &&
            extensionSamplingFrequency == other.extensionSamplingFrequency &&
            channelConfiguration == other.channelConfiguration &&
            channelCount == other.channelCount &&
            audioSpecificConfig.contentEquals(other.audioSpecificConfig)
    }

    override fun hashCode(): Int {
        var result = audioObjectType
        result = 31 * result + samplingFrequency
        result = 31 * result + (extensionSamplingFrequency ?: 0)
        result = 31 * result + channelConfiguration
        result = 31 * result + channelCount
        result = 31 * result + audioSpecificConfig.contentHashCode()
        return result
    }
}

data class AribCodecFacts(
    val avc: AribAvcSignaling? = null,
    val audioConfigHex: String? = null,
    val audioConfigHeader: AribAudioConfigHeader? = null,
    val rawDescriptorsHex: String? = null,
    val profileLevel: String? = null,
    val resolved: Boolean = true,
)

data class AribElementaryStream(
    val elementaryPid: TsPid,
    val streamType: Int,
    val componentTag: Int?,
    val componentType: Int?,
    val streamContent: Int?,
    val languageCodes: List<String> = emptyList(),
    val dataComponentId: Int? = null,
    val captionDmf: Int? = null,
    val captionTiming: Int? = null,
    val automaticPresentationOnReception: Boolean? = null,
    val isCaption: Boolean = false,
    val isSuperimpose: Boolean = false,
    val codec: String? = null,
    val codecKind: ElementaryStreamKind? = null,
    val codecFacts: AribCodecFacts = AribCodecFacts(),
)

data class AribService(
    val serviceKey: ServiceKey,
    val name: String?,
    val providerName: String? = null,
    val serviceType: Int? = null,
    val pmtPid: TsPid? = null,
    val pcrPid: TsPid? = null,
    val freeCaMode: Boolean? = null,
    val streams: List<AribElementaryStream> = emptyList(),
    val serviceScopedCaDescriptors: List<CaDescriptor> = emptyList(),
)

data class AribBroadcastClockFact(
    val tableId: Int,
    val mjd: Int,
    val millisOfDay: Long,
)

data class AribTransport(
    val originalNetwork: NetworkId16,
    val transportStream: TransportStreamId16,
    val networkName: String? = null,
    val transportStreamName: String? = null,
    val sdtActual: Boolean = false,
    val remoteControlKeyId: Int? = null,
) {
    val originalNetworkId: Int get() = originalNetwork.value
    val transportStreamId: Int get() = transportStream.value
}

data class AribExtendedItem(
    val languageCode: String,
    val itemDescription: String,
    val itemText: String,
)

data class AribShortEventText(
    val languageCode: String,
    val title: String,
    val text: String,
    val parseStatus: SiParseStatus = SiParseStatus.OK,
)

data class AribExtendedEventText(
    val languageCode: String,
    val text: String,
    val parseStatus: SiParseStatus = SiParseStatus.OK,
)

data class AribParentalRating(
    val countryCode: String,
    val rawRatingByte: Int,
    val parseStatus: SiParseStatus = SiParseStatus.OK,
)

data class AribContentGenre(
    val level1: Int,
    val level2: Int,
    val userNibble: Int = 0,
    val aribName: String = "",
    val parseStatus: SiParseStatus = SiParseStatus.OK,
)

data class AribEventGroupReference(
    val service: ServiceId16,
    val eventId: Int,
) {
    val serviceId: Int get() = service.value
}

data class AribOtherNetworkEventGroupReference(
    val originalNetwork: NetworkId16,
    val transportStream: TransportStreamId16,
    val service: ServiceId16,
    val eventId: Int,
) {
    val originalNetworkId: Int get() = originalNetwork.value
    val transportStreamId: Int get() = transportStream.value
    val serviceId: Int get() = service.value
}

data class AribEventGroup(
    val groupType: Int,
    val events: List<AribEventGroupReference> = emptyList(),
    val otherNetworkEvents: List<AribOtherNetworkEventGroupReference> = emptyList(),
    val privateDataHex: String = "",
    val parseStatus: SiParseStatus = SiParseStatus.OK,
)

data class AribComponentGroup(
    val componentGroupId: Int,
    val componentTags: List<Int> = emptyList(),
)

data class AribComponentGroupDescriptor(
    val componentGroupType: Int,
    val groups: List<AribComponentGroup> = emptyList(),
    val parseStatus: SiParseStatus = SiParseStatus.OK,
)

data class AribLinkage(
    val linkageType: Int,
    val serviceKey: ServiceKey,
    val privateDataPrefixHex: String = "",
    val parseStatus: SiParseStatus = SiParseStatus.OK,
) {
    val originalNetworkId: Int get() = serviceKey.originalNetworkId
    val transportStreamId: Int get() = serviceKey.transportStreamId
    val serviceId: Int get() = serviceKey.serviceId
}

data class AribFreeCaMode(
    val raw: Int?,
    val scrambled: Boolean?,
    val parseStatus: SiParseStatus = SiParseStatus.OK,
)

data class AribSeries(
    val seriesId: Int?,
    val repeatLabel: Int = 0,
    val programPattern: Int = 0,
    val expireDateValid: Boolean = false,
    val expireDate: Int? = null,
    val episodeNumber: Int?,
    val lastEpisodeNumber: Int?,
    val name: String?,
    val parseStatus: SiParseStatus = SiParseStatus.OK,
)

data class AribComponentEntry(
    val esPid: TsPid?,
    val streamType: Int? = null,
    val streamContent: Int? = null,
    val componentTag: Int? = null,
    val componentType: Int? = null,
    val codec: String? = null,
    val language: String? = null,
    val secondLanguage: String? = null,
    val channelConfiguration: String? = null,
    val simulcastGroupTag: Int? = null,
    val samplingRate: Int? = null,
    val samplingInfo: String? = null,
    val text: String? = null,
    val sourceDescriptor: String? = null,
    val resolution: String? = null,
    val scan: String? = null,
    val aspect: String? = null,
    val profileLevel: String? = null,
    val dataComponentId: Int? = null,
    val captionDmf: Int? = null,
    val captionTiming: Int? = null,
    val automaticPresentationOnReception: Boolean? = null,
    val captionServiceKind: String? = null,
    val main: Boolean? = null,
    val multiLingual: Boolean? = null,
    val qualityIndicator: Int? = null,
    val parseStatus: SiParseStatus = SiParseStatus.OK,
    val channelCount: Int? = null,
    val sampleRateHz: Int? = null,
    val audioDescription: Boolean? = null,
    val hardOfHearing: Boolean? = null,
    val dualMono: Boolean? = null,
)

data class AribComponents(
    val video: List<AribComponentEntry> = emptyList(),
    val audio: List<AribComponentEntry> = emptyList(),
    val subtitle: List<AribComponentEntry> = emptyList(),
    val data: List<AribComponentEntry> = emptyList(),
)

data class AribTruncatedDescriptorLoop(
    val declaredLength: Int,
    val rawBytesHex: String,
    val parseStatus: SiParseStatus,
)

data class AribEventDiagnostics(
    val summary: String = "",
    val descriptorDiagnostics: List<DescriptorDiagnostic> = emptyList(),
    val descriptorDiagnosticsCanonicalJson: String = "[]",
    val descriptorFactsCanonicalJson: String? = null,
    val textDiagnostics: List<String> = emptyList(),
    val truncatedDescriptorLoop: AribTruncatedDescriptorLoop? = null,
)

data class AribProgramSource(
    val pid: TsPid = TsPid.EIT,
    val tableId: Int = 0x4e,
    val version: Int = 0,
    val sectionNumber: Int = 0,
    val lastSectionNumber: Int = 0,
)

data class AribScheduleDetailObservation(
    val complete: Boolean,
    val extendedTexts: List<AribExtendedEventText> = emptyList(),
    val extendedItems: List<AribExtendedItem> = emptyList(),
    val tableComplete: Boolean = false,
    val incompleteLanguages: Set<String> = emptySet(),
    val languageCoverageIncomplete: Boolean = false,
)

data class AribEventDescriptors(
    val shortEvents: List<AribShortEventText> = emptyList(),
    val extendedTexts: List<AribExtendedEventText> = emptyList(),
    val extendedItems: List<AribExtendedItem> = emptyList(),
    val componentText: String? = null,
    val audioComponentText: String? = null,
    val contentGenres: List<AribContentGenre> = emptyList(),
    val broadcastGenre: String? = null,
    val genreSupplementText: String? = null,
    val eventGroups: List<AribEventGroup> = emptyList(),
    val componentGroups: List<AribComponentGroupDescriptor> = emptyList(),
    val linkage: List<AribLinkage> = emptyList(),
    val scrambled: Boolean? = null,
    val freeCaMode: AribFreeCaMode? = null,
    val series: AribSeries? = null,
    val seriesCandidates: List<AribSeries> = emptyList(),
    val seriesCandidatesCanonicalJson: String? = null,
    val parentalRatings: List<AribParentalRating> = emptyList(),
    val components: AribComponents = AribComponents(),
    val diagnostics: AribEventDiagnostics = AribEventDiagnostics(),
    val incompleteExtendedLanguages: Set<String> = emptySet(),
    val extendedLanguagesComplete: Boolean = true,
)

data class AribEvent(
    val serviceKey: ServiceKey,
    val stableIdentity: String?,
    val eventId: Int,
    val timingState: EitTimingState = EitTimingState.DEFINED,
    val rawStartTimeHex: String = "",
    val rawDurationHex: String = "",
    val startTimeMillis: Long,
    val durationMillis: Long,
    val title: String,
    val description: String,
    val eventScope: String = "present_following",
    val source: AribProgramSource = AribProgramSource(),
    val descriptors: AribEventDescriptors = AribEventDescriptors(),
    val observedScheduleDetails: Map<AribProgramSource, AribScheduleDetailObservation> = emptyMap(),
)

data class DescriptorDiagnosticScope(
    val pid: TsPid?,
    val tableId: Int?,
    val tableIdExtension: Int?,
    val version: Int?,
    val sectionNumber: Int?,
    val originalNetwork: NetworkId16?,
    val transportStream: TransportStreamId16?,
    val service: ServiceId16?,
    val eventId: Int?,
) {
    val originalNetworkId: Int? get() = originalNetwork?.value
    val transportStreamId: Int? get() = transportStream?.value
    val serviceId: Int? get() = service?.value
}

data class DescriptorDiagnosticDescriptor(
    val tag: Int,
    val name: String?,
    val offset: Int,
    val declaredLength: Int,
    val actualRemainingLength: Int,
    val parseStatus: String,
    val rawPrefixHex: String,
)

data class DescriptorDiagnostic(
    val schema: String,
    val schemaVersion: Int,
    val severity: String,
    val code: String,
    val scope: DescriptorDiagnosticScope,
    val descriptor: DescriptorDiagnosticDescriptor,
    val message: String,
)

data class AribEpgUpdateWindow(
    val sectionNumber: Int = 0,
    val serviceKey: ServiceKey,
    val windowStartMillis: Long,
    val windowEndMillis: Long,
    val validProgramStableIdentities: List<String>,
    val deletionAuthoritative: Boolean = false,
    // 送出元別の現行版区間。nullは版別内訳を持たない区間、空mapは旧版だけに由来する区間。
    val currentVersionBoundsByPid: Map<TsPid, List<Pair<Long, Long>>>? = null,
    // 送出元の改版時だけ追加可能な前版区間。現行版との重なりも送出元の事実として残す。
    val previousVersionBoundsByPid: Map<TsPid, List<Pair<Long, Long>>> = emptyMap(),
)

typealias EpgUpdateWindow = AribEpgUpdateWindow

data class ParserDiagnostic(
    val code: String,
    val message: String,
    val severity: String? = null,
)

enum class BroadcastSystem {
    ISDB_T,
    ISDB_S_BS,
    ISDB_S_110CS,
}

enum class SmdSemanticState(
    val wireValue: String,
) {
    SUPPORTED_BROADCAST("SUPPORTED_BROADCAST"),
    NON_BROADCAST("NON_BROADCAST"),
    UNDEFINED_BROADCAST_CLASS("UNDEFINED_BROADCAST_CLASS"),
    UNSUPPORTED_BROADCAST_SYSTEM("UNSUPPORTED_BROADCAST_SYSTEM"),
    UNDETERMINED_SMD("UNDETERMINED_SMD"),
}

enum class SiParseStatus(
    val wireValue: String,
) {
    OK("OK"),
    MALFORMED_LENGTH("MalformedLength"),
    TRUNCATED_DESCRIPTOR("TruncatedDescriptor"),
    UNSUPPORTED_VALUE("UnsupportedValue"),
    INVALID_SEQUENCE("InvalidSequence"),
    UNRESOLVED("UNRESOLVED"),
}

enum class EitTimingState {
    DEFINED,
    UNDEFINED_TIME,
    BOTH_TIMING_UNDEFINED,
    MALFORMED_TIMING,
}

enum class ElementaryStreamKind {
    VIDEO,
    AUDIO,
}

data class SmdSemanticFacts(
    val descriptorPresent: Boolean,
    val syntaxValid: Boolean,
    val systemManagementId: Int?,
    val broadcastingFlag: Int?,
    val broadcastingIdentifier: Int?,
    val broadcastSystem: BroadcastSystem? = null,
    val additionalBroadcastingIdentification: Int?,
    val additionalIdentificationInfoHex: String,
    val semanticState: SmdSemanticState,
    val diagnostic: String?,
)

data class ServiceSemanticFacts(
    val serviceKey: ServiceKey,
    val serviceType: Int?,
    val pmtPidResolved: Boolean,
    val pmtParsed: Boolean,
    val pcrPidResolved: Boolean,
    val elementaryStreams: List<AribElementaryStream>,
    val requiresCas: Boolean,
    val caDescriptorsResolved: Boolean,
    val freeCaMode: Boolean?,
    val smd: SmdSemanticFacts,
    val missingComponents: List<String>,
    val semanticDiagnostics: List<String>,
    val name: String? = null,
    val providerName: String? = null,
    val pmtPid: TsPid? = null,
    val pcrPid: TsPid? = null,
    val serviceScopedCaDescriptors: List<CaDescriptor> = emptyList(),
    val casFactsCanonicalJson: String? = null,
    val partialReception: Boolean = false,
    val eitPresentFollowing: Boolean? = null,
    val eitSchedule: Boolean? = null,
    val eitLayerFlags: Int? = null,
    val onlySdtActualMissing: Boolean = false,
)

data class MalformedCaDescriptorDiagnostic(
    val pid: TsPid,
    val tableId: Int,
    val tableIdExtension: Int?,
    val service: ServiceId16?,
    val elementaryPid: TsPid?,
    val scope: String,
    val offset: Int,
    val declaredLength: Int,
    val actualRemainingLength: Int,
    val reason: String,
    val rawPrefixHex: String,
) {
    val serviceId: Int? get() = service?.value
}

data class TransportKey(
    val originalNetwork: NetworkId16,
    val transportStream: TransportStreamId16,
) {
    val originalNetworkId: Int get() = originalNetwork.value
    val transportStreamId: Int get() = transportStream.value
}

/** 公開対象外eventの完全な記述子事実。Program候補のAribEventとは区別する。 */
data class ExcludedEventDescriptorFacts(
    val serviceKey: ServiceKey,
    val stableIdentity: String?,
    val eventId: Int,
    val source: AribProgramSource,
    val descriptors: AribEventDescriptors,
)

data class ProgramPublishSnapshot(
    val discoveryProfile: Int,
    val authoritativeProgramKeysByService: Map<ServiceKey, Set<String>> = emptyMap(),
    val ingestSequence: Long,
    val events: List<AribEvent>,
    val updateWindows: List<EpgUpdateWindow>,
    val semanticFactsByServiceKey: Map<ServiceKey, ServiceSemanticFacts>,
    val descriptorDiagnostics: List<DescriptorDiagnostic>,
    val parserDiagnostics: List<ParserDiagnostic>,
    val malformedCaDescriptorCountByServiceKey: Map<ServiceKey, Int> = emptyMap(),
    val eitInstances: List<EitInstanceState> = emptyList(),
    val excludedEventDescriptorFacts: List<ExcludedEventDescriptorFacts> = emptyList(),
)

data class TableRequirementStatus(
    val component: String,
    val originalNetworkId: Int?,
    val transportStreamId: Int?,
    val serviceId: Int?,
    val required: Boolean,
    val complete: Boolean,
)

data class ServiceRegistrationSnapshot(
    val discoveryStage: Int,
    val tableRequirements: List<TableRequirementStatus>,
    val services: List<AribService>,
    val actualTransports: Set<TransportKey>,
    val actualTransportMetadata: List<AribTransport>,
    val semanticFactsByServiceKey: Map<ServiceKey, ServiceSemanticFacts>,
    val diagnostics: List<ParserDiagnostic>,
    val eitInstances: List<EitInstanceState> = emptyList(),
)

data class CasDiscoverySnapshot(
    val services: List<AribService>,
    val caMetadata: List<CaMetadata>,
    val pmtPids: Map<ServiceKey, TsPid>,
    val catEmmPids: List<TsPid>,
    val diagnostics: List<DescriptorDiagnostic>,
    val malformedCaDescriptorDiagnostics: List<MalformedCaDescriptorDiagnostic> = emptyList(),
)

data class LivePlaybackSnapshot(
    val programs: ProgramPublishSnapshot,
    val ingestSequence: Long,
    val services: List<AribService>,
    val caMetadata: List<CaMetadata>,
    val pmtPids: Map<ServiceKey, TsPid>,
    val catEmmPids: List<TsPid>,
    val semanticFactsByServiceKey: Map<ServiceKey, ServiceSemanticFacts>,
    val descriptorDiagnostics: List<DescriptorDiagnostic>,
    val parserDiagnostics: List<ParserDiagnostic>,
    val malformedCaDescriptorDiagnostics: List<MalformedCaDescriptorDiagnostic> = emptyList(),
    val effectiveCaMetadata: List<CaMetadata> = emptyList(),
) {
    fun pmtPidsFor(key: ServiceKey): Set<TsPid> = listOfNotNull(pmtPids[key]).toSet()
}

enum class ServicePolicyState {
    PENDING,
    READY,
    UNSUPPORTED,
    INVALID,
}

data class ServicePolicyDecision(
    val serviceKey: ServiceKey,
    val registrationReady: Boolean,
    val requiresCas: Boolean,
    val caDescriptorsResolved: Boolean,
    val reasons: List<String>,
    val state: ServicePolicyState =
        if (registrationReady) ServicePolicyState.READY else ServicePolicyState.INVALID,
    val earlyLiveInputVerified: Boolean = false,
) {
    val liveInputReady: Boolean get() = registrationReady || earlyLiveInputVerified
    val casDecisionReady: Boolean get() = liveInputReady && caDescriptorsResolved
    val clearLivePlaybackStaticallyEligible: Boolean get() = casDecisionReady && !requiresCas

    fun livePlaybackEligible(casLinkageReady: Boolean): Boolean = casDecisionReady && (!requiresCas || casLinkageReady)
}

typealias ServicePublishabilityDiagnostic = ServicePolicyDecision

enum class CaMetadataSource { PROGRAM, ELEMENTARY_STREAM, CAT }

data class CaMetadata(
    val serviceKey: ServiceKey?,
    val caSystemId: Int,
    val ecmPid: TsPid?,
    val emmPid: TsPid?,
    val elementaryPid: TsPid?,
    val privateData: ByteArray = ByteArray(0),
    val source: CaMetadataSource =
        when {
            ecmPid != null && elementaryPid != null -> CaMetadataSource.ELEMENTARY_STREAM
            ecmPid != null -> CaMetadataSource.PROGRAM
            else -> CaMetadataSource.CAT
        },
) {
    override fun equals(other: Any?): Boolean {
        if (this === other) return true
        if (other !is CaMetadata) return false
        return serviceKey == other.serviceKey &&
            caSystemId == other.caSystemId &&
            ecmPid == other.ecmPid &&
            emmPid == other.emmPid &&
            elementaryPid == other.elementaryPid &&
            privateData.contentEquals(other.privateData) &&
            source == other.source
    }

    override fun hashCode(): Int {
        var result = serviceKey.hashCode()
        result = 31 * result + caSystemId
        result = 31 * result + (ecmPid?.value ?: 0)
        result = 31 * result + (emmPid?.value ?: 0)
        result = 31 * result + (elementaryPid?.value ?: 0)
        result = 31 * result + privateData.contentHashCode()
        result = 31 * result + source.hashCode()
        return result
    }
}

/** 収集世代に属する放送表の状態。公開する表の選択はTISが行う。 */
data class EitInstanceState(
    val serviceKey: ServiceKey,
    val tableId: Int,
    val version: Int,
    val currentNextIndicator: Boolean,
    val lastSectionNumber: Int,
    val receivedSections: List<Int>,
    val missingSections: List<Int>,
    val safeSections: List<Int>,
    val complete: Boolean,
    val inconsistent: Boolean,
    val pid: TsPid = TsPid.EIT,
    val acquisitionSequence: Long = 0,
    val versionSequence: Long = 0,
) {
    internal fun isCompleteAndSafe(): Boolean =
        currentNextIndicator && complete && !inconsistent && safeSections.containsAll(receivedSections)
}
