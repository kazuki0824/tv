// テストの入力・期待値を本体の定数と独立した具体値で記述する。
@file:Suppress("MagicNumber")

package com.maleicacid.tvinput.aribsi

import android.content.ContextWrapper
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.common.TsPid
import com.maleicacid.tvinput.tis.TunerSelectionPolicy
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Test
import java.util.concurrent.FutureTask
import java.util.concurrent.TimeUnit

// 一つの契約の試験集合・時系列を保持し、検証シナリオを分断しない。
@Suppress("LargeClass", "TooManyFunctions")
class NativeAribSiParserCasDiscoveryTest {
    @Test
    fun oneSegCaptionClassificationCrossesNativeSnapshotWithoutKotlinReinterpretation() {
        val pmt =
            mutableListOf(
                0x02,
                0xb0,
                0x00,
                0x00,
                0x01,
                0xc1,
                0x00,
                0x00,
                0xe1,
                0x14,
                0xf0,
                0x00,
                0x06,
                0xe1,
                0x14,
                0xf0,
                0x05,
                0xfd,
                0x03,
                0x00,
                0x12,
                0x00,
            )
        setSectionLength(pmt, 0xb0)
        NativeAribSiParser().use { parser ->
            check(parser.ingestSection(TsPid(PID_PAT), section(PAT_BODY)) == SiStatus.OK)
            check(parser.ingestSection(TsPid(PID_SDT), section(SDT_SCRAMBLED_SERVICE_BODY)) == SiStatus.OK)
            check(parser.ingestSection(TsPid(PID_PMT), section(pmt.toIntArray())) == SiStatus.OK)
            val stream =
                parser
                    .serviceRegistrationSnapshot()
                    .services
                    .single()
                    .streams
                    .single()
            check(stream.dataComponentId == 0x0012)
            check(stream.isCaption && !stream.isSuperimpose)
            check(
                AribComponentProjectionPolicy
                    .componentsForStreams(listOf(stream))
                    .subtitle
                    .single()
                    .esPid == stream.elementaryPid,
            )
            check(TunerSelectionPolicy.isCaptionStream(stream))
            val unclassified = stream.copy(isCaption = false)
            check(
                AribComponentProjectionPolicy
                    .componentsForStreams(listOf(unclassified))
                    .subtitle
                    .isEmpty(),
            )
            check(!TunerSelectionPolicy.isCaptionStream(unclassified))
        }
    }

    @Test
    fun patDerivedPmtPidIsAvailableBeforeServiceRegistrationAndPmtParsing() {
        NativeAribSiParser().use { parser ->
            check(parser.ingestSection(TsPid(PID_PAT), section(PAT_BODY)) == SiStatus.OK)
            check(parser.pmtPidsForSectionFilters() == setOf(TsPid(PID_PMT)))
            check(parser.casDiscoverySnapshot().pmtPids.isEmpty())
        }
    }

    @Test
    fun earlyStartRejectsMultiplePatTransportsAndSeparatesUnresolvedTypeFromNitLoss() {
        fun pat(tsid: Int): ByteArray = section(intArrayOf(0, 0xb0, 13, 0x7f, tsid, 0xc1, 0, 0, 0, 1, 0xe1, 0))

        fun nit(
            tsid: Int,
            serviceType: Int,
        ): ByteArray =
            section(
                intArrayOf(
                    0x40,
                    0xb0,
                    0x1c,
                    0x7f,
                    tsid,
                    0xc1,
                    0,
                    0,
                    0xf0,
                    4,
                    0xfe,
                    2,
                    3,
                    0,
                    0xf0,
                    11,
                    0x7f,
                    tsid,
                    0x7f,
                    tsid,
                    0xf0,
                    5,
                    0x41,
                    3,
                    0,
                    1,
                    serviceType,
                ),
            )
        val pmt =
            section(intArrayOf(2, 0xb0, 0x12, 0, 1, 0xc1, 0, 0, 0xe1, 1, 0xf0, 0, 0x1b, 0xe1, 1, 0xf0, 0))
        val first =
            com.maleicacid.tvinput.common
                .ServiceKey(0x7fe0, 0x7fe0, 1)
        val second =
            com.maleicacid.tvinput.common
                .ServiceKey(0x7fe1, 0x7fe1, 1)
        NativeAribSiParser().use { parser ->
            parser.setDiscoveryProfile(SiDiscoveryProfile.ISDB_T)
            check(parser.ingestSection(TsPid.PAT, pat(0xe0)) == SiStatus.OK)
            check(parser.ingestSection(TsPid.NIT, nit(0xe0, 1)) == SiStatus.OK)
            check(parser.ingestSection(TsPid(0x100), pmt) == SiStatus.OK)
            check(ServicePolicyEvaluator.evaluateLive(parser.liveControlSnapshot(first), first).earlyLiveInputVerified)
            check(parser.ingestSection(TsPid.PAT, pat(0xe1)) == SiStatus.OK)
            check(parser.ingestSection(TsPid(0x100), pmt) == SiStatus.OK)
            check(!ServicePolicyEvaluator.evaluateLive(parser.liveControlSnapshot(first), first).liveInputReady)
            check(parser.ingestSection(TsPid.NIT, nit(0xe1, 1)) == SiStatus.OK)
            val mixed = parser.publicationSnapshotReader().invoke()
            check(mixed.semanticFactsByServiceKey.keys.containsAll(listOf(first, second)))
            check(listOf(first, second).none { ServicePolicyEvaluator.evaluateLive(mixed, it).liveInputReady })
        }
        NativeAribSiParser().use { parser ->
            parser.setDiscoveryProfile(SiDiscoveryProfile.ISDB_T)
            check(parser.ingestSection(TsPid.PAT, pat(0xe0)) == SiStatus.OK)
            check(parser.ingestSection(TsPid.NIT, nit(0xe0, 0xff)) == SiStatus.OK)
            check(parser.ingestSection(TsPid(0x100), pmt) == SiStatus.OK)
            val snapshot = parser.publicationSnapshotReader().invoke()
            check(snapshot.semanticFactsByServiceKey.getValue(first).missingComponents == listOf("SDT"))
            val decision = ServicePolicyEvaluator.evaluateLive(snapshot, first)
            check(!decision.liveInputReady && "SERVICE_TYPE_UNRESOLVED" in decision.reasons)
        }
    }

    @Test
    fun earlyStartRequiresOneActualOnidAcrossDifferentPatServices() {
        fun nit(
            table: Int,
            onid: Int,
            version: Int,
            sids: List<Int>,
        ): ByteArray {
            val body =
                mutableListOf(
                    table,
                    0xf0,
                    0,
                    0,
                    onid,
                    0xc1 or (version shl 1),
                    0,
                    0,
                    0xf0,
                    4,
                    0xfe,
                    2,
                    4,
                    0,
                    0xf0,
                    6,
                    0x30,
                    0x10,
                    0,
                    onid,
                    0xf0,
                    0,
                )
            if (sids.isNotEmpty()) {
                val size = 3 * sids.size
                body[15] += size + 2
                body[21] = size + 2
                body.addAll(listOf(0x41, size))
                sids.forEach { body.addAll(listOf(0, it, 1)) }
            }
            setSectionLength(body, 0xf0)
            return section(body.toIntArray())
        }

        val pat = section(intArrayOf(0, 0xb0, 17, 0x30, 0x10, 0xc1, 0, 0, 0, 1, 0xe1, 1, 0, 2, 0xe1, 2))

        fun pmt(sid: Int): ByteArray {
            val body = intArrayOf(2, 0xb0, 0x12, 0, sid, 0xc1, 0, 0, 0xe1, sid, 0xf0, 0, 0x1b, 0xe1, sid, 0xf0, 0)
            return section(body)
        }

        for (firstOnid in listOf(6, 7)) {
            val firstSid = firstOnid - 5
            val secondOnid = 13 - firstOnid
            val secondSid = 3 - firstSid
            val first =
                com.maleicacid.tvinput.common
                    .ServiceKey(firstOnid, 0x3010, firstSid)
            val second =
                com.maleicacid.tvinput.common
                    .ServiceKey(secondOnid, 0x3010, secondSid)
            NativeAribSiParser().use { parser ->
                parser.setDiscoveryProfile(SiDiscoveryProfile.CS110)
                check(parser.ingestSection(TsPid.PAT, pat) == SiStatus.OK)
                check(parser.ingestSection(TsPid(0x101), pmt(1)) == SiStatus.OK)
                check(parser.ingestSection(TsPid(0x102), pmt(2)) == SiStatus.OK)
                check(parser.ingestSection(TsPid.NIT, nit(0x40, firstOnid, 0, listOf(firstSid))) == SiStatus.OK)
                val initialDecision = ServicePolicyEvaluator.evaluateLive(parser.liveControlSnapshot(first), first)
                check(initialDecision.earlyLiveInputVerified)
                val supplementaryNit = nit(0x41, secondOnid, 0, listOf(firstSid, secondSid))
                check(parser.ingestSection(TsPid.NIT, supplementaryNit) == SiStatus.OK)
                verifySupplementarySdtDoesNotChangeEarlyInput(parser, first, secondOnid)
                check(parser.ingestSection(TsPid.NIT, nit(0x40, secondOnid, 0, listOf(secondSid))) == SiStatus.OK)
                val ambiguous = parser.publicationSnapshotReader().invoke()
                check(ambiguous.semanticFactsByServiceKey.keys.containsAll(listOf(first, second)))
                for (key in listOf(first, second)) {
                    val decision = ServicePolicyEvaluator.evaluateLive(ambiguous, key)
                    check(!decision.registrationReady && !decision.liveInputReady && !decision.earlyLiveInputVerified)
                    check(!decision.clearLivePlaybackStaticallyEligible)
                }
                check(parser.ingestSection(TsPid.NIT, nit(0x40, secondOnid, 1, emptyList())) == SiStatus.OK)
                check(parser.ingestSection(TsPid.NIT, nit(0x40, firstOnid, 1, listOf(1, 2))) == SiStatus.OK)
                val recoveredDecision = ServicePolicyEvaluator.evaluateLive(parser.liveControlSnapshot(first), first)
                check(recoveredDecision.earlyLiveInputVerified)
                // other補完が残っていても現局のactual所属が一意なら早期入力できる。
                check(parser.ingestSection(TsPid.NIT, nit(0x41, secondOnid, 1, emptyList())) == SiStatus.OK)
                val recovered = parser.publicationSnapshotReader().invoke()
                for (sid in listOf(1, 2)) {
                    val key =
                        com.maleicacid.tvinput.common
                            .ServiceKey(firstOnid, 0x3010, sid)
                    check(ServicePolicyEvaluator.evaluateLive(recovered, key).earlyLiveInputVerified)
                }
            }
        }
    }

    private fun verifySupplementarySdtDoesNotChangeEarlyInput(
        parser: NativeAribSiParser,
        first: com.maleicacid.tvinput.common.ServiceKey,
        secondOnid: Int,
    ) {
        check(ServicePolicyEvaluator.evaluateLive(parser.liveControlSnapshot(first), first).earlyLiveInputVerified)
        // 同一TSID/SIDの補完SDTもactualの所属判定を上書きしない。
        val otherSdt =
            section(
                intArrayOf(
                    0x46,
                    0xf0,
                    0x18,
                    0x30,
                    0x10,
                    0xc1,
                    0,
                    0,
                    0,
                    secondOnid,
                    0xff,
                    0,
                    first.serviceId,
                    0xfc,
                    0xe0,
                    7,
                    0x48,
                    5,
                    1,
                    0,
                    2,
                    0x54,
                    0x31,
                ),
            )
        check(parser.ingestSection(TsPid.SDT_BAT, otherSdt) == SiStatus.OK)
        val supplemented = parser.publicationSnapshotReader().invoke()
        val other =
            com.maleicacid.tvinput.common
                .ServiceKey(secondOnid, 0x3010, first.serviceId)
        check(supplemented.semanticFactsByServiceKey.keys.containsAll(listOf(first, other)))
        check(ServicePolicyEvaluator.evaluateLive(supplemented, first).earlyLiveInputVerified)
        check(!ServicePolicyEvaluator.evaluateLive(supplemented, other).earlyLiveInputVerified)
        val retiredSdt = section(intArrayOf(0x46, 0xf0, 0x0c, 0x30, 0x10, 0xc3, 0, 0, 0, secondOnid, 0xff))
        check(parser.ingestSection(TsPid.SDT_BAT, retiredSdt) == SiStatus.OK)
        check(ServicePolicyEvaluator.evaluateLive(parser.liveControlSnapshot(first), first).earlyLiveInputVerified)
    }

    @Test
    fun snapshotFailureKeepsItsReasonAndDoesNotBecomeEmptyFacts() {
        NativeAribSiParser().use { parser ->
            val method =
                NativeAribSiParser::class.java
                    .getDeclaredMethod("nativeSnapshotBulkTyped", Long::class.javaPrimitiveType)
                    .apply { isAccessible = true }
            val thrown = runCatching { method.invoke(parser, -1L) }.exceptionOrNull()
            check(thrown is java.lang.reflect.InvocationTargetException)
            val failure = thrown.cause
            check(failure is NativeSiException && failure.reason == NativeSiFailureReason.INVALID_HANDLE)
            check(
                parser
                    .publicationSnapshotReader()
                    .invoke()
                    .programs
                    .events
                    .isEmpty(),
            )
        }
    }

    @Test
    fun nativeByteInputFailuresDoNotBecomeEmptyValues() {
        NativeAribSiParser().use { parser ->
            for (name in listOf(
                "nativeDecodeAribString",
                "nativeExtractProgramKeyResult",
                "nativeDecodeChannelProviderData",
            )) {
                val method = NativeAribSiParser::class.java.getDeclaredMethod(name, ByteArray::class.java)
                method.isAccessible = true
                val thrown = runCatching { method.invoke(parser, null) }.exceptionOrNull()
                check(thrown is java.lang.reflect.InvocationTargetException)
                val failure = thrown.cause
                check(failure is NativeSiException && failure.reason == NativeSiFailureReason.JNI_INPUT)
            }
            check(parser.decodeAribString(ByteArray(0)).isEmpty())
            check(parser.extractProgramKeyResult(ByteArray(0)).isEmpty())
            check(parser.decodeChannelProviderData(ByteArray(0)).isEmpty())
        }
    }

    @Test
    fun codecProbeCrossesJniAsGeneratedTypedDto() {
        val method =
            NativeAribSiParser::class.java
                .getDeclaredMethod(
                    "nativeProbeAacConfiguration",
                    ByteArray::class.java,
                    ByteArray::class.java,
                ).apply { isAccessible = true }
        val result = method.invoke(null, ByteArray(0), null)
        check(result is com.maleicacid.tvinput.aribsi.generated.AacConfigurationProbeDto)
        check(result.status == com.maleicacid.tvinput.aribsi.generated.AacProbeStatusDto.Pending)
        check(result.reason == null && result.configuration == null)
    }

    @Test
    fun codecJniFailureDoesNotBecomeInvalidCodecData() {
        val method =
            NativeAribSiParser::class.java
                .getDeclaredMethod(
                    "nativeProbeAacConfiguration",
                    ByteArray::class.java,
                    ByteArray::class.java,
                ).apply { isAccessible = true }
        val thrown = runCatching { method.invoke(null, null, null) }.exceptionOrNull()
        check(thrown is java.lang.reflect.InvocationTargetException)
        val failure = thrown.cause
        check(failure is NativeSiException && failure.reason == NativeSiFailureReason.JNI_INPUT)
    }

    @Test
    fun providerJniInputFailureIsNotAnEmptyDomainValue() {
        NativeAribSiParser().use { parser ->
            for ((name, parameter) in listOf(
                "nativeBuildChannelProviderData" to String::class.java,
            )) {
                val method = NativeAribSiParser::class.java.getDeclaredMethod(name, parameter)
                method.isAccessible = true
                val result = JSONObject(method.invoke(parser, null) as String)
                check(!result.getBoolean("success"))
                check(result.getString("bytes").isEmpty())
                check(result.getString("errorCode") == "JNI_ERROR")
                check(result.getString("errorMessage").isNotBlank())
            }
            val method =
                NativeAribSiParser::class.java.getDeclaredMethod(
                    "nativeBuildProgramProviderData",
                    String::class.java,
                    ByteArray::class.java,
                )
            method.isAccessible = true
            val result = JSONObject(method.invoke(parser, null, null) as String)
            check(!result.getBoolean("success"))
            check(result.getString("bytes").isEmpty())
            check(result.getString("errorCode") == "JNI_ERROR")
            check(result.getString("errorMessage").isNotBlank())
        }
    }

    @Test
    fun snapshotCrossesJniAsTypedDtoWithoutDynamicJsonBoundary() {
        NativeAribSiParser().use { parser ->
            val handleField =
                NativeAribSiParser::class.java
                    .getDeclaredField("handle")
                    .apply { isAccessible = true }
            val snapshotMethod =
                NativeAribSiParser::class.java
                    .getDeclaredMethod("nativeSnapshotBulkTyped", Long::class.javaPrimitiveType)
                    .apply { isAccessible = true }
            val snapshot = snapshotMethod.invoke(parser, handleField.getLong(parser))
            check(snapshot is com.maleicacid.tvinput.aribsi.generated.BulkSnapshotDto)
            check(snapshot.serviceSemanticFacts.isEmpty())
            check(
                parser
                    .publicationSnapshotReader()
                    .invoke()
                    .programs
                    .events
                    .isEmpty(),
            )
        }
    }

    @Test
    fun failedDestroyKeepsHandleForOwnerRetry() {
        NativeAribSiParser().use { parser ->
            val handleField = NativeAribSiParser::class.java.getDeclaredField("handle").apply { isAccessible = true }
            val original = handleField.getLong(parser)
            try {
                handleField.setLong(parser, -1L)
                val failure = runCatching { parser.close() }.exceptionOrNull()
                check(failure is NativeParserCleanupException && failure.status == SiStatus.INVALID_HANDLE)
                check(handleField.getLong(parser) == -1L)
            } finally {
                handleField.setLong(parser, original)
            }
        }
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun nativePresentRemainsRatingAuthorityWithMissingTimingOrScheduleDetails() {
        for (undefinedRange in listOf(16..20, 21..23, IntRange.EMPTY)) {
            NativeAribSiParser().use { parser ->
                val resolver =
                    com.maleicacid.tvinput.tis
                        .CurrentProgramRatingResolver { _, _, _, _, _ -> error("stale provider queried") }
                val key =
                    com.maleicacid.tvinput.common
                        .ServiceKey(0x22, 0x11, 1)
                val body = eitWithDescriptors(listOf(0x55, 4, 0x4a, 0x50, 0x4e, 0x0c))
                for (index in undefinedRange) body[index] = 0xff
                check(parser.ingestSection(TsPid(PID_EIT), section(body)) == SiStatus.OK)
                if (undefinedRange.isEmpty()) {
                    val detail =
                        eitWithDescriptors(listOf(0x4e, 12, 0, 0x6a, 0x70, 0x6e, 6, 2, 0x0e, 0x42, 2, 0x0e, 0x41, 0))
                    detail[0] = 0x58
                    detail[13] = 0x58
                    check(parser.ingestSection(TsPid(PID_EIT), section(detail)) == SiStatus.OK)
                }
                val snapshot = parser.publicationSnapshotReader().invoke().programs
                val event = snapshot.events.single()
                if (undefinedRange.isEmpty()) {
                    val excluded = snapshot.excludedEventDescriptorFacts.single()
                    check(excluded.source.tableId == 0x58)
                    val observation = event.observedScheduleDetails.getValue(excluded.source)
                    check(observation.extendedItems.single() == AribExtendedItem("jpn", "B", "A"))
                    verifyScheduleDetailPublished(event, snapshot.discoveryProfile)
                } else {
                    check(event.timingState == EitTimingState.UNDEFINED_TIME)
                }
                val authority = resolver.eitAuthority(snapshot, key)
                check(authority is com.maleicacid.tvinput.tis.CurrentProgramRatingResolver.EitAuthority.PresentObserved)
                check(authority.event?.eventId == 0x1234)
                val result =
                    resolver.resolveDetailed(
                        android.net.Uri.parse("content://android.media.tv/channel/1"),
                        key,
                        snapshot.events,
                        AribRatingMapper.BroadcastProfile.BS_CS,
                        1_700_000_000_000L,
                        authority,
                    )
                        as com.maleicacid.tvinput.tis.CurrentProgramRatingResolver.ResolveResult.Ratings
                check(result.ratingSet.eventId == 0x1234)
                check((result.ratingSet.startTimeMillis != null) == undefinedRange.isEmpty())
                check((result.ratingSet.endTimeMillis != null) == undefinedRange.isEmpty())
                check(
                    result.ratingSet.ratings.single() ==
                        AribRatingMapper.toTvContentRating(AribParentalRating("JPN", 0x0c), AribRatingMapper.BroadcastProfile.BS_CS),
                )
            }
        }
    }

    private fun verifyScheduleDetailPublished(
        event: AribEvent,
        profile: Int,
    ) {
        val program =
            EventModelMapper()
                .toProgramRecords(listOf(event), profile)
                .single()
                .copy(
                    casFactsCanonicalJson =
                        com.maleicacid.tvinput.tis
                            .testCasFacts(),
                )
        val data = ProviderDataBridge.buildProgramProviderData(program) as ProviderDataBridge.Success
        val item = JSONObject(data.json).getJSONArray("extendedItems").getJSONObject(0)
        check(item.getString("description") == "B")
        check(item.getString("text") == "A")
    }

    @Test
    fun providerDataKeepsEnglishDetailsWhenJapaneseIsUpdatedWithAnUnknownLanguage() {
        fun detail(
            language: String,
            title: Char,
            text: Char,
        ) = listOf(0x4e, 12, 0) + language.map(Char::code) +
            listOf(6, 2, 0x0e, title.code, 2, 0x0e, text.code, 0)

        NativeAribSiParser().use { parser ->
            fun store(
                version: Int,
                descriptors: List<Int>,
                previous: ByteArray? = null,
            ): ProviderDataBridge.Success {
                val body =
                    eitWithDescriptors(descriptors).apply {
                        this[0] = 0x58
                        this[5] = 0xc1 or (version shl 1)
                        this[13] = 0x58
                    }
                check(parser.ingestSection(TsPid(PID_EIT), section(body)) == SiStatus.OK)
                val snapshot = parser.takeProgramPublishSnapshot()
                val program =
                    EventModelMapper()
                        .toProgramRecords(snapshot.events, snapshot.discoveryProfile)
                        .single()
                return ProviderDataBridge.buildProgramProviderData(program, previous) as ProviderDataBridge.Success
            }

            fun texts(result: ProviderDataBridge.Success): Map<String, String> {
                val items = JSONObject(result.json).getJSONArray("extendedItems")
                return (0 until items.length()).associate { index ->
                    val item = items.getJSONObject(index)
                    item.getString("languageCode") to item.getString("text")
                }
            }

            val original = store(0, detail("jpn", 'A', 'B') + detail("eng", 'C', 'D'))
            check(texts(original) == mapOf("jpn" to "B", "eng" to "D"))
            val update = detail("jpn", 'I', 'J') + detail("\u0000\u0000\u0000", 'E', 'F')
            val mixed = store(1, update, original.bytes)
            check(texts(mixed) == mapOf("jpn" to "J", "eng" to "D"))
            val confirmed = store(2, detail("jpn", 'I', 'J'), mixed.bytes)
            check(texts(confirmed) == mapOf("jpn" to "J"))
        }
    }

    @Test fun presentEmptyAuthorityIsIndependentOfFollowingAndWholeTableCompletion() {
        NativeAribSiParser().use { parser ->
            val resolver =
                com.maleicacid.tvinput.tis
                    .CurrentProgramRatingResolver { _, _, _, _, _ -> error("no provider query") }
            val unknown = com.maleicacid.tvinput.tis.CurrentProgramRatingResolver.EitAuthority.Unconfirmed
            val empty = com.maleicacid.tvinput.tis.CurrentProgramRatingResolver.EitAuthority.AuthoritativeEmpty
            val key =
                com.maleicacid.tvinput.common
                    .ServiceKey(0x22, 0x11, 1)
            val following =
                eitWithDescriptors(emptyList()).also {
                    it[6] = 1
                    it[7] = 1
                    it[12] = 1
                }
            val present =
                following
                    .take(14)
                    .toMutableList()
                    .also {
                        it[6] = 0
                        setSectionLength(it, 0xf0)
                    }.toIntArray()
            check(parser.ingestSection(TsPid(PID_EIT), section(following)) == SiStatus.OK)
            check(resolver.eitAuthority(parser.publicationSnapshotReader().invoke().programs, key) == unknown)
            check(parser.ingestSection(TsPid(PID_EIT), section(present)) == SiStatus.OK)
            val gap = parser.publicationSnapshotReader().invoke().programs
            check(
                gap.events
                    .single()
                    .source.sectionNumber == 1,
            )
            check(gap.authoritativeProgramKeysByService.isEmpty())
            announcePfLayers(parser, 4)
            check(
                parser
                    .takeProgramPublishSnapshot()
                    .authoritativeProgramKeysByService
                    .getValue(key)
                    .isNotEmpty(),
            )
            check(resolver.eitAuthority(gap, key) == empty)
            val nextPresent = present.copyOf().also { it[5] = 0xc3 }
            check(parser.ingestSection(TsPid(PID_EIT), section(nextPresent)) == SiStatus.OK)
            val partialFollowing = parser.publicationSnapshotReader().invoke().programs
            check(!partialFollowing.eitInstances.single().complete)
            check(resolver.eitAuthority(partialFollowing, key) == empty)
            val nextFollowing = following.copyOf().also { it[5] = 0xc5 }
            check(parser.ingestSection(TsPid(PID_EIT), section(nextFollowing)) == SiStatus.OK)
            check(resolver.eitAuthority(parser.publicationSnapshotReader().invoke().programs, key) == unknown)
        }
    }

    // 一つの契約の試験集合・時系列を保持し、検証シナリオを分断しない。
    @Suppress("LongMethod")
    @Test
    fun liveRefreshRetainsOneNativeTransactionAcrossPmtAndEitUpdates() {
        NativeAribSiParser().use { parser ->
            announcePfLayers(parser, flags = 4)
            check(parser.ingestSection(TsPid(PID_PMT), section(PMT_WITH_PROGRAM_AND_ES_CA_BODY)) == SiStatus.OK)
            check(parser.ingestSection(TsPid(PID_EIT), section(eitWithDescriptors(emptyList()))) == SiStatus.OK)
            val refresh = parser.publicationSnapshotReader().invoke()
            val oldPid =
                refresh.services
                    .single()
                    .streams
                    .first()
                    .elementaryPid
            val oldEventId =
                refresh.programs.events
                    .single()
                    .eventId
            val nextPmt =
                PMT_WITH_PROGRAM_AND_ES_CA_BODY.copyOf().also {
                    it[5] = 0xc3
                    it[20] = 0x11
                }
            val nextEit =
                eitWithDescriptors(emptyList()).also {
                    it[5] = 0xc3
                    it[15] = 0x35
                }
            check(parser.ingestSection(TsPid(PID_PMT), section(nextPmt)) == SiStatus.OK)
            check(parser.ingestSection(TsPid(PID_EIT), section(nextEit)) == SiStatus.OK)
            // publish/rating/track/selectionは保持したrefreshのみを読む。
            check(
                refresh.services
                    .single()
                    .streams
                    .first()
                    .elementaryPid == oldPid,
            )
            check(
                refresh.programs.events
                    .single()
                    .eventId == oldEventId,
            )
            check(refresh.ingestSequence == refresh.programs.ingestSequence)
            val nextRefresh = parser.publicationSnapshotReader().invoke()
            check(
                nextRefresh.services
                    .single()
                    .streams
                    .first()
                    .elementaryPid == TsPid(0x111),
            )
            check(
                nextRefresh.programs.events
                    .single()
                    .eventId == 0x1235,
            )
            check(nextRefresh.ingestSequence == nextRefresh.programs.ingestSequence)
            check(nextRefresh.ingestSequence > refresh.ingestSequence)
            check(nextRefresh.semanticFactsByServiceKey == nextRefresh.programs.semanticFactsByServiceKey)
        }
    }

    // 一つの契約の試験集合・時系列を保持し、検証シナリオを分断しない。
    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("LongMethod", "MaxLineLength")
    @Test
    fun casOnlyTrafficBypassesSiBudgetAndRefreshWhileReachingCasController() {
        NativeAribSiParser().use { parser ->
            check(parser.ingestSection(TsPid(PID_PAT), section(PAT_BODY)) == SiStatus.OK)
            check(parser.ingestSection(TsPid(PID_SDT), section(SDT_SCRAMBLED_SERVICE_BODY)) == SiStatus.OK)
            check(parser.ingestSection(TsPid(PID_PMT), section(PMT_WITH_PROGRAM_AND_ES_CA_BODY)) == SiStatus.OK)
            check(parser.ingestSection(TsPid(PID_CAT), section(CAT_BODY.copyOf().also { it[13] = 0xee })) == SiStatus.OK)
            check(parser.ingestSection(TsPid(PID_EIT), section(eitWithDescriptors(emptyList()))) == SiStatus.OK)
            val before = parser.publicationSnapshotReader().invoke()
            var ecmCount = 0
            var emmCount = 0
            var refreshCount = 0
            val session =
                object : com.maleicacid.tvinput.tis.CasController.MediaCasSessionBridge {
                    override fun setPrivateData(privateData: ByteArray) = Result.success(Unit)

                    override fun processEcm(section: ByteArray): Result<com.maleicacid.tvinput.tis.EcmProcessResult> {
                        check(section.size == 512)
                        ecmCount++
                        return Result.success(
                            com.maleicacid.tvinput.tis.EcmProcessResult
                                .DiagnosticOnly("test received"),
                        )
                    }

                    override fun close() = Unit
                }
            val factory =
                object : com.maleicacid.tvinput.tis.CasController.MediaCasBridgeFactory {
                    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
                    @Suppress("MaxLineLength")
                    override fun create(caSystemId: Int): Result<com.maleicacid.tvinput.tis.CasController.MediaCasBridge> =
                        Result.success(
                            object : com.maleicacid.tvinput.tis.CasController.MediaCasBridge {
                                override fun setPrivateData(privateData: ByteArray) = Result.success(Unit)

                                override fun openSession() = Result.success(session)

                                override fun processEmm(section: ByteArray): Result<Unit> {
                                    check(section.size == 512)
                                    emmCount++
                                    return Result.success(Unit)
                                }

                                override fun close() = Unit
                            },
                        )
                }
            com.maleicacid.tvinput.tis.CasController(mediaCasFactory = factory).use { cas ->
                cas.updateFromCaMetadata(before.caMetadata)
                val siPids = setOf(TsPid(PID_PAT), TsPid(PID_SDT), TsPid(PID_PMT), TsPid(PID_CAT), TsPid(PID_EIT))
                val ecm = setOf(TsPid(ECM_PID_PROGRAM))
                val emm = setOf(TsPid(0x01ee))
                check((ecm + emm).intersect(siPids).isEmpty())
                val payload = ByteArray(512)
                repeat(9000) {
                    for (pid in ecm + emm) {
                        com.maleicacid.tvinput.tis.SectionFilterPolicy.dispatchSection(
                            pid,
                            siPids,
                            ecm,
                            emm,
                            onSi = {
                                parser.ingestSection(pid, payload)
                                refreshCount++
                            },
                            onEcm = { cas.onEcmSection(pid, payload) },
                            onEmm = { cas.onEmmSection(pid, payload) },
                        )
                    }
                }
                val after = parser.publicationSnapshotReader().invoke()
                check(ecmCount == 9000 && emmCount == 9000 && refreshCount == 0) {
                    "ECM=$ecmCount EMM=$emmCount SI refresh=$refreshCount"
                }
                check(after.ingestSequence == before.ingestSequence)
                check(after.services == before.services && after.programs == before.programs)
                // 不正SIはnativeで拒否し、反復しても確立済みSIと番組を消去しない。
                repeat(9000) {
                    com.maleicacid.tvinput.tis.SectionFilterPolicy.dispatchSection(
                        TsPid(PID_EIT),
                        siPids,
                        ecm,
                        emm,
                        onSi = {
                            parser.ingestSection(TsPid(PID_EIT), payload)
                            refreshCount++
                        },
                        onEcm = { error("not ECM") },
                        onEmm = { error("not EMM") },
                    )
                }
                check(refreshCount == 9000)
                val afterMalformed = parser.publicationSnapshotReader().invoke()
                check(afterMalformed.services == before.services)
                check(afterMalformed.programs.copy(parserDiagnostics = before.programs.parserDiagnostics) == before.programs)
                check(afterMalformed.parserDiagnostics.any { it.code == "SECTION_LENGTH_MISMATCH" })
            }
        }
    }

    // 一つの契約の試験集合・時系列を保持し、検証シナリオを分断しない。
    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("LongMethod", "MaxLineLength")
    @Test
    fun codecDescriptorsSurviveNormalSnapshotAndProviderProjection() {
        NativeAribSiParser().use { parser ->
            val body =
                mutableListOf(
                    0x02,
                    0xb0,
                    0,
                    0,
                    1,
                    0xc1,
                    0,
                    0,
                    0xe1,
                    1,
                    0xf0,
                    0,
                    0x1b,
                    0xe1,
                    1,
                    0xf0,
                    6,
                    0x28,
                    4,
                    100,
                    0,
                    40,
                    0x3f,
                    0x1c,
                    0xe1,
                    2,
                    0xf0,
                    7,
                    0x1c,
                    1,
                    0xff,
                    0x2e,
                    2,
                    0x71,
                    0x5a,
                    0x0f,
                    0xe1,
                    3,
                    0xf0,
                    6,
                    0x2e,
                    4,
                    0xf0,
                    2,
                    0x11,
                    0x90,
                )
            setSectionLength(body, 0xb0)
            check(parser.ingestSection(TsPid(PID_PAT), section(PAT_BODY)) == SiStatus.OK)
            check(parser.ingestSection(TsPid(PID_SDT), section(SDT_SCRAMBLED_SERVICE_BODY)) == SiStatus.OK)
            check(parser.ingestSection(TsPid(PID_PMT), section(body.toIntArray())) == SiStatus.OK)
            val service =
                parser
                    .publicationSnapshotReader()
                    .invoke()
                    .services
                    .single()
            val avc = service.streams.first()
            check(avc.codecFacts.avc == AribAvcSignaling(100, 0, 40))
            check(service.streams[1].codec == "MPEG-4-ALS")
            val aac = service.streams[2]
            check(aac.codec == "AAC" && aac.codecFacts.audioConfigHex == "1190")
            check(aac.codecFacts.audioConfigHeader?.samplingFrequency == 48000)
            val components = ProviderDataBridge.toComponentsObject(AribComponentProjectionPolicy.componentsForService(service))
            check(
                components
                    .getJSONArray("video")
                    .getJSONObject(0)
                    .getString("profileLevel")
                    .contains("level_idc=40"),
            )
            val audio = components.getJSONArray("audio")
            check(audio.getJSONObject(0).getString("codec") == "MPEG-4-ALS")
            check(audio.getJSONObject(1).getString("sourceDescriptor").contains("1190"))
        }
    }

    private fun announcePfLayers(
        parser: NativeAribSiParser,
        flags: Int,
    ) {
        val sdt = SDT_SCRAMBLED_SERVICE_BODY.copyOf().also { it[13] = 0xe1 or (flags shl 2) }
        check(parser.ingestSection(TsPid(PID_PAT), section(PAT_BODY)) == SiStatus.OK)
        check(parser.ingestSection(TsPid(PID_SDT), section(sdt)) == SiStatus.OK)
    }

    private fun verifyTerrestrialPfSources() {
        val resolver =
            com.maleicacid.tvinput.tis
                .CurrentProgramRatingResolver { _, _, _, _, _ -> error("unexpected provider lookup") }
        NativeAribSiParser().use { parser ->
            fun send(
                pid: Int,
                number: Int,
                last: Int,
                id: Int,
                retimed: Boolean = false,
            ) {
                val body = eitWithDescriptors(emptyList())
                body[5] =
                    if (retimed) {
                        0xc5
                    } else if (pid == 0x12) {
                        0xc3
                    } else {
                        0xc1
                    }
                body[6] = number
                body[7] = last
                body[15] = id
                if (retimed) body[18] = 0x13
                check(parser.ingestSection(TsPid(pid), section(body)) == SiStatus.OK)
            }
            announcePfLayers(parser, 7)
            send(0x27, 0, 2, 1)
            send(0x27, 1, 2, 2)
            send(0x27, 2, 2, 3)
            send(0x12, 1, 1, 2)
            val partial = parser.takeProgramPublishSnapshot()
            check(partial.updateWindows.isEmpty())
            val key = partial.events.first().serviceKey
            check(resolver.currentEvent(partial, key, 0)?.source?.pid == TsPid(0x27))
            send(0x12, 0, 1, 1)
            val highAndLow = parser.takeProgramPublishSnapshot()
            check(highAndLow.events.size == 3)
            check(
                highAndLow.events
                    .single { it.eventId == 0x1203 }
                    .source.pid == TsPid(0x27),
            )
            check(highAndLow.updateWindows.none { it.deletionAuthoritative })
            check(highAndLow.authoritativeProgramKeysByService.isEmpty())
            val latest = requireNotNull(resolver.currentEvent(highAndLow, key, 0))
            check(latest.source.pid == TsPid.L_EIT && latest == highAndLow.events.single { it.eventId == 0x1201 })
            check(
                highAndLow.events
                    .single { it.eventId == 0x1202 }
                    .source.pid == TsPid.L_EIT,
            )
            send(0x26, 0, 1, 1)
            send(0x26, 1, 1, 4)
            val complete = parser.takeProgramPublishSnapshot()
            val sources = complete.events.associate { (it.eventId and 0xff) to it.source.pid.value }
            check(complete.events.size == 4 && sources == mapOf(1 to 0x27, 2 to 0x27, 3 to 0x27, 4 to 0x26))
            check(complete.eitInstances.size == 3 && complete.eitInstances.all { it.complete })
            check(resolver.currentEvent(complete, key, 0) == latest)
            val window = complete.updateWindows.single()
            check(window.deletionAuthoritative && window.validProgramStableIdentities.size == 4)
            send(0x27, 0, 2, 1, retimed = true)
            send(0x27, 1, 2, 2, retimed = true)
            send(0x27, 2, 2, 3, retimed = true)
            val retimed = parser.takeProgramPublishSnapshot()
            val current = requireNotNull(resolver.currentEvent(retimed, key, 0))
            check(current.startTimeMillis == latest.startTimeMillis + 3_600_000L)
            check(retimed.events.single { it.eventId == 0x1202 }.startTimeMillis == current.startTimeMillis)
            // Hと同版・同番号で矛盾すると、Hだけが失効し、M/Lの事実を残して削除を止める。
            send(0x12, 0, 1, 8)
            val conflict = parser.takeProgramPublishSnapshot()
            check(conflict.events.none { it.source.pid == TsPid(0x12) })
            check(conflict.events.map { it.eventId and 0xff }.toSet() == setOf(1, 2, 3, 4))
            check(conflict.updateWindows.none { it.deletionAuthoritative })
            check(resolver.currentEvent(conflict, key, 0) == current)
        }
    }

    @Test
    fun updatedSdtExcludesPreviouslyDeclaredEitLayer() {
        verifyUnannouncedEitRequiresReacquisition()
        verifyStoppedScheduleKeepsActualPfHistory()
        verifyPfHistoryKeepsSourcePid()
        for (completeLow in listOf(false, true)) {
            NativeAribSiParser().use { parser ->
                announcePfLayers(parser, 5)

                fun send(
                    pid: TsPid,
                    number: Int,
                    id: Int,
                ) {
                    val body = eitWithDescriptors(emptyList())
                    body[6] = number
                    body[7] = 1
                    body[15] = id
                    check(parser.ingestSection(pid, section(body)) == SiStatus.OK)
                }
                send(TsPid.EIT, 0, 1)
                send(TsPid.EIT, 1, 2)
                send(TsPid.L_EIT, 0, 5)
                if (completeLow) send(TsPid.L_EIT, 1, 6)
                val before = parser.takeProgramPublishSnapshot()
                check(before.events.any { it.source.pid == TsPid.L_EIT })
                val sdt =
                    SDT_SCRAMBLED_SERVICE_BODY.copyOf().also {
                        it[5] = 0xc3
                        it[13] = 0xf1
                    }
                check(parser.ingestSection(TsPid(PID_SDT), section(sdt)) == SiStatus.OK)
                val after = parser.takeProgramPublishSnapshot()
                check(after.eitInstances.none { it.pid == TsPid.L_EIT })
                check(parser.serviceRegistrationSnapshot().eitInstances.none { it.pid == TsPid.L_EIT })
                check(after.events.size == 2 && after.events.all { it.source.pid == TsPid.EIT })
                val window = after.updateWindows.single()
                check(window.deletionAuthoritative && window.validProgramStableIdentities.size == 2)
                send(TsPid.L_EIT, 0, 7)
                sdt[5] = 0xc5
                sdt[7] = 1
                check(parser.ingestSection(TsPid(PID_SDT), section(sdt)) == SiStatus.OK)
                check(parser.takeProgramPublishSnapshot().events.none { it.source.pid == TsPid.L_EIT })
                sdt[5] = 0xc7
                sdt[7] = 0
                sdt[13] = 0xf5
                check(parser.ingestSection(TsPid(PID_SDT), section(sdt)) == SiStatus.OK)
                val waiting = parser.takeProgramPublishSnapshot()
                check(waiting.eitInstances.none { it.pid == TsPid.L_EIT })
                check(waiting.authoritativeProgramKeysByService.isEmpty())
                send(TsPid.L_EIT, 0, 8)
                send(TsPid.L_EIT, 1, 9)
                val resumed = parser.takeProgramPublishSnapshot()
                check(resumed.authoritativeProgramKeysByService.isNotEmpty())
                val lowIds = resumed.events.filter { it.source.pid == TsPid.L_EIT }.map { it.eventId }
                check(lowIds == listOf(0x1208, 0x1209))
            }
        }
    }

    private fun verifyStoppedScheduleKeepsActualPfHistory() {
        NativeAribSiParser().use { parser ->
            val sdt = SDT_SCRAMBLED_SERVICE_BODY.copyOf().also { it[13] = 0xf3 }
            val pf = eitWithDescriptors(emptyList())
            val emptySchedule =
                pf
                    .take(14)
                    .toMutableList()
                    .also {
                        it[0] = 0x50
                        it[13] = 0x50
                        setSectionLength(it, 0xf0)
                    }.toIntArray()
            check(parser.ingestSection(TsPid(PID_SDT), section(sdt)) == SiStatus.OK)
            check(parser.ingestSection(TsPid.EIT, section(pf)) == SiStatus.OK)
            check(parser.ingestSection(TsPid.EIT, section(emptySchedule)) == SiStatus.OK)
            val initial = parser.takeProgramPublishSnapshot().updateWindows.single()
            pf[5] = 0xc3
            pf[15] = 0x35
            pf[18] = 0x13
            check(parser.ingestSection(TsPid.EIT, section(pf)) == SiStatus.OK)
            sdt[5] = 0xc3
            sdt[13] = 0xf1
            check(parser.ingestSection(TsPid(PID_SDT), section(sdt)) == SiStatus.OK)
            val updated = parser.takeProgramPublishSnapshot()
            val windows = updated.updateWindows
            check(updated.eitInstances.none { it.tableId == 0x50 })
            check(windows.all { it.deletionAuthoritative })
            check(windows.first().currentVersionBoundsByPid == emptyMap<TsPid, List<Pair<Long, Long>>>())
            check(
                windows.last().currentVersionBoundsByPid ==
                    mapOf(TsPid.EIT to listOf(windows.last().windowStartMillis to windows.last().windowEndMillis)),
            )
            check(
                windows.map { it.windowStartMillis to it.windowEndMillis } ==
                    listOf(
                        initial.windowStartMillis to initial.windowEndMillis,
                        (initial.windowStartMillis + 3_600_000L) to (initial.windowEndMillis + 3_600_000L),
                    ),
            )
        }
    }

    private fun verifyPfHistoryKeepsSourcePid() {
        NativeAribSiParser().use { parser ->
            announcePfLayers(parser, 5)

            fun send(
                pid: TsPid,
                version: Int,
                minutes: Int,
            ) {
                val present =
                    eitWithDescriptors(emptyList()).apply {
                        this[5] = 0xc1 or (version shl 1)
                        this[7] = 1
                        this[22] = minutes
                    }
                val following =
                    present.copyOf().apply {
                        this[6] = 1
                        this[15] = 0x35
                        this[19] = minutes
                        if (version == 3) this[24] = 0x60
                    }
                check(parser.ingestSection(pid, section(present)) == SiStatus.OK)
                check(parser.ingestSection(pid, section(following)) == SiStatus.OK)
            }
            val pids = listOf(TsPid.EIT, TsPid.L_EIT)
            pids.forEach { send(it, 1, 0x30) }
            val first = parser.takeProgramPublishSnapshot().updateWindows.single()
            val start = first.windowStartMillis
            val longBounds = listOf(start to start + 3_600_000L)
            val shortBounds = listOf(start to start + 1_200_000L)
            pids.forEach { send(it, 2, 0x10) }
            val shortened = parser.takeProgramPublishSnapshot().updateWindows.single()
            check(shortened.currentVersionBoundsByPid == pids.associateWith { shortBounds })
            check(shortened.previousVersionBoundsByPid == pids.associateWith { longBounds })
            send(TsPid.L_EIT, 3, 0x10)
            val changed = parser.takeProgramPublishSnapshot().updateWindows.single()
            check(changed.currentVersionBoundsByPid == pids.associateWith { shortBounds })
            check(changed.previousVersionBoundsByPid == mapOf(TsPid.EIT to longBounds, TsPid.L_EIT to shortBounds))
        }
    }

    private fun verifyUnannouncedEitRequiresReacquisition() {
        NativeAribSiParser().use { parser ->
            val resolver =
                com.maleicacid.tvinput.tis
                    .CurrentProgramRatingResolver { _, _, _, _, _ -> error("authority lookup should not query") }
            val key =
                com.maleicacid.tvinput.common
                    .ServiceKey(0x22, 0x11, 1)
            val unconfirmed = com.maleicacid.tvinput.tis.CurrentProgramRatingResolver.EitAuthority.Unconfirmed
            val pf = eitWithDescriptors(emptyList())
            val schedule =
                eitWithDescriptors(emptyList()).also {
                    it[0] = 0x50
                    it[13] = 0x50
                    it[15] = 0x35
                }

            fun send(
                pid: TsPid,
                bytes: IntArray,
            ) {
                check(parser.ingestSection(pid, section(bytes)) == SiStatus.OK)
            }

            fun sdt(
                version: Int,
                flags: Int,
                last: Int = 0,
            ) {
                val body = SDT_SCRAMBLED_SERVICE_BODY.copyOf()
                body[5] = 0xc1 or (version shl 1)
                body[7] = last
                body[13] = 0xf0 or flags
                send(TsPid(PID_SDT), body)
            }

            sdt(0, 3)
            send(TsPid.EIT, pf)
            send(TsPid.EIT, schedule)
            check(
                parser
                    .takeProgramPublishSnapshot()
                    .events
                    .single()
                    .eventId == 0x1234,
            )
            sdt(1, 2)
            val stopped = parser.takeProgramPublishSnapshot()
            val authority = resolver.eitAuthority(stopped, key)
            check(authority == com.maleicacid.tvinput.tis.CurrentProgramRatingResolver.EitAuthority.PfNotBroadcast)
            val event = stopped.events.single()
            val result =
                resolver.resolveDetailed(
                    channelUri = null,
                    serviceKey = key,
                    latestEvents = stopped.events,
                    ratingProfile = AribRatingMapper.BroadcastProfile.BS_CS,
                    nowMillis = event.startTimeMillis,
                    eitAuthority = authority,
                )
            check(result is com.maleicacid.tvinput.tis.CurrentProgramRatingResolver.ResolveResult.Ratings)
            check(result.ratingSet.eventId == 0x1235)
            // 送出停止後の放送データも、SDTの再開が確定するまで採用しない。
            send(TsPid.EIT, pf)
            sdt(2, 2, last = 1)
            for (version in 2..3) {
                if (version == 3) sdt(version, 3)
                val snapshot = parser.takeProgramPublishSnapshot()
                check(snapshot.events.single().eventId == 0x1235)
                check(snapshot.updateWindows.isEmpty())
                check(resolver.eitAuthority(snapshot, key) == unconfirmed)
            }
            send(TsPid.EIT, pf)
            val resumed = parser.takeProgramPublishSnapshot()
            check(resumed.events.single().eventId == 0x1234)
            check(resumed.updateWindows.single().deletionAuthoritative)
            check(resolver.eitAuthority(resumed, key) != unconfirmed)
        }
    }

    @Test fun eitInstanceCompletionKeepsTransportScopesAndVersionsSeparate() {
        verifyTerrestrialPfSources()
        NativeAribSiParser().use { parser ->
            fun body(
                number: Int,
                tsid: Int = 0x11,
                version: Int = 31,
            ): IntArray =
                eitWithDescriptors(emptyList()).also {
                    it[5] = 0xc1 or (version shl 1)
                    it[6] = number
                    it[7] = 1
                    it[9] = tsid
                    it[15] = 0x34 + number
                }
            check(parser.ingestSection(TsPid(0x12), section(body(0))) == SiStatus.OK)
            check(parser.ingestSection(TsPid(0x12), section(body(1, tsid = 0x12))) == SiStatus.OK)
            val partial = parser.serviceRegistrationSnapshot().eitInstances
            check(partial.size == 2 && partial.none { it.complete })
            check(partial.first().receivedSections == listOf(0))
            check(partial.first().missingSections == listOf(1))
            check(parser.takeProgramPublishSnapshot().updateWindows.isEmpty())
            check(parser.ingestSection(TsPid(0x12), section(body(1))) == SiStatus.OK)
            announcePfLayers(parser, 4)
            val complete = parser.takeProgramPublishSnapshot()
            check(complete.eitInstances.count { it.complete } == 1)
            check(complete.updateWindows.single().deletionAuthoritative)
            check(parser.ingestSection(TsPid(0x12), section(body(0, version = 0))) == SiStatus.OK)
            check(parser.ingestSection(TsPid(0x12), section(body(0, version = 31))) == SiStatus.OK)
            val newer = parser.serviceRegistrationSnapshot().eitInstances.first()
            check(newer.version == 0 && !newer.complete)
            check(parser.takeProgramPublishSnapshot().updateWindows.isEmpty())
        }
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun caDiscoveryDoesNotDependOnClearLivePlaybackSnapshot() {
        val parser = NativeAribSiParser()
        try {
            check(parser.ingestSection(TsPid(PID_PAT), section(PAT_BODY)) == SiStatus.OK)
            check(parser.ingestSection(TsPid(PID_SDT), section(SDT_SCRAMBLED_SERVICE_BODY)) == SiStatus.OK)
            check(parser.ingestSection(TsPid(PID_PMT), section(PMT_WITH_PROGRAM_AND_ES_CA_BODY)) == SiStatus.OK)
            check(parser.ingestSection(TsPid(PID_CAT), section(CAT_BODY)) == SiStatus.OK)

            // サービス登録 snapshot はチャンネル登録可否判定用に予約する。
            // CAS検出は、そのsnapshotが空かどうかに依存してはならない。

            val snapshot = parser.casDiscoverySnapshot()
            val discoveryServices = snapshot.services
            check(discoveryServices.single().serviceKey.serviceId == SERVICE_ID)

            val liveSnapshot = parser.publicationSnapshotReader().invoke()
            check(liveSnapshot.services == snapshot.services)
            check(liveSnapshot.pmtPids.values.single() == TsPid(PID_PMT))
            check(liveSnapshot.caMetadata == snapshot.caMetadata)
            check(liveSnapshot.caMetadata.any { it.source == CaMetadataSource.PROGRAM && it.ecmPid == TsPid(ECM_PID_PROGRAM) })
            check(
                liveSnapshot.effectiveCaMetadata.any {
                    it.source == CaMetadataSource.ELEMENTARY_STREAM && it.elementaryPid == TsPid(AUDIO_PID) &&
                        it.ecmPid == TsPid(ECM_PID_PROGRAM)
                },
            )
            check(
                liveSnapshot.effectiveCaMetadata.none {
                    it.source == CaMetadataSource.ELEMENTARY_STREAM && it.elementaryPid == TsPid(VIDEO_PID) &&
                        it.ecmPid == TsPid(ECM_PID_PROGRAM)
                },
            )
            check(liveSnapshot.catEmmPids == listOf(TsPid(EMM_PID)))

            val metadata = snapshot.caMetadata
            check(metadata.any { it.source == CaMetadataSource.PROGRAM && it.ecmPid == TsPid(ECM_PID_PROGRAM) }) {
                "番組単位CA_descriptorはCAS検出から見える必要があります"
            }
            check(
                metadata.any {
                    it.source == CaMetadataSource.ELEMENTARY_STREAM && it.elementaryPid == TsPid(VIDEO_PID) &&
                        it.ecmPid == TsPid(ECM_PID_ES)
                },
            ) {
                "ES単位CA_descriptorはCAS検出から見える必要があります"
            }
            check(metadata.any { it.source == CaMetadataSource.CAT && it.serviceKey == null && it.emmPid == TsPid(EMM_PID) }) {
                "CAT EMM PIDはサービス行公開と独立して見える必要があります"
            }

            val facts =
                parser.serviceRegistrationSnapshot().semanticFactsByServiceKey.values.single {
                    it.serviceKey.serviceId == SERVICE_ID
                }
            val diagnostic = ServicePolicyEvaluator.evaluate(facts)
            check(!diagnostic.clearLivePlaybackStaticallyEligible)
            check(diagnostic.requiresCas) {
                "CAS要否は既存の型付き放送事実に保持する必要があります"
            }
            check("CAS_NOT_IMPLEMENTED" !in diagnostic.reasons && "CAS_REQUIRED" !in diagnostic.reasons) {
                "SIのCAS要否からruntime plugin実装可否を推定してはなりません: ${diagnostic.reasons}"
            }
        } finally {
            parser.close()
        }
    }

    // BS/CS110の実section投入からJNI snapshot・登録判定までを一連の契約として検証する。
    // テストのみを行数制限のために分断すると、判定の前後関係と欠落表の因果が追いにくくなる。
    @Suppress("LongMethod")
    @Test
    fun satelliteOtherTablesMayRemainIncompleteWhileCurrentServiceIsRegistrationReady() {
        for ((profile, smdIdentifier, broadcastSystem) in listOf(
            Triple(SiDiscoveryProfile.BS, 0x02, BroadcastSystem.ISDB_S_BS),
            Triple(SiDiscoveryProfile.CS110, 0x04, BroadcastSystem.ISDB_S_110CS),
        )) {
            NativeAribSiParser().use { parser ->
                parser.setDiscoveryProfile(profile)
                check(parser.ingestSection(TsPid(PID_PAT), section(PAT_BODY)) == SiStatus.OK)
                check(parser.ingestSection(TsPid(PID_SDT), section(SDT_SCRAMBLED_SERVICE_BODY)) == SiStatus.OK)
                val mpeg2Pmt = PMT_WITH_PROGRAM_AND_ES_CA_BODY.copyOf().also { it[18] = 0x02 }
                check(parser.ingestSection(TsPid(PID_PMT), section(mpeg2Pmt)) == SiStatus.OK)

                // actual NITがない段階では、other表とは無関係に登録不可のまま。
                val beforeActualNit = parser.serviceRegistrationSnapshot()
                val missingNitFacts = beforeActualNit.semanticFactsByServiceKey.values.single()
                check("NIT" in missingNitFacts.missingComponents)
                check(
                    !ServicePolicyEvaluator
                        .evaluate(missingNitFacts, expectedSmdBroadcastSystem = broadcastSystem)
                        .registrationReady,
                )

                // network-level SMDとcurrent transportが一致するactual NITを受理。
                val nit =
                    mutableListOf(
                        0x40,
                        0xf0,
                        0x00,
                        0x00,
                        0x22,
                        0xc1,
                        0x00,
                        0x00,
                        0xf0,
                        0x04,
                        0xfe,
                        0x02,
                        smdIdentifier,
                        0x00,
                        0xf0,
                        0x06,
                        0x00,
                        0x11,
                        0x00,
                        0x22,
                        0xf0,
                        0x00,
                    )
                setSectionLength(nit, 0xf0)
                check(parser.ingestSection(TsPid(0x0010), section(nit.toIntArray())) == SiStatus.OK)
                val snapshot = parser.serviceRegistrationSnapshot()
                val facts = snapshot.semanticFactsByServiceKey.values.single()
                check(snapshot.actualTransports.any { it.originalNetworkId == 0x22 && it.transportStreamId == 0x11 })
                check(
                    snapshot.tableRequirements.any { it.component == "SDT-other" && it.required && !it.complete },
                )
                if (profile == SiDiscoveryProfile.CS110) {
                    check(
                        snapshot.tableRequirements.any { it.component == "NIT-other" && it.required && !it.complete },
                    )
                }
                check(facts.missingComponents.isEmpty()) {
                    "other表の未完成がcurrent serviceへ漏れています: ${facts.missingComponents}"
                }
                val decision =
                    ServicePolicyEvaluator.evaluate(facts, expectedSmdBroadcastSystem = broadcastSystem)
                check(decision.registrationReady && decision.requiresCas && decision.casDecisionReady) {
                    "放送由来CA事実を維持した現在サービスを登録できません state=${decision.state} reasons=${decision.reasons}"
                }
                check(!decision.clearLivePlaybackStaticallyEligible && !decision.livePlaybackEligible(false))
            }
        }
    }

    @Test fun serviceNamesPreserveAbsentAndPresentEmptyValuesAcrossJni() {
        val parser = NativeAribSiParser()
        try {
            check(parser.ingestSection(TsPid(PID_SDT), section(SDT_SCRAMBLED_SERVICE_BODY)) == SiStatus.OK)
            val present = parser.serviceRegistrationSnapshot()
            check(present.services.single().providerName == "")
            check(
                present.semanticFactsByServiceKey.values
                    .single()
                    .providerName == "",
            )
            val absentBody =
                mutableListOf(
                    0x42,
                    0xf0,
                    0,
                    0,
                    0x11,
                    0xc3,
                    0,
                    0,
                    0,
                    0x22,
                    0,
                    0,
                    1,
                    0xfc,
                    0x80,
                    0,
                )
            setSectionLength(absentBody, 0xf0)
            check(parser.ingestSection(TsPid(PID_SDT), section(absentBody.toIntArray())) == SiStatus.OK)
            val absent = parser.serviceRegistrationSnapshot()
            check(absent.services.single().name == null)
            check(absent.services.single().providerName == null)
            check(
                absent.semanticFactsByServiceKey.values
                    .single()
                    .name == null,
            )
        } finally {
            parser.close()
        }
    }

    @Test fun nitTransportMetadataSurvivesTheSemanticBoundary() {
        val parser = NativeAribSiParser()
        try {
            val networkName = listOf(0x1b, 0x28, 0x42) + "Network".map { it.code }
            val tsName = listOf(0x1b, 0x28, 0x42) + "Transport".map { it.code }
            val networkDescriptor = listOf(0x40, networkName.size) + networkName
            val transmission = listOf(0x0f, 1, 0, 1)
            val tsDescriptor =
                listOf(0xcd, tsName.size + 2 + transmission.size, 7, (tsName.size shl 2) or 1) +
                    tsName +
                    transmission
            val tsLoop = listOf(0, 0x11, 0, 0x22, 0xf0, tsDescriptor.size) + tsDescriptor
            val nit =
                (
                    listOf(0x40, 0xb0, 0, 0, 0x22, 0xc1, 0, 0, 0xf0, networkDescriptor.size) +
                        networkDescriptor + listOf(0xf0, tsLoop.size) + tsLoop
                ).toMutableList()
            setSectionLength(nit, 0xb0)
            check(parser.ingestSection(TsPid(0x10), section(nit.toIntArray())) == SiStatus.OK)
            check(parser.ingestSection(TsPid(PID_SDT), section(SDT_SCRAMBLED_SERVICE_BODY)) == SiStatus.OK)
            val transport = parser.serviceRegistrationSnapshot().actualTransportMetadata.single()
            check(transport.networkName == "Network")
            check(transport.transportStreamName == "Transport")
            check(transport.remoteControlKeyId == 7)
            check(transport.sdtActual)
        } finally {
            parser.close()
        }
    }

    @Test
    fun splitNitNetworkMetadataAllowsRegistrationInBothSectionOrders() {
        val pat =
            PAT_BODY.copyOf().also {
                it[3] = 0x7f
                it[4] = 0xe0
            }
        val sdt =
            SDT_SCRAMBLED_SERVICE_BODY.copyOf().also {
                it[3] = 0x7f
                it[4] = 0xe0
                it[8] = 0x7f
                it[9] = 0xe0
            }
        val pmt = PMT_WITH_PROGRAM_AND_ES_CA_BODY.copyOf().also { it[18] = 0x02 }
        val network = mutableListOf(0x40, 0xf0, 0, 0x7f, 0xe0, 0xc1, 0, 1, 0xf0, 8, 0x40, 2, 0x0e, 'N'.code)
        network += listOf(0xfe, 2, 3, 0, 0xf0, 0)
        val transportDescriptors = listOf(0xcd, 8, 1, 9, 0x0e, 'A'.code, 0x0f, 1, 0, 1, 0x41, 3, 0, 1, 1)
        val transport =
            mutableListOf(0x40, 0xf0, 0, 0x7f, 0xe0, 0xc1, 1, 1, 0xf0, 0, 0xf0, 6 + transportDescriptors.size)
        transport += listOf(0x7f, 0xe0, 0x7f, 0xe0, 0xf0, transportDescriptors.size) + transportDescriptors
        setSectionLength(network, 0xf0)
        setSectionLength(transport, 0xf0)
        for (order in listOf(listOf(network, transport), listOf(transport, network))) {
            NativeAribSiParser().use { parser ->
                parser.setDiscoveryProfile(SiDiscoveryProfile.ISDB_T)
                for ((pid, body) in listOf(PID_PAT to pat, PID_SDT to sdt, PID_PMT to pmt)) {
                    check(parser.ingestSection(TsPid(pid), section(body)) == SiStatus.OK)
                }
                check(parser.ingestSection(TsPid.NIT, section(order[0].toIntArray())) == SiStatus.OK)
                val pending =
                    parser
                        .serviceRegistrationSnapshot()
                        .semanticFactsByServiceKey.values
                        .single()
                check(
                    !ServicePolicyEvaluator
                        .evaluate(pending, expectedSmdBroadcastSystem = BroadcastSystem.ISDB_T)
                        .registrationReady,
                )
                check(parser.ingestSection(TsPid.NIT, section(order[1].toIntArray())) == SiStatus.OK)
                val snapshot = parser.serviceRegistrationSnapshot()
                val facts = snapshot.semanticFactsByServiceKey.values.single()
                val decision =
                    ServicePolicyEvaluator.evaluate(
                        facts,
                        expectedSmdBroadcastSystem = BroadcastSystem.ISDB_T,
                    )
                check(decision.registrationReady) { "完成NITの登録不可: ${decision.reasons}" }
                check(snapshot.actualTransportMetadata.single().networkName == "N")
                check(snapshot.actualTransportMetadata.single().transportStreamName == "A")
            }
        }
    }

    // 一つの契約の試験集合・時系列を保持し、検証シナリオを分断しない。
    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("LongMethod", "MaxLineLength")
    @Test
    fun eitDescriptorFactsSurviveBulkSnapshotAndProgramProviderData() {
        val parser = NativeAribSiParser()
        try {
            announcePfLayers(parser, flags = 4)
            check(parser.ingestSection(TsPid(PID_PMT), section(pmtWithComponentTagsBody())) == SiStatus.OK)
            check(parser.ingestSection(TsPid(PID_EIT), section(eitWithDescriptorFactsBody())) == SiStatus.OK)

            val event =
                parser
                    .publicationSnapshotReader()
                    .invoke()
                    .programs
                    .events
                    .single()
            val video =
                event.descriptors.components.video
                    .single()
            check(video.esPid == TsPid(VIDEO_PID))
            check(video.streamType == 0x1b)
            check(video.codec == "H.264")
            check(video.componentType == 0xb3)
            check(video.resolution == "1080")
            check(video.scan == "interlaced")
            check(video.aspect == "16:9")
            check(video.sourceDescriptor == "component_descriptor")

            val audio =
                event.descriptors.components.audio
                    .single()
            check(audio.esPid == TsPid(AUDIO_PID))
            check(audio.streamType == 0x0f)
            check(audio.codec == "AAC")
            check(audio.componentType == 0x02)
            check(audio.language == "jpn")
            check(audio.secondLanguage == "eng")
            check(audio.channelConfiguration == "1/0+1/0")
            check(audio.channelCount == 2)
            check(audio.samplingInfo == "48kHz")
            check(audio.sampleRateHz == 48_000)
            check(audio.audioDescription == false)
            check(audio.hardOfHearing == false)
            check(audio.dualMono == true)
            check(audio.sourceDescriptor == "audio_component_descriptor")

            check(event.descriptors.series?.expireDateValid == true)
            check(event.descriptors.series?.expireDate == 0xe123)
            check(event.descriptors.series?.episodeNumber == 3)
            check(event.descriptors.series?.lastEpisodeNumber == 12)
            check(
                event.descriptors.linkage
                    .single()
                    .privateDataPrefixHex == "aabb",
            )

            val program =
                EventModelMapper()
                    .toProgramRecords(
                        listOf(event),
                        profile = SiDiscoveryProfile.ISDB_T,
                    ).single()
                    .copy(
                        casFactsCanonicalJson =
                            com.maleicacid.tvinput.tis
                                .testCasFacts(),
                    )
            val providerData = JSONObject((ProviderDataBridge.buildProgramProviderData(program) as ProviderDataBridge.Success).json)
            val providerVideo = providerData.getJSONObject("components").getJSONArray("video").getJSONObject(0)
            check(providerVideo.getString("resolution") == "1080")
            check(providerVideo.getString("scan") == "interlaced")
            check(providerVideo.getString("aspect") == "16:9")
            check(providerVideo.getString("sourceDescriptor") == "component_descriptor")
            check(!providerVideo.has("diagnosticCode"))
            check(!providerVideo.has("r51PlaybackSupported"))

            val providerAudio = providerData.getJSONObject("components").getJSONArray("audio").getJSONObject(0)
            check(providerAudio.getString("channelConfiguration") == "1/0+1/0")
            check(providerAudio.getString("samplingInfo") == "48kHz")
            check(providerAudio.getString("sourceDescriptor") == "audio_component_descriptor")
            check(!providerAudio.has("diagnosticCode"))
            check(!providerAudio.has("liveViewableClaim"))

            val providerSeries = providerData.getJSONObject("series")
            check(providerSeries.getBoolean("expireDateValid"))
            check(providerSeries.getInt("expireDate") == 0xe123)
            check(providerSeries.getInt("episodeNumber") == 3)
            check(providerSeries.getInt("lastEpisodeNumber") == 12)
            check(!providerData.toString().contains("field=seriesName"))
            check(providerData.getJSONArray("linkage").getJSONObject(0).getString("privateDataPrefixHex") == "aabb")
            check(!providerData.getJSONObject("freeCaMode").has("text"))
        } finally {
            parser.close()
        }
    }

    @Test fun malformedEitCannotBecomeAProgramButItsDiagnosticsRemainVisible() {
        val malformedBodies =
            listOf(
                eitWithDescriptors(listOf(0x55, 5, 0x4a, 0x50, 0x4e, 15, 0xaa)),
                eitWithDescriptors(listOf(0x55, 4, 0x4a, 0x50)),
                eitWithDescriptors(emptyList()).also { it[25] = 4 },
            )
        for (body in malformedBodies) {
            NativeAribSiParser().use { parser ->
                check(parser.ingestSection(TsPid(PID_EIT), section(eitWithDescriptors(emptyList()))) == SiStatus.OK)
                val valid = parser.publicationSnapshotReader().invoke().programs
                check(EventModelMapper().toProgramRecords(valid.events, valid.discoveryProfile).size == 1)
                body[5] = 0xc3
                check(parser.ingestSection(TsPid(PID_EIT), section(body)) == SiStatus.OK)
                val invalid = parser.publicationSnapshotReader().invoke().programs
                check(invalid.events.isEmpty())
                check(EventModelMapper().toProgramRecords(invalid.events, invalid.discoveryProfile).isEmpty())
                check(invalid.updateWindows.none { it.deletionAuthoritative })
                check(invalid.descriptorDiagnostics.isNotEmpty() || invalid.parserDiagnostics.isNotEmpty())
                check(
                    invalid.eitInstances
                        .single()
                        .safeSections
                        .isEmpty(),
                )
            }
        }
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun truncatedEventLoopRetainsCompleteDescriptorsAndAllAvailableBytes() {
        NativeAribSiParser().use { parser ->
            val valid = listOf(0x55, 4, 0x4a, 0x50, 0x4e, 12)
            val truncated = listOf(0x55, 255) + (0 until 100).toList()
            val available = valid + truncated
            val body = eitWithDescriptors(available)
            val declared = available.size + 155
            body[24] = (body[24] and 0xf0) or (declared shr 8)
            body[25] = declared and 0xff
            check(parser.ingestSection(TsPid(PID_EIT), section(body)) == SiStatus.OK)
            val snapshot = parser.takeProgramPublishSnapshot()
            val table = snapshot.eitInstances.single()
            check(table.receivedSections == listOf(0) && table.safeSections.isEmpty())
            check(!EpgSectionPolicy.hasCompleteActualPf(SiDiscoveryProfile.ISDB_T, listOf(table), table.serviceKey, 4))
            check(snapshot.events.isEmpty() && snapshot.authoritativeProgramKeysByService.isEmpty())
            check(snapshot.updateWindows.none { it.deletionAuthoritative })
            val excluded = snapshot.excludedEventDescriptorFacts.single()
            check(excluded.descriptors.parentalRatings == listOf(AribParentalRating("JPN", 12)))
            val loop = requireNotNull(excluded.descriptors.diagnostics.truncatedDescriptorLoop)
            check(loop.declaredLength == declared && loop.parseStatus == SiParseStatus.TRUNCATED_DESCRIPTOR)
            check(loop.rawBytesHex == available.joinToString("") { it.toString(16).padStart(2, '0') })
            val facts = JSONObject(requireNotNull(excluded.descriptors.diagnostics.descriptorFactsCanonicalJson))
            val ratings = facts.getJSONArray("parentalRatingDescriptors")
            check(
                ratings
                    .getJSONObject(0)
                    .getJSONArray("entries")
                    .getJSONObject(0)
                    .getInt("rawRatingByte") == 12,
            )
            check(ratings.getJSONObject(1).getString("parseStatus") == "TruncatedDescriptor")
            check(ratings.getJSONObject(1).getString("rawDescriptorHex") == truncated.joinToString("") { it.toString(16).padStart(2, '0') })
            check(snapshot.descriptorDiagnostics.isNotEmpty())
        }
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    // 候補の処理と入れ子の資源寿命を同じ手順内で確認できる構造を保つ。
    @Suppress("MaxLineLength", "NestedBlockDepth")
    @Test
    fun timingIdentityIsNullableWithoutLosingRawEventFacts() {
        for (state in listOf("DEFINED", "UNDEFINED_TIME", "BOTH_TIMING_UNDEFINED", "MALFORMED_TIMING")) {
            NativeAribSiParser().use { parser ->
                val body = eitWithDescriptors(listOf(0x55, 5, 0x4a, 0x50, 0x4e, 12, 0xaa))
                when (state) {
                    "UNDEFINED_TIME" -> for (index in 16..20) body[index] = 0xff
                    "BOTH_TIMING_UNDEFINED" -> for (index in 16..23) body[index] = 0xff
                    "MALFORMED_TIMING" -> body[18] = 0xfa
                }
                check(parser.ingestSection(TsPid(PID_EIT), section(body)) == SiStatus.OK)
                val snapshot = parser.publicationSnapshotReader().invoke().programs
                val excluded = snapshot.excludedEventDescriptorFacts.single()
                check(excluded.eventId == 0x1234)
                check((excluded.stableIdentity != null) == (state == "DEFINED" || state == "UNDEFINED_TIME"))
                val facts = JSONObject(requireNotNull(excluded.descriptors.diagnostics.descriptorFactsCanonicalJson))
                check(facts.getJSONArray("parentalRatingDescriptors").getJSONObject(0).getString("rawDescriptorHex") == "55054a504e0caa")
                check(snapshot.descriptorDiagnostics.isNotEmpty())
                check(snapshot.events.isEmpty() && snapshot.authoritativeProgramKeysByService.isEmpty())
            }
        }
    }

    @Test fun longMalformedParentalFactsRemainInNonPublishableBulk() {
        NativeAribSiParser().use { parser ->
            val valid = listOf(0x55, 4, 0x4a, 0x50, 0x4e, 12)
            val malformed = listOf(0x55, 255) + (0 until 255).toList()
            val expectedHex = malformed.joinToString("") { it.toString(16).padStart(2, '0') }
            check(parser.ingestSection(TsPid(PID_EIT), section(eitWithDescriptors(valid + malformed))) == SiStatus.OK)
            val full = parser.publicationSnapshotReader().invoke().programs
            for (snapshot in listOf(parser.takeProgramPublishSnapshot(), full)) {
                check(snapshot.events.isEmpty())
                check(EventModelMapper().toProgramRecords(snapshot.events, snapshot.discoveryProfile).isEmpty())
                check(snapshot.updateWindows.none { it.deletionAuthoritative })
                check(snapshot.authoritativeProgramKeysByService.isEmpty())
                val excluded = snapshot.excludedEventDescriptorFacts.single()
                check(excluded.eventId == 0x1234 && excluded.source.tableId == 0x4e)
                check(excluded.descriptors.parentalRatings == listOf(AribParentalRating("JPN", 12)))
                val facts = JSONObject(requireNotNull(excluded.descriptors.diagnostics.descriptorFactsCanonicalJson))
                val ratings = facts.getJSONArray("parentalRatingDescriptors")
                check(ratings.length() == 2)
                val validFact = ratings.getJSONObject(0)
                check(validFact.getString("parseStatus") == "OK")
                val entry = validFact.getJSONArray("entries").getJSONObject(0)
                check(entry.getString("countryCode") == "JPN" && entry.getInt("rawRatingByte") == 12)
                val malformedFact = ratings.getJSONObject(1)
                check(malformedFact.getString("parseStatus") == "MalformedLength")
                check(malformedFact.getJSONArray("entries").length() == 0)
                check(malformedFact.getString("rawDescriptorHex") == expectedHex && expectedHex.length == 514)
                check(snapshot.descriptorDiagnostics.isNotEmpty())
            }
        }
    }

    // 一つの契約の試験集合・時系列を保持し、検証シナリオを分断しない。
    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    // 候補の処理と入れ子の資源寿命を同じ手順内で確認できる構造を保つ。
    @Suppress("LongMethod", "MaxLineLength", "NestedBlockDepth")
    @Test
    fun rejectedRatingsAndFullUnknownDescriptorsSurviveProductionPublication() {
        val parser = NativeAribSiParser()
        try {
            val valid = listOf(0x55, 4, 0x4a, 0x50, 0x4e, 12)
            val unsupported = listOf(0x55, 4, 0xff, 0, 0x58, 0x8f)
            val unknown = listOf(0xfe, 80) + (0 until 80).toList()
            val body = eitWithDescriptors(valid + unsupported + unknown)
            check(parser.ingestSection(TsPid(PID_EIT), section(body)) == SiStatus.OK)
            val event =
                parser
                    .publicationSnapshotReader()
                    .invoke()
                    .programs
                    .events
                    .single()
            check(event.descriptors.parentalRatings == listOf(AribParentalRating("JPN", 12)))
            val facts = JSONObject(requireNotNull(event.descriptors.diagnostics.descriptorFactsCanonicalJson))
            val ratings = facts.getJSONArray("parentalRatingDescriptors")
            check(ratings.length() == 2)
            check(ratings.getJSONObject(0).getString("parseStatus") == "OK")
            check(ratings.getJSONObject(1).getString("rawDescriptorHex") == "5504ff00588f")
            check(
                ratings
                    .getJSONObject(1)
                    .getJSONArray("entries")
                    .getJSONObject(0)
                    .getString("countryCode")
                    .map { it.code } ==
                    listOf(255, 0, 88),
            )
            val rawUnknown = facts.getJSONArray("unknownDescriptors").getJSONObject(0).getString("rawDescriptorHex")
            check(rawUnknown.length == 164 && rawUnknown.endsWith("4d4e4f"))
            val program =
                EventModelMapper()
                    .toProgramRecords(
                        listOf(event),
                        profile = SiDiscoveryProfile.ISDB_T,
                    ).single()
                    .copy(
                        casFactsCanonicalJson =
                            com.maleicacid.tvinput.tis
                                .testCasFacts(),
                    )
            val stored = (ProviderDataBridge.buildProgramProviderData(program) as ProviderDataBridge.Success).json
            val canonical = JSONObject(stored)
            check(canonical.getJSONArray("ratings").length() == 1)
            val savedFacts = canonical.getJSONObject("diagnostics").getJSONObject("descriptorFacts")
            val savedRatings = savedFacts.getJSONArray("parentalRatingDescriptors")
            check(savedRatings.length() == ratings.length())
            for (index in 0 until ratings.length()) {
                val before = ratings.getJSONObject(index)
                val after = savedRatings.getJSONObject(index)
                check(after.getString("rawDescriptorHex") == before.getString("rawDescriptorHex"))
                check(after.getString("parseStatus") == before.getString("parseStatus"))
                val beforeEntries = before.getJSONArray("entries")
                val afterEntries = after.getJSONArray("entries")
                check(beforeEntries.length() == afterEntries.length())
                for (entryIndex in 0 until beforeEntries.length()) {
                    for (key in listOf("countryCode", "rawRatingByte", "parseStatus")) {
                        check(beforeEntries.getJSONObject(entryIndex).get(key) == afterEntries.getJSONObject(entryIndex).get(key))
                    }
                }
            }
            check(savedFacts.getJSONArray("unknownDescriptors").getJSONObject(0).getString("rawDescriptorHex") == rawUnknown)
            check(
                ProviderDataBridge.extractProgramKeyResult(stored.toByteArray(Charsets.UTF_8))?.eventId == program.eventId,
            )
        } finally {
            parser.close()
        }
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun eitDescriptorWithoutMatchingPmtTagRemainsCanonicalProviderData() {
        val parser = NativeAribSiParser()
        try {
            announcePfLayers(parser, flags = 4)
            check(parser.ingestSection(TsPid(PID_PMT), section(PMT_WITH_PROGRAM_AND_ES_CA_BODY)) == SiStatus.OK)
            check(parser.ingestSection(TsPid(PID_EIT), section(eitWithDescriptorFactsBody())) == SiStatus.OK)

            val event =
                parser
                    .publicationSnapshotReader()
                    .invoke()
                    .programs
                    .events
                    .single()
            val eitOnlyVideo =
                event.descriptors.components.video
                    .single { it.componentTag == 0x10 }
            check(eitOnlyVideo.esPid == null)
            check(eitOnlyVideo.streamType == null)
            check(eitOnlyVideo.codec == null)

            val program =
                EventModelMapper()
                    .toProgramRecords(
                        listOf(event),
                        profile = SiDiscoveryProfile.ISDB_T,
                    ).single()
                    .copy(
                        casFactsCanonicalJson =
                            com.maleicacid.tvinput.tis
                                .testCasFacts(),
                    )
            val providerData = JSONObject((ProviderDataBridge.buildProgramProviderData(program) as ProviderDataBridge.Success).json)
            val videoArray = providerData.getJSONObject("components").getJSONArray("video")
            val providerVideo =
                (0 until videoArray.length())
                    .map { videoArray.getJSONObject(it) }
                    .single { it.optInt("componentTag", -1) == 0x10 }
            check(providerVideo.isNull("esPid"))
            check(providerVideo.isNull("streamType"))
            check(providerVideo.isNull("codec"))
            check(providerVideo.getString("sourceDescriptor") == "component_descriptor")
        } finally {
            parser.close()
        }
    }

    @Test
    fun deferredPublicationReaderCannotReadReplacementParser() {
        AribSiEngine(ContextWrapper(null)).use { engine ->
            check(engine.ingestSection(TsPid(PID_PAT), section(PAT_BODY)).status == SiStatus.OK)
            val read = engine.publicationSnapshotReader()
            val key = ServiceKey(4, 0x11, SERVICE_ID)
            val before = engine.liveControlSnapshot(key)
            check(before.ingestSequence == read().ingestSequence)
            engine.setDiscoveryProfile(SiDiscoveryProfile.BS)
            check(runCatching { read() }.exceptionOrNull() is IllegalStateException)
            val satelliteRead = engine.publicationSnapshotReader()
            engine.setDiscoveryProfile(SiDiscoveryProfile.BS)
            check(satelliteRead().programs.discoveryProfile == SiDiscoveryProfile.BS)
            engine.setDiscoveryProfile(SiDiscoveryProfile.ISDB_T)
            // 元のprofileに戻っても旧readerを復帰させない。
            check(runCatching { read() }.exceptionOrNull() is IllegalStateException)
            check(runCatching { satelliteRead() }.exceptionOrNull() is IllegalStateException)
            val currentRead = engine.publicationSnapshotReader()
            engine.reset()
            val failure = runCatching { currentRead() }.exceptionOrNull()
            check(failure is NativeSiException && failure.reason == NativeSiFailureReason.INVALID_HANDLE)
            check(engine.liveControlSnapshot(key).services.isEmpty())
        }
    }

    @Test
    fun controlSnapshotWaitDoesNotBlockIngestOrBoundedReadsAndResetWaitsForOldParser() {
        AribSiEngine(ContextWrapper(null)).use { engine ->
            check(engine.ingestSection(TsPid(PID_PAT), section(PAT_BODY)).status == SiStatus.OK)
            val parser =
                AribSiEngine::class.java.getDeclaredField("nativeParser").let {
                    it.isAccessible = true
                    it.get(engine)
                }
            val key = ServiceKey(4, 0x11, SERVICE_ID)
            val full = FutureTask { engine.liveControlSnapshot(key) }
            val publisher = Thread(full).apply { isDaemon = true }
            val ingest =
                FutureTask {
                    val sdt = section(SDT_SCRAMBLED_SERVICE_BODY)
                    check(engine.ingestSection(TsPid(PID_SDT), sdt).status == SiStatus.OK)
                    val pmt = section(PMT_WITH_PROGRAM_AND_ES_CA_BODY)
                    check(engine.ingestSection(TsPid(PID_PMT), pmt).status == SiStatus.OK)
                    val registration = checkNotNull(engine.tryServiceRegistrationSnapshot())
                    check(engine.registrationForCompletePmt(TsPid(PID_PMT), SERVICE_ID, pmt) == registration)
                    check(engine.pmtPidsForSectionFilters() == setOf(TsPid(PID_PMT)))
                    val tdt = byteArrayOf(0x70, 0x70, 5, 0xea.toByte(), 0x60, 0x12, 0x34, 0x56)
                    check(engine.ingestSection(TsPid(0x14), tdt).status == SiStatus.OK)
                    check(engine.broadcastClockSnapshot() == AribBroadcastClockFact(0x70, 0xea60, 45_296_000L))
                }
            val ingestThread = Thread(ingest).apply { isDaemon = true }
            val reset = FutureTask { engine.reset() }
            val resetThread = Thread(reset).apply { isDaemon = true }
            synchronized(parser) {
                // 制御snapshotは既存の状態所有monitorを待つ。実JNIの入力・有限snapshotを同時に通す。
                publisher.start()
                awaitThreadState(publisher, Thread.State.BLOCKED)
                ingestThread.start()
                ingest.get(5, TimeUnit.SECONDS)
                check(!full.isDone)
                // 新parserへの置換は、旧parserの読み出しが終了するまで許可しない。
                resetThread.start()
                awaitThreadState(resetThread, Thread.State.WAITING)
                check(!reset.isDone)
            }
            val old = full.get(5, TimeUnit.SECONDS)
            reset.get(5, TimeUnit.SECONDS)
            check(old.services.single().pmtPid == TsPid(PID_PMT))
            check(
                engine
                    .publicationSnapshotReader()
                    .invoke()
                    .services
                    .isEmpty(),
            )
            check(engine.broadcastClockSnapshot() == null)
            val pmt = section(PMT_WITH_PROGRAM_AND_ES_CA_BODY)
            check(engine.registrationForCompletePmt(TsPid(PID_PMT), SERVICE_ID, pmt) == null)
        }
    }

    @Test
    fun completePmtRegistrationAndClockUseCurrentNativeFacts() {
        AribSiEngine(ContextWrapper(null)).use { engine ->
            val pid = TsPid(PID_PMT)
            val initial = section(PMT_WITH_PROGRAM_AND_ES_CA_BODY)
            check(engine.broadcastClockSnapshot() == null)
            check(engine.registrationForCompletePmt(pid, SERVICE_ID, initial) == null)
            check(engine.ingestSection(TsPid(PID_PAT), section(PAT_BODY)).status == SiStatus.OK)
            check(engine.ingestSection(TsPid(PID_SDT), section(SDT_SCRAMBLED_SERVICE_BODY)).status == SiStatus.OK)
            check(engine.ingestSection(pid, initial).status == SiStatus.OK)
            check(engine.registrationForCompletePmt(pid, SERVICE_ID, initial) == engine.serviceRegistrationSnapshot())
            val nextBody = PMT_WITH_PROGRAM_AND_ES_CA_BODY.copyOf().also { it[5] = 0xc3 }
            val replacement = section(nextBody)
            check(engine.ingestSection(pid, replacement).status == SiStatus.OK)
            check(engine.registrationForCompletePmt(pid, SERVICE_ID, initial) == null)
            val expected = engine.serviceRegistrationSnapshot()
            check(engine.registrationForCompletePmt(pid, SERVICE_ID, replacement) == expected)
            val tot = section(intArrayOf(0x73, 0x70, 0x0b, 0xea, 0x60, 0x12, 0x34, 0x56, 0xf0, 0x00))
            check(engine.ingestSection(TsPid(0x14), tot).status == SiStatus.OK)
            check(engine.broadcastClockSnapshot() == AribBroadcastClockFact(0x73, 0xea60, 45_296_000L))
            engine.close()
            check(runCatching { engine.broadcastClockSnapshot() }.exceptionOrNull() is IllegalStateException)
            val failure =
                runCatching { engine.registrationForCompletePmt(pid, SERVICE_ID, replacement) }.exceptionOrNull()
            check(failure is IllegalStateException)
        }
    }

    private fun awaitThreadState(
        thread: Thread,
        state: Thread.State,
    ) {
        val limit = System.nanoTime() + TimeUnit.SECONDS.toNanos(5)
        while (thread.state != state && System.nanoTime() < limit) {
            Thread.sleep(1L)
        }
        check(thread.state == state)
    }

    companion object {
        private const val SERVICE_ID = 0x0001
        private const val PID_PAT = 0x0000
        private const val PID_CAT = 0x0001
        private const val PID_SDT = 0x0011
        private const val PID_EIT = 0x0012
        private const val PID_PMT = 0x0100
        private const val VIDEO_PID = 0x0101
        private const val AUDIO_PID = 0x0102
        private const val ECM_PID_PROGRAM = 0x0123
        private const val ECM_PID_ES = 0x0124
        private const val EMM_PID = 0x0100

        private val PAT_BODY =
            intArrayOf(
                0x00,
                0xb0,
                0x0d,
                0x00,
                0x11,
                0xc1,
                0x00,
                0x00,
                0x00,
                0x01,
                0xe1,
                0x00,
            )

        private val SDT_SCRAMBLED_SERVICE_BODY =
            intArrayOf(
                0x42,
                0xf0,
                0x18,
                0x00,
                0x11,
                0xc1,
                0x00,
                0x00,
                0x00,
                0x22,
                0x00,
                0x00,
                0x01,
                0xfc,
                0xf0,
                0x07,
                0x48,
                0x05,
                0x01,
                0x00,
                0x02,
                'T'.code,
                '1'.code,
            )

        private val PMT_WITH_PROGRAM_AND_ES_CA_BODY =
            intArrayOf(
                0x02,
                0xb0,
                0x23,
                0x00,
                0x01,
                0xc1,
                0x00,
                0x00,
                0xe1,
                0x01,
                0xf0,
                0x06,
                0x09,
                0x04,
                0x00,
                0x05,
                0xe1,
                0x23,
                0x1b,
                0xe1,
                0x01,
                0xf0,
                0x06,
                0x09,
                0x04,
                0x00,
                0x05,
                0xe1,
                0x24,
                0x0f,
                0xe1,
                0x02,
                0xf0,
                0x00,
            )

        private val CAT_BODY =
            intArrayOf(
                0x01,
                0xb0,
                0x0f,
                0x00,
                0x01,
                0xc1,
                0x00,
                0x00,
                0x09,
                0x04,
                0x00,
                0x05,
                0xe1,
                0x00,
            )

        private fun pmtWithComponentTagsBody(): IntArray {
            val body =
                mutableListOf(
                    0x02,
                    0xb0,
                    0x00,
                    0x00,
                    0x01,
                    0xc1,
                    0x00,
                    0x00,
                    0xe1,
                    0x01,
                    0xf0,
                    0x00,
                    0x1b,
                    0xe1,
                    0x01,
                    0xf0,
                    0x03,
                    0x52,
                    0x01,
                    0x10,
                    0x0f,
                    0xe1,
                    0x02,
                    0xf0,
                    0x03,
                    0x52,
                    0x01,
                    0x20,
                )
            setSectionLength(body, 0xb0)
            return body.toIntArray()
        }

        private fun eitWithDescriptorFactsBody(): IntArray {
            val descriptors =
                mutableListOf(
                    0x50,
                    0x06,
                    0x01,
                    0xb3,
                    0x10,
                    'j'.code,
                    'p'.code,
                    'n'.code,
                    0xc4,
                    0x0c,
                    0x02,
                    0x02,
                    0x20,
                    0x0f,
                    0xff,
                    0xee,
                    'j'.code,
                    'p'.code,
                    'n'.code,
                    'e'.code,
                    'n'.code,
                    'g'.code,
                    0xd5,
                    0x08,
                    0x12,
                    0x34,
                    0x2b,
                    0xe1,
                    0x23,
                    0x00,
                    0x30,
                    0x0c,
                    0x4a,
                    0x09,
                    0x00,
                    0x11,
                    0x00,
                    0x22,
                    0x00,
                    0x01,
                    0x0d,
                    0xaa,
                    0xbb,
                )
            return eitWithDescriptors(descriptors)
        }

        private fun eitWithDescriptors(descriptors: List<Int>): IntArray {
            val descriptorLength = descriptors.size
            val body =
                mutableListOf(
                    0x4e,
                    0xf0,
                    0x00,
                    0x00,
                    0x01,
                    0xc1,
                    0x00,
                    0x00,
                    0x00,
                    0x11,
                    0x00,
                    0x22,
                    0x00,
                    0x4e,
                    0x12,
                    0x34,
                    0xee,
                    0x00,
                    0x12,
                    0x00,
                    0x00,
                    0x00,
                    0x30,
                    0x00,
                    0x80 or ((descriptorLength ushr 8) and 0x0f),
                    descriptorLength and 0xff,
                )
            body += descriptors
            setSectionLength(body, 0xf0)
            return body.toIntArray()
        }

        private fun setSectionLength(
            body: MutableList<Int>,
            highBits: Int,
        ) {
            val sectionLength = body.size - 3 + 4
            body[1] = highBits or ((sectionLength ushr 8) and 0x0f)
            body[2] = sectionLength and 0xff
        }

        private fun section(body: IntArray): ByteArray {
            val bytes = body.map { it.toByte() }.toMutableList()
            val crc = crc32Mpeg(bytes.map { it.toInt() and 0xff })
            bytes += ((crc ushr 24) and 0xff).toByte()
            bytes += ((crc ushr 16) and 0xff).toByte()
            bytes += ((crc ushr 8) and 0xff).toByte()
            bytes += (crc and 0xff).toByte()
            return bytes.toByteArray()
        }

        private fun crc32Mpeg(bytes: List<Int>): Long {
            var crc = 0xffffffffL
            for (b in bytes) {
                crc = crc xor ((b.toLong() and 0xffL) shl 24)
                repeat(8) {
                    crc =
                        if ((crc and 0x80000000L) != 0L) {
                            ((crc shl 1) xor 0x04c11db7L) and 0xffffffffL
                        } else {
                            (crc shl 1) and 0xffffffffL
                        }
                }
            }
            return crc and 0xffffffffL
        }
    }
}
