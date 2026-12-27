package com.maleicacid.tvinput.aribsi

import android.util.Log
import com.maleicacid.tvinput.aribsi.generated.BroadcastClockDto
import com.maleicacid.tvinput.aribsi.generated.CurrentPatPmtPid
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

// 同じ所有者の状態と解放順を維持し、行数だけを理由に責務を分割しない。
// 同じ状態・境界を扱う操作群を一つの所有者に保つ。
@Suppress("LargeClass", "TooManyFunctions")
class NativeAribSiParser : AutoCloseable {
    private var handle: Long = nativeCreate()
    private var discoveryProfile: Int = 0

    @Volatile private var publicationProfileIdentity = Any()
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

    // JNI戻り後のdomain投影とは分けて呼出し本体の時間だけ採る。入力・戻り値は記録しない。
    private inline fun <T> observedNativeCall(
        operation: String,
        pid: TsPid? = null,
        engineIdentity: Int? = null,
        block: () -> T,
    ): T {
        if (!Log.isLoggable(LogTags.TIS, Log.DEBUG)) return block()
        val startNs = System.nanoTime()
        try {
            return block()
        } finally {
            val endNs = System.nanoTime()
            if (endNs - startNs >= SI_TIMING_LOG_MIN_NS) {
                Log.d(
                    LogTags.TIS,
                    "SI_JNI operation=$operation pid=${pid?.value} startNs=$startNs " +
                        "endNs=$endNs runNs=${endNs - startNs}" +
                        (engineIdentity?.let { " engine=$it" } ?: ""),
                )
            }
        }
    }

    fun ingestSection(
        pid: TsPid,
        section: ByteArray,
    ): Int {
        check(handle != 0L) { "ネイティブ解析器は終了済みです" }
        return observedNativeCall("ingest", pid) { nativeIngestSection(handle, pid.value, section) }
    }

    internal fun registrationForCompletePmt(
        pid: TsPid,
        serviceId: Int,
        section: ByteArray,
    ): ServiceRegistrationSnapshot? {
        check(handle != 0L) { "ネイティブ解析器は終了済みです" }
        return observedNativeCall("registrationForCompletePmt", pid) {
            nativeRegistrationForCompletePmt(handle, pid.value, serviceId, section)
        }?.toDomainServiceRegistrationSnapshot()
    }

    fun broadcastClockSnapshot(): AribBroadcastClockFact? {
        check(handle != 0L) { "ネイティブ解析器は終了済みです" }
        return observedNativeCall("broadcastClockSnapshot", TsPid.TDT) { nativeBroadcastClock(handle) }
            ?.let { AribBroadcastClockFact(it.tableId, it.mjd, it.millisOfDay) }
    }

    fun pmtPidsForSectionFilters(): Set<TsPid> {
        check(handle != 0L) { "ネイティブ解析器は終了済みです" }
        val values =
            observedNativeCall("pmtPidSnapshot") { nativeSnapshotPmtPidsForSectionFilters(handle) }
                ?: throw NativeSiException("JNI_OUTPUT", "JNIがPMT PID snapshotを返しませんでした")
        return values.mapIndexedTo(linkedSetOf()) { index, value ->
            requireNotNull(TsPid.fromOrNull(value)) {
                "native PMT PID が範囲外です index=$index"
            }
        }
    }

    internal fun pmtPidFromCurrentPat(
        key: ServiceKey,
        section: ByteArray,
    ): CurrentPatPmtPid {
        check(handle != 0L) { "ネイティブ解析器は終了済みです" }
        return observedNativeCall("pmtPidFromCurrentPat", TsPid.PAT) {
            nativePmtPidFromCurrentPat(handle, key.transportStreamId, key.serviceId, section)
        }
            ?: throw NativeSiException("JNI_OUTPUT", "JNIが先行PMTの判定を返しませんでした")
    }

    fun setDiscoveryProfile(profile: Int) {
        // 旧readerと並走する場合、native側のprofile変更より先に失効させる。
        if (discoveryProfile != profile) publicationProfileIdentity = Any()
        check(nativeSetDiscoveryProfile(handle, profile) == SiStatus.OK) {
            "SI discovery profileを設定できません profile=$profile"
        }
        discoveryProfile = profile
    }

    @Synchronized
    fun takeProgramPublishSnapshot(): ProgramPublishSnapshot = buildProgramPublishSnapshot(readNativeTransaction())

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    fun serviceRegistrationSnapshot(): ServiceRegistrationSnapshot {
        check(handle != 0L) { "ネイティブ解析器は終了済みです" }
        val snapshot =
            observedNativeCall("nativeSiCollectionSnapshotTyped") { nativeSiCollectionSnapshotTyped(handle) }
                ?: throw NativeSiException("JNI_OUTPUT", "JNIがSI collection snapshotを返しませんでした")
        return snapshot.toDomainServiceRegistrationSnapshot()
    }

    fun tryServiceRegistrationSnapshot(): ServiceRegistrationSnapshot? {
        check(handle != 0L) { "ネイティブ解析器は終了済みです" }
        val snapshot =
            observedNativeCall("tryCollectionSnapshot") { nativeTrySiCollectionSnapshotTyped(handle) } ?: return null
        return snapshot.toDomainServiceRegistrationSnapshot()
    }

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
    internal fun liveControlSnapshot(key: ServiceKey): LivePlaybackSnapshot =
        liveSnapshot(readNativeTransaction(service = key), discoveryProfile, epgPublication)

    // parserの同一handle/profileを取得時に固定する。native側のArc取得後はresetと独立して変換できる。
    internal fun publicationSnapshotReader(engineIdentity: Int? = null): () -> LivePlaybackSnapshot {
        val capturedHandle = handle
        val capturedProfile = discoveryProfile
        val capturedProfileIdentity = publicationProfileIdentity
        return {
            check(capturedProfileIdentity === publicationProfileIdentity) { "公開readerのSI discovery profileが失効しました" }
            // p/fの版履歴はownerの軽量snapshotと既存publisherの削除範囲が保持する。
            liveSnapshot(
                readNativeTransaction(capturedHandle, engineIdentity = engineIdentity),
                capturedProfile,
                EpgPublicationPolicy(),
            ).also {
                check(capturedProfileIdentity === publicationProfileIdentity) { "公開readerのSI discovery profileが失効しました" }
            }
        }
    }

    private fun liveSnapshot(
        snapshot: NativeSiSnapshot,
        profile: Int,
        publication: EpgPublicationPolicy,
    ): LivePlaybackSnapshot =
        LivePlaybackSnapshot(
            programs = buildProgramPublishSnapshot(snapshot, profile, publication),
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

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    private fun buildProgramPublishSnapshot(
        snapshot: NativeSiSnapshot,
        profile: Int = discoveryProfile,
        policy: EpgPublicationPolicy = epgPublication,
    ): ProgramPublishSnapshot {
        val serviceFacts = snapshot.serviceSemanticFacts.associateBy { it.serviceKey }
        val publication =
            policy.project(
                profile,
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
            discoveryProfile = profile,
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

    private fun readNativeTransaction(
        snapshotHandle: Long = handle,
        service: ServiceKey? = null,
        engineIdentity: Int? = null,
    ): NativeSiSnapshot {
        check(snapshotHandle != 0L) { "ネイティブ解析器は終了済みです" }
        val transport =
            if (service == null) {
                observedNativeCall("nativeSnapshotBulkTyped", engineIdentity = engineIdentity) {
                    nativeSnapshotBulkTyped(snapshotHandle)
                }
            } else {
                observedNativeCall("nativeLiveControlSnapshotTyped") {
                    nativeLiveControlSnapshotTyped(
                        snapshotHandle,
                        service.originalNetworkId,
                        service.transportStreamId,
                        service.serviceId,
                    )
                }
            }
        val snapshot =
            (transport ?: throw NativeSiException("JNI_OUTPUT", "JNIがtyped SI snapshotを返しませんでした")).toDomainSnapshot()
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

    private external fun nativeRegistrationForCompletePmt(
        handle: Long,
        pid: Int,
        serviceId: Int,
        section: ByteArray,
    ): SiCollectionSnapshotDto?

    private external fun nativeBroadcastClock(handle: Long): BroadcastClockDto?

    private external fun nativeSetDiscoveryProfile(
        handle: Long,
        profile: Int,
    ): Int

    private external fun nativeLiveControlSnapshotTyped(
        handle: Long,
        onid: Int,
        tsid: Int,
        sid: Int,
    ): com.maleicacid.tvinput.aribsi.generated.BulkSnapshotDto?

    private external fun nativeSnapshotBulkTyped(handle: Long): com.maleicacid.tvinput.aribsi.generated.BulkSnapshotDto?

    private external fun nativeSiCollectionSnapshotTyped(handle: Long): SiCollectionSnapshotDto?

    private external fun nativeTrySiCollectionSnapshotTyped(handle: Long): SiCollectionSnapshotDto?

    private external fun nativeSnapshotPmtPidsForSectionFilters(handle: Long): IntArray?

    private external fun nativePmtPidFromCurrentPat(
        handle: Long,
        tsid: Int,
        serviceId: Int,
        section: ByteArray,
    ): CurrentPatPmtPid?

    private external fun nativeDecodeAribString(bytes: ByteArray): String?

    companion object {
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
        ): AribAacConfiguration? {
            val result = nativeProbeAacConfiguration(adts, ascHex?.let { codecConfigBytes(it, 255) })
            return when (result.status) {
                com.maleicacid.tvinput.aribsi.generated.AacProbeStatusDto.Pending -> {
                    null
                }

                com.maleicacid.tvinput.aribsi.generated.AacProbeStatusDto.Invalid -> {
                    throw IllegalArgumentException(checkNotNull(result.reason))
                }

                com.maleicacid.tvinput.aribsi.generated.AacProbeStatusDto.Ready -> {
                    val configuration = checkNotNull(result.configuration)
                    AribAacConfiguration(
                        configuration.audioObjectType,
                        configuration.samplingFrequency,
                        configuration.extensionSamplingFrequency,
                        configuration.channelConfiguration,
                        configuration.channelCount,
                        codecConfigBytes(configuration.audioSpecificConfigHex, 512),
                    )
                }
            }
        }

        @JvmStatic private external fun nativeProbeAacConfiguration(
            adts: ByteArray,
            asc: ByteArray?,
        ): com.maleicacid.tvinput.aribsi.generated.AacConfigurationProbeDto

        init {
            System.loadLibrary("maleicacid_arib_si_engine_jni")
        }
    }
}
