package com.maleicacid.tvinput.tis

import com.maleicacid.tvinput.aribsi.AribEvent
import com.maleicacid.tvinput.aribsi.EventModelMapper
import com.maleicacid.tvinput.aribsi.ServiceSemanticFacts
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.db.ProgramRecord

/** decoderで観測したvideo metadataをProgramへ反映する純粋なmerge規則。 */
object ProgramVideoMetadataPolicy {
    // 独立した既存入力を明示し、引数数だけを理由に別の状態保持型を導入しない。
    @Suppress("LongParameterList")
    fun currentProgramsWithMetadata(
        events: List<AribEvent>,
        profile: Int,
        serviceKey: ServiceKey,
        nowMillis: Long,
        info: PlaybackPipeline.VideoFormatInfo,
        semanticFactsByServiceKey: Map<ServiceKey, ServiceSemanticFacts>,
    ): List<ProgramRecord> {
        val records =
            EventModelMapper().toProgramRecords(
                events.filter { event -> eventContainsTime(event, serviceKey, nowMillis) },
                profile = profile,
                semanticFactsByServiceKey = semanticFactsByServiceKey,
            )
        return merge(records, records.associate { key(it) to info })
    }

    fun key(record: ProgramRecord): String = key(record.serviceKey, record.eventId, record.stableIdentity)

    fun key(
        serviceKey: ServiceKey,
        eventId: Int,
        stableIdentity: String,
    ): String =
        listOf(
            serviceKey.originalNetworkId,
            serviceKey.transportStreamId,
            serviceKey.serviceId,
            eventId,
            stableIdentity,
        ).joinToString(":")

    fun merge(
        records: List<ProgramRecord>,
        latestByProgramKey: Map<String, PlaybackPipeline.VideoFormatInfo>,
    ): List<ProgramRecord> =
        records.map { record ->
            val info = latestByProgramKey[key(record)] ?: return@map record
            if (record.videoWidth != null || record.videoHeight != null || record.videoFormat != null) {
                record
            } else {
                record.copy(videoWidth = info.width, videoHeight = info.height, videoFormat = info.mime)
            }
        }

    fun eventContainsTime(
        event: AribEvent,
        serviceKey: ServiceKey,
        nowMillis: Long,
    ): Boolean {
        val end =
            runCatching { Math.addExact(event.startTimeMillis, event.durationMillis) }.getOrNull()
                ?: return false
        return event.serviceKey == serviceKey && nowMillis >= event.startTimeMillis && nowMillis < end
    }
}
