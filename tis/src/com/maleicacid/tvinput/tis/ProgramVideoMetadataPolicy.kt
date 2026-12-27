package com.maleicacid.tvinput.tis

import com.maleicacid.tvinput.aribsi.AribEvent
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.db.ProgramRecord

/** decoderで観測したvideo metadataをProgramへ反映する純粋なmerge規則。 */
object ProgramVideoMetadataPolicy {
    // stableIdentityはProviderの正本として維持し、実測時の放送回だけを追加照合する。
    data class Observation(
        val startTimeMillis: Long,
        val format: PlaybackPipeline.VideoFormatInfo,
    )

    fun merge(
        records: List<ProgramRecord>,
        latestByProgramKey: Map<String, Observation>,
    ): List<ProgramRecord> =
        records.map { record ->
            val observation = latestByProgramKey[record.stableIdentity] ?: return@map record
            if (observation.startTimeMillis != record.startTimeMillis) return@map record
            val info = observation.format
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
