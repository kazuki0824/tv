package com.maleicacid.tvinput.aribsi

import com.maleicacid.tvinput.common.FrequencyHz
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.common.StreamSelector
import com.maleicacid.tvinput.db.ChannelRecord
import com.maleicacid.tvinput.db.ProgramRecord
import org.json.JSONArray
import org.json.JSONObject

// 同じ状態・境界を扱う操作群を一つの所有者に保つ。
@Suppress("TooManyFunctions")
object ProviderDataBridge {
    sealed interface ProviderDataResult

    data class Success(
        val bytes: ByteArray,
        val schemaVersion: Int,
        val truncated: Boolean,
        val diagnosticsDroppedCount: Int,
        val descriptionMerge: ProgramDescription.Merge? = null,
    ) : ProviderDataResult {
        val json: String get() = bytes.toString(Charsets.UTF_8)

        override fun equals(other: Any?): Boolean {
            if (this === other) return true
            if (other !is Success) return false
            return bytes.contentEquals(other.bytes) &&
                schemaVersion == other.schemaVersion &&
                truncated == other.truncated &&
                diagnosticsDroppedCount == other.diagnosticsDroppedCount && descriptionMerge == other.descriptionMerge
        }

        override fun hashCode(): Int {
            var result = bytes.contentHashCode()
            result = 31 * result + schemaVersion
            result = 31 * result + truncated.hashCode()
            result = 31 * result + diagnosticsDroppedCount
            return 31 * result + descriptionMerge.hashCode()
        }
    }

    data class Failure(
        val errorCode: String,
        val errorMessage: String,
        val schemaVersion: Int = 1,
    ) : ProviderDataResult

    data class ProgramKeyResult(
        val serviceKey: ServiceKey,
        val eventId: Int,
        val key: String,
        val tableId: Int = -1,
    )

    data class ChannelTune(
        val deliverySystem: String,
        val frequencyHz: FrequencyHz,
        val streamSelector: StreamSelector,
        val physicalChannel: Int?,
        val satelliteBand: String?,
        val remoteControlKeyId: Int?,
    )

    data class ChannelProviderDataResult(
        val canonicalBytes: ByteArray,
        val schemaVersion: Int,
        val serviceKey: ServiceKey,
        val tune: ChannelTune,
        val requiresCas: Boolean,
    ) {
        override fun equals(other: Any?): Boolean {
            if (this === other) return true
            if (other !is ChannelProviderDataResult) return false
            return canonicalBytes.contentEquals(other.canonicalBytes) &&
                schemaVersion == other.schemaVersion &&
                serviceKey == other.serviceKey &&
                tune == other.tune &&
                requiresCas == other.requiresCas
        }

        override fun hashCode(): Int {
            var result = canonicalBytes.contentHashCode()
            result = 31 * result + schemaVersion
            result = 31 * result + serviceKey.hashCode()
            result = 31 * result + tune.hashCode()
            result = 31 * result + requiresCas.hashCode()
            return result
        }
    }

    private const val CHANNEL_SCHEMA_VERSION = 1
    private const val PROGRAM_SCHEMA_VERSION = 2

    private val native by lazy { NativeAribSiParser() }

    fun buildChannelProviderData(channel: ChannelRecord): ProviderDataResult {
        val request =
            runCatching { channelRequest(channel) }.getOrElse { error ->
                return Failure("CHANNEL_REQUEST_INVALID", error.message ?: "Invalid channel request")
            }
        return parseResult(native.buildChannelProviderData(request), CHANNEL_SCHEMA_VERSION)
    }

    private fun channelRequest(channel: ChannelRecord): String {
        require(channel.streamSelector.type != com.maleicacid.tvinput.common.StreamSelectorType.RELATIVE) {
            "RELATIVE stream selectorはTvProvider永続identityとして保存できません"
        }
        if (channel.streamSelector.type == com.maleicacid.tvinput.common.StreamSelectorType.TSID) {
            require(channel.streamSelector.value == channel.serviceKey.transportStreamId) {
                "保存TSID selectorはbroadcast service identityのTSIDと一致する必要があります"
            }
        }
        val selector = channel.streamSelector
        val request =
            JSONObject()
                .put("schema", "maleicacid.tv.channelRequest")
                .put("schemaVersion", 1)
                .put(
                    "serviceKey",
                    JSONObject()
                        .put("originalNetworkId", channel.serviceKey.originalNetworkId)
                        .put("transportStreamId", channel.serviceKey.transportStreamId)
                        .put("serviceId", channel.serviceKey.serviceId),
                ).put(
                    "tune",
                    JSONObject()
                        .put("deliverySystem", channel.deliverySystem)
                        .put("frequencyHz", channel.frequencyHz.value)
                        .put("streamId", selector.value ?: JSONObject.NULL)
                        .put("streamIdType", selector.type.name)
                        .put("physicalChannel", channel.physicalChannel ?: JSONObject.NULL)
                        .put("satelliteBand", channel.satelliteBand ?: JSONObject.NULL)
                        .put("remoteControlKeyId", channel.remoteControlKeyId ?: JSONObject.NULL),
                ).put(
                    "cas",
                    JSONObject()
                        .put("requiresCas", channel.requiresCas),
                ).put("casFactsCanonicalJson", channel.casFactsCanonicalJson ?: JSONObject.NULL)
                .put("diagnostics", JSONObject())
        return request.toString()
    }

    fun buildProgramKey(program: ProgramRecord): String = buildProgramKey(program.serviceKey, program.eventId)

    fun buildProgramKey(
        serviceKey: ServiceKey,
        eventId: Int,
    ): String =
        native.buildProgramKey(
            serviceKey.originalNetworkId,
            serviceKey.transportStreamId,
            serviceKey.serviceId,
            eventId,
        )

    fun buildProgramProviderData(
        program: ProgramRecord,
        existing: ByteArray? = null,
        updateOnlyExtended: Boolean = false,
        retainMissingShortEvents: Boolean = false,
    ): ProviderDataResult {
        val request =
            runCatching {
                runCatching { Math.addExact(program.startTimeMillis, program.durationMillis) }
                    .getOrElse { error -> throw IllegalArgumentException("program timing overflow", error) }
                programRequest(program, updateOnlyExtended, retainMissingShortEvents)
            }.getOrElse { error ->
                return Failure(
                    "PROGRAM_REQUEST_INVALID",
                    error.message ?: "Invalid program request",
                    PROGRAM_SCHEMA_VERSION,
                )
            }
        return parseResult(native.buildProgramProviderData(request, existing), PROGRAM_SCHEMA_VERSION)
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    private fun programRequest(
        program: ProgramRecord,
        updateOnlyExtended: Boolean,
        retainMissingShortEvents: Boolean,
    ): String {
        val descriptors = program.descriptors
        val hasCandidates = program.observedScheduleDetails.isNotEmpty()
        val request =
            JSONObject()
                .put("schema", "maleicacid.tv.programRequest")
                .put("schemaVersion", 1)
                .put(
                    "programKey",
                    JSONObject()
                        .put("kind", "arib-event-v1")
                        .put("originalNetworkId", program.serviceKey.originalNetworkId)
                        .put("transportStreamId", program.serviceKey.transportStreamId)
                        .put("serviceId", program.serviceKey.serviceId)
                        .put("eventId", program.eventId),
                ).put(
                    "timing",
                    JSONObject()
                        .put("startUtcMillis", program.startTimeMillis)
                        .put("durationMillis", program.durationMillis),
                ).put(
                    "cas",
                    JSONObject()
                        .put("requiresCas", program.requiresCas)
                        .put("source", "SI_SEMANTICS"),
                ).put("casFactsCanonicalJson", program.casFactsCanonicalJson ?: JSONObject.NULL)
                .put("extendedItems", if (hasCandidates) JSONArray() else toExtendedItemsArray(descriptors.extendedItems))
                .put("genres", genresJson(program))
                .put("eventGroups", toEventGroupsArray(descriptors.eventGroups))
                .put("linkage", toLinkageArray(descriptors.linkage))
                .put("freeCaMode", toFreeCaModeObject(descriptors))
                .put("series", toSeriesObject(descriptors))
                .put("seriesCandidatesCanonicalJson", descriptors.seriesCandidatesCanonicalJson ?: JSONObject.NULL)
                .put("shortEvents", toShortEventsArray(descriptors.shortEvents))
                .put("extendedTexts", if (hasCandidates) JSONArray() else toExtendedTextsArray(descriptors.extendedTexts))
                .put("observedScheduleDetails", observedScheduleDetails(program))
                .put(
                    "diagnostics",
                    JSONObject()
                        .put("descriptorDiagnosticsCanonicalJson", descriptors.descriptorDiagnosticsCanonicalJson)
                        .put("descriptorFactsCanonicalJson", descriptors.descriptorFactsCanonicalJson ?: JSONObject.NULL)
                        .put("publishDiagnostics", JSONArray())
                        .put("parserDiagnostics", JSONArray()),
                ).put("ratings", ratingsJson(program))
                .put("components", toComponentsObject(descriptors.components))
                .put(
                    "source",
                    JSONObject()
                        .put("pid", program.source.pid.value)
                        .put("tableId", program.source.tableId)
                        .put("version", program.source.version)
                        .put("sectionNumber", program.source.sectionNumber)
                        .put("lastSectionNumber", program.source.lastSectionNumber),
                ).put("malformedCaDescriptorCount", program.malformedCaDescriptorCount.coerceAtLeast(0))
                .put("updateOnlyExtended", updateOnlyExtended)
                .put("retainMissingShortEvents", retainMissingShortEvents)
        return request.toString()
    }

    private fun observedScheduleDetails(program: ProgramRecord): JSONArray =
        JSONArray(
            program.observedScheduleDetails.map { (source, observation) ->
                JSONObject()
                    .put("pid", source.pid.value)
                    .put("tableId", source.tableId)
                    .put("sectionNumber", source.sectionNumber)
                    .put("complete", observation.complete)
                    .put(
                        "descriptors",
                        JSONObject()
                            .put("extendedTexts", toExtendedTextsArray(observation.extendedTexts))
                            .put("extendedItems", toExtendedItemsArray(observation.extendedItems)),
                    ).put("incompleteLanguages", JSONArray(observation.incompleteLanguages))
                    .put("languageCoverageIncomplete", observation.languageCoverageIncomplete)
                    .put("tableComplete", observation.tableComplete)
            },
        )

    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("ReturnCount")
    fun extractProgramKeyResult(providerData: ByteArray?): ProgramKeyResult? {
        val raw = native.extractProgramKeyResult(providerData ?: ByteArray(0)).takeIf { it.isNotBlank() } ?: return null
        val obj = JSONObject(raw)
        val onid = obj.optInt("originalNetworkId", -1)
        val tsid = obj.optInt("transportStreamId", -1)
        val sid = obj.optInt("serviceId", -1)
        val eventId = obj.optInt("eventId", -1)
        val key = obj.optString("key")
        val invalidProgramKey =
            onid < 0 || tsid < 0 || sid < 0 || eventId < 0 || key.isBlank()
        if (invalidProgramKey) return null
        return ProgramKeyResult(ServiceKey(onid, tsid, sid), eventId, key, obj.optInt("tableId", -1))
    }

    fun extractProgramKey(providerData: ByteArray?): String? = extractProgramKeyResult(providerData)?.key

    // 同じ入力に対する分岐・項目写像を保持し、処理分割による状態の受け渡しを増やさない。
    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("CyclomaticComplexMethod", "MaxLineLength", "ReturnCount")
    fun decodeChannelProviderData(providerData: ByteArray?): ChannelProviderDataResult? {
        val raw = native.decodeChannelProviderData(providerData ?: ByteArray(0))
        val root =
            runCatching {
                JSONObject(raw)
            }.getOrNull() ?: return null
        val canonical = root.optString("canonical").takeIf { it.isNotBlank() } ?: return null
        val schemaVersion = root.optInt("schemaVersion", -1).takeIf { it == 1 } ?: return null
        val serviceKey = root.optJSONObject("serviceKey") ?: return null
        val tune = root.optJSONObject("tune") ?: return null
        val cas = root.optJSONObject("cas") ?: return null
        val onid = serviceKey.optInt("originalNetworkId", -1)
        val tsid = serviceKey.optInt("transportStreamId", -1)
        val sid = serviceKey.optInt("serviceId", -1)
        val deliverySystem = tune.optString("deliverySystem").takeIf { it.isNotBlank() } ?: return null
        val frequencyHz = FrequencyHz.fromOrNull(tune.optLong("frequencyHz", -1L))
        if (onid < 0 || tsid < 0 || sid < 0) return null
        if (frequencyHz == null) return null
        return ChannelProviderDataResult(
            canonicalBytes = canonical.toByteArray(Charsets.UTF_8),
            schemaVersion = schemaVersion,
            serviceKey = ServiceKey(onid, tsid, sid),
            tune =
                ChannelTune(
                    deliverySystem = deliverySystem,
                    frequencyHz = frequencyHz,
                    streamSelector =
                        runCatching {
                            StreamSelector.fromStored(
                                tune.optString("streamIdType"),
                                if (tune.isNull("streamId")) null else tune.optInt("streamId").toString(),
                            )
                        }.getOrElse { return null },
                    physicalChannel = if (tune.isNull("physicalChannel")) null else tune.optInt("physicalChannel"),
                    satelliteBand = if (tune.isNull("satelliteBand")) null else tune.optString("satelliteBand"),
                    remoteControlKeyId = if (tune.isNull("remoteControlKeyId")) null else tune.optInt("remoteControlKeyId"),
                ),
            requiresCas = cas.optBoolean("requiresCas", false),
        )
    }

    private fun ratingsJson(program: ProgramRecord): JSONArray {
        val arr = JSONArray()
        program.descriptors.parentalRatings.forEach { rating ->
            arr.put(
                JSONObject()
                    .put("countryCode", rating.countryCode)
                    .put("rawRatingByte", rating.rawRatingByte)
                    .put("parseStatus", rating.parseStatus),
            )
        }
        return arr
    }

    private fun genresJson(program: ProgramRecord): JSONArray =
        JSONArray().apply {
            program.descriptors.contentGenres.forEach { genre ->
                put(
                    JSONObject()
                        .put("level1", genre.level1)
                        .put("level2", genre.level2)
                        .put("userNibble", genre.userNibble)
                        .put("aribName", genre.aribName)
                        .put("parseStatus", genre.parseStatus),
                )
            }
        }

    private fun toFreeCaModeObject(descriptors: com.maleicacid.tvinput.db.ProgramDescriptors): Any =
        descriptors.freeCaMode?.let { mode ->
            JSONObject()
                .put("raw", mode.raw ?: JSONObject.NULL)
                .put("scrambled", mode.scrambled ?: JSONObject.NULL)
                .put("parseStatus", mode.parseStatus)
        } ?: JSONObject.NULL

    private fun toSeriesObject(descriptors: com.maleicacid.tvinput.db.ProgramDescriptors): Any =
        descriptors.series?.let { series ->
            JSONObject()
                .put("seriesId", series.seriesId ?: JSONObject.NULL)
                .put("repeatLabel", series.repeatLabel)
                .put("programPattern", series.programPattern)
                .put("expireDateValid", series.expireDateValid)
                .put("expireDate", series.expireDate ?: JSONObject.NULL)
                .put("episodeNumber", series.episodeNumber ?: JSONObject.NULL)
                .put("lastEpisodeNumber", series.lastEpisodeNumber ?: JSONObject.NULL)
                .put("name", series.name ?: JSONObject.NULL)
                .put("parseStatus", series.parseStatus.wireValue)
        } ?: JSONObject.NULL

    // 同じ入力に対する分岐・項目写像を保持し、処理分割による状態の受け渡しを増やさない。
    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("CyclomaticComplexMethod", "MaxLineLength", "ReturnCount")
    internal fun parseResult(
        raw: String,
        expectedVersion: Int,
    ): ProviderDataResult {
        val invalid = Failure("PROVIDER_DATA_RESULT_INVALID", "provider-data JNI result envelope is invalid", expectedVersion)
        val obj = runCatching { JSONObject(raw) }.getOrNull() ?: return invalid
        val fields = setOf("success", "bytes", "schemaVersion", "truncated", "diagnosticsDroppedCount", "errorCode", "errorMessage")
        val merge =
            if (obj.has("descriptionMerge")) {
                runCatching { parseDescriptionMerge(obj.getJSONObject("descriptionMerge")) }.getOrNull() ?: return invalid
            } else {
                null
            }
        if (obj.keys().asSequence().toSet() - "descriptionMerge" != fields) return invalid
        val success = obj.opt("success") as? Boolean ?: return invalid
        val json = obj.opt("bytes") as? String ?: return invalid
        val version = obj.opt("schemaVersion") as? Int ?: return invalid
        val truncated = obj.opt("truncated") as? Boolean ?: return invalid
        val dropped = obj.opt("diagnosticsDroppedCount") as? Int ?: return invalid
        val code = obj.opt("errorCode") as? String ?: return invalid
        val message = obj.opt("errorMessage") as? String ?: return invalid
        if (version != expectedVersion || dropped < 0) return invalid
        return if (success) {
            val invalidSuccessEnvelope =
                json.isBlank() || json == "{}" || code.isNotEmpty() || message.isNotEmpty()
            if (invalidSuccessEnvelope) {
                invalid
            } else {
                Success(json.toByteArray(Charsets.UTF_8), version, truncated, dropped, merge)
            }
        } else {
            val invalidFailureEnvelope =
                merge != null || json.isNotEmpty() || truncated || dropped != 0 || code.isBlank() || message.isBlank()
            if (invalidFailureEnvelope) {
                invalid
            } else {
                Failure(code, message, version)
            }
        }
    }

    private fun parseDescriptionMerge(obj: JSONObject): ProgramDescription.Merge {
        val texts = obj.getJSONArray("extendedTexts")
        val items = obj.getJSONArray("extendedItems")
        val current =
            ProgramDescription(
                shortLanguage = obj.opt("shortLanguage") as? String,
                extendedTexts =
                    List(texts.length()) { index ->
                        val text = texts.getJSONObject(index)
                        text.getString("languageCode") to text.getString("text")
                    },
                extendedItems =
                    List(items.length()) { index ->
                        val item = items.getJSONObject(index)
                        AribExtendedItem(
                            item.getString("languageCode"),
                            item.getString("description"),
                            item.getString("text"),
                        )
                    },
                supplements = parseDescriptionSupplements(obj.getJSONObject("supplements")),
            )
        return ProgramDescription.Merge(current, obj.getBoolean("retainExistingDescription"))
    }

    private fun parseDescriptionSupplements(obj: JSONObject): ProgramDescription.Supplements {
        fun texts(name: String): List<String> {
            val values = obj.getJSONArray(name)
            return List(values.length(), values::getString)
        }
        return ProgramDescription.Supplements(
            videoTexts = texts("videoTexts"),
            audioTexts = texts("audioTexts"),
            genreNames = texts("genreNames"),
            scrambled = obj.opt("scrambled") as? Boolean,
        )
    }

    private fun toShortEventsArray(items: List<AribShortEventText>): JSONArray =
        JSONArray().apply {
            items.forEach { item ->
                put(
                    JSONObject()
                        .put("languageCode", item.languageCode)
                        .put("title", item.title)
                        .put("text", item.text)
                        .put("parseStatus", item.parseStatus),
                )
            }
        }

    private fun toExtendedTextsArray(items: List<AribExtendedEventText>): JSONArray =
        JSONArray().apply {
            items.forEach { item ->
                put(
                    JSONObject()
                        .put("languageCode", item.languageCode)
                        .put("text", item.text)
                        .put("parseStatus", item.parseStatus),
                )
            }
        }

    private fun toExtendedItemsArray(items: List<AribExtendedItem>): JSONArray =
        JSONArray().apply {
            items.forEach { item ->
                put(
                    JSONObject()
                        .put("languageCode", item.languageCode)
                        .put("description", item.itemDescription)
                        .put("text", item.itemText)
                        .put("parseStatus", "OK"),
                )
            }
        }

    private fun toEventGroupsArray(groups: List<AribEventGroup>): JSONArray =
        JSONArray().apply {
            groups.forEach { group ->
                put(
                    JSONObject()
                        .put("groupType", group.groupType)
                        .put(
                            "events",
                            JSONArray().apply {
                                group.events.forEach { event ->
                                    put(
                                        JSONObject()
                                            .put("serviceId", event.serviceId)
                                            .put("eventId", event.eventId),
                                    )
                                }
                            },
                        ).put(
                            "otherNetworkEvents",
                            JSONArray().apply {
                                group.otherNetworkEvents.forEach { event ->
                                    put(
                                        JSONObject()
                                            .put("originalNetworkId", event.originalNetworkId)
                                            .put("transportStreamId", event.transportStreamId)
                                            .put("serviceId", event.serviceId)
                                            .put("eventId", event.eventId),
                                    )
                                }
                            },
                        ).put("privateDataHex", group.privateDataHex)
                        .put("parseStatus", group.parseStatus),
                )
            }
        }

    private fun toLinkageArray(items: List<AribLinkage>): JSONArray =
        JSONArray().apply {
            items.forEach { item ->
                put(
                    JSONObject()
                        .put("linkageType", item.linkageType)
                        .put("originalNetworkId", item.originalNetworkId)
                        .put("transportStreamId", item.transportStreamId)
                        .put("serviceId", item.serviceId)
                        .put("privateDataPrefixHex", item.privateDataPrefixHex)
                        .put("parseStatus", item.parseStatus),
                )
            }
        }

    fun toComponentsObject(components: AribComponents): JSONObject =
        JSONObject()
            .put("video", videoComponentsJson(components.video))
            .put("audio", audioComponentsJson(components.audio))
            .put("subtitle", subtitleComponentsJson(components.subtitle))
            .put("data", dataComponentsJson(components.data))

    // 同じ入力に対する分岐・項目写像を保持し、処理分割による状態の受け渡しを増やさない。
    @Suppress("CyclomaticComplexMethod")
    private fun videoComponentsJson(entries: List<AribComponentEntry>): JSONArray =
        JSONArray().apply {
            entries.forEach { entry ->
                val obj =
                    JSONObject()
                        .put("esPid", entry.esPid?.value ?: JSONObject.NULL)
                        .put("streamType", entry.streamType ?: JSONObject.NULL)
                        .put("streamContent", entry.streamContent ?: JSONObject.NULL)
                        .put("componentTag", entry.componentTag ?: JSONObject.NULL)
                        .put("componentType", entry.componentType ?: JSONObject.NULL)
                        .put("codec", entry.codec?.takeIf { it.isNotBlank() } ?: JSONObject.NULL)
                        .put("language", entry.language?.takeIf { it.isNotBlank() } ?: JSONObject.NULL)
                        .put("text", entry.text?.takeIf { it.isNotBlank() } ?: JSONObject.NULL)
                        .put("parseStatus", entry.parseStatus.wireValue)
                entry.resolution?.let { obj.put("resolution", it) }
                entry.scan?.let { obj.put("scan", it) }
                entry.aspect?.let { obj.put("aspect", it) }
                entry.profileLevel?.let { obj.put("profileLevel", it) }
                entry.sourceDescriptor?.let { obj.put("sourceDescriptor", it) }
                put(obj)
            }
        }

    // 同じ入力に対する分岐・項目写像を保持し、処理分割による状態の受け渡しを増やさない。
    @Suppress("CyclomaticComplexMethod")
    private fun audioComponentsJson(entries: List<AribComponentEntry>): JSONArray =
        JSONArray().apply {
            entries.forEach { entry ->
                val obj =
                    JSONObject()
                        .put("esPid", entry.esPid?.value ?: JSONObject.NULL)
                        .put("streamType", entry.streamType ?: JSONObject.NULL)
                        .put("streamContent", entry.streamContent ?: JSONObject.NULL)
                        .put("componentTag", entry.componentTag ?: JSONObject.NULL)
                        .put("componentType", entry.componentType ?: JSONObject.NULL)
                        .put("codec", entry.codec?.takeIf { it.isNotBlank() } ?: JSONObject.NULL)
                        .put("language", entry.language?.takeIf { it.isNotBlank() } ?: JSONObject.NULL)
                        .put("secondLanguage", entry.secondLanguage?.takeIf { it.isNotBlank() } ?: JSONObject.NULL)
                        .put("simulcastGroupTag", entry.simulcastGroupTag ?: JSONObject.NULL)
                        .put("samplingRate", entry.samplingRate ?: JSONObject.NULL)
                        .put("text", entry.text?.takeIf { it.isNotBlank() } ?: JSONObject.NULL)
                        .put("main", entry.main ?: JSONObject.NULL)
                        .put("multiLingual", entry.multiLingual ?: JSONObject.NULL)
                        .put("qualityIndicator", entry.qualityIndicator ?: JSONObject.NULL)
                        .put("parseStatus", entry.parseStatus.wireValue)
                entry.channelConfiguration?.let { obj.put("channelConfiguration", it) }
                entry.samplingInfo?.let { obj.put("samplingInfo", it) }
                entry.sourceDescriptor?.let { obj.put("sourceDescriptor", it) }
                put(obj)
            }
        }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    private fun subtitleComponentsJson(entries: List<AribComponentEntry>): JSONArray =
        JSONArray().apply {
            entries.forEach { entry ->
                put(
                    JSONObject()
                        .put("esPid", entry.esPid?.value ?: JSONObject.NULL)
                        .put("componentTag", entry.componentTag ?: JSONObject.NULL)
                        .put("dataComponentId", entry.dataComponentId ?: JSONObject.NULL)
                        .put("captionDmf", entry.captionDmf ?: JSONObject.NULL)
                        .put("captionTiming", entry.captionTiming ?: JSONObject.NULL)
                        .put("automaticPresentationOnReception", entry.automaticPresentationOnReception ?: JSONObject.NULL)
                        .put("language", entry.language?.takeIf { it.isNotBlank() } ?: JSONObject.NULL)
                        .put(
                            "captionServiceKind",
                            requireNotNull(entry.captionServiceKind?.takeIf { it.isNotBlank() }) {
                                "subtitle captionServiceKind is required"
                            },
                        ).put("parseStatus", entry.parseStatus.wireValue),
                )
            }
        }

    private fun dataComponentsJson(entries: List<AribComponentEntry>): JSONArray =
        JSONArray().apply {
            entries.forEach { entry ->
                put(
                    JSONObject()
                        .put("esPid", entry.esPid?.value ?: JSONObject.NULL)
                        .put("componentTag", entry.componentTag ?: JSONObject.NULL)
                        .put("dataComponentId", entry.dataComponentId ?: JSONObject.NULL)
                        .put("componentType", entry.componentType ?: JSONObject.NULL)
                        .put("parseStatus", entry.parseStatus.wireValue),
                )
            }
        }
}
