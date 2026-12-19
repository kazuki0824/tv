package com.maleicacid.tvinput.tis

import android.media.MediaFormat
import android.media.tv.TvTrackInfo
import com.maleicacid.tvinput.aribsi.AribComponentEntry
import com.maleicacid.tvinput.aribsi.AribElementaryStream
import com.maleicacid.tvinput.aribsi.SiParseStatus
import com.maleicacid.tvinput.common.StreamSelector
import com.maleicacid.tvinput.common.StreamSelectorType

internal fun AribElementaryStream.sameCaptionSource(other: AribElementaryStream?): Boolean =
    other != null && elementaryPid == other.elementaryPid && streamType == other.streamType &&
        componentTag == other.componentTag && dataComponentId == other.dataComponentId &&
        captionTiming == other.captionTiming &&
        TunerSelectionPolicy.captionKind(this) == TunerSelectionPolicy.captionKind(other)

// 同じ状態・境界を扱う操作群を一つの所有者に保つ。

/** stream/track選択の純粋policy。Android Tuner資源は[TunerController]が所有する。 */
@Suppress("TooManyFunctions")
object TunerSelectionPolicy {
    // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
    @Suppress("MagicNumber")
    private val videoStreamTypes = setOf(0x02, 0x1b, 0x24)

    // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
    @Suppress("MagicNumber")
    private val audioStreamTypes = setOf(0x03, 0x04, 0x0f)

    fun isSupportedVideoStreamType(streamType: Int): Boolean = streamType in videoStreamTypes

    fun isSupportedAudioStreamType(streamType: Int): Boolean = streamType in audioStreamTypes

    fun isSupportedAudioStream(stream: AribElementaryStream): Boolean =
        isSupportedAudioStreamType(stream.streamType) && stream.codecFacts.resolved &&
            stream.codec != "MPEG-4-ALS" && stream.codec != "MPEG-4-Audio" && stream.codec != "HE-AAC-v2"

    // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MagicNumber", "MaxLineLength")
    fun isSupportedVideoStream(stream: AribElementaryStream): Boolean =
        isSupportedVideoStreamType(stream.streamType) && stream.codecFacts.resolved &&
            (stream.streamType != 0x1b || stream.codecFacts.avc?.let { CodecFormatPolicy.avcProfileLevel(it) != null } != false)

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    fun selectVideo(
        streams: List<AribElementaryStream>,
        componentGroupTags: Set<Int>? = null,
    ): AribElementaryStream? = selectDefault(streams.filter(::isSupportedVideoStream), DEFAULT_VIDEO_COMPONENT_TAG, componentGroupTags)

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    fun selectAudio(
        streams: List<AribElementaryStream>,
        componentGroupTags: Set<Int>? = null,
    ): AribElementaryStream? = selectDefault(streams.filter(::isSupportedAudioStream), DEFAULT_AUDIO_COMPONENT_TAG, componentGroupTags)

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    fun selectCaption(
        streams: List<AribElementaryStream>,
        componentGroupTags: Set<Int>? = null,
    ): AribElementaryStream? = selectDefault(streams.filter(::isCaptionStream), DEFAULT_CAPTION_COMPONENT_TAG, componentGroupTags)

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    fun selectSuperimpose(
        streams: List<AribElementaryStream>,
        componentGroupTags: Set<Int>? = null,
    ): AribElementaryStream? = selectDefault(streams.filter(::isSuperimposeStream), DEFAULT_SUPERIMPOSE_COMPONENT_TAG, componentGroupTags)

    fun hasSupportedVideo(streams: List<AribElementaryStream>): Boolean = streams.any(::isSupportedVideoStream)

    fun trackIdForVideo(stream: AribElementaryStream): String = "video:${stream.elementaryPid}"

    fun trackIdForAudio(stream: AribElementaryStream): String =
        stream.componentTag?.let { "audio:${stream.elementaryPid}:$it" } ?: "audio:${stream.elementaryPid}"

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    fun trackIdForSubtitle(
        stream: AribElementaryStream,
        languageId: Int = 1,
    ): String = "${subtitleSourceId(stream)}:lang$languageId"

    fun subtitleSourceId(stream: AribElementaryStream): String =
        stream.componentTag?.let { "subtitle:${stream.elementaryPid}:$it" } ?: "subtitle:${stream.elementaryPid}"

    fun trackIdForSuperimpose(stream: AribElementaryStream): String =
        stream.componentTag?.let { "superimpose:${stream.elementaryPid}:$it" } ?: "superimpose:${stream.elementaryPid}"

    fun isSuperimposeStream(stream: AribElementaryStream): Boolean = stream.isSuperimpose

    fun isCaptionStream(stream: AribElementaryStream): Boolean = !stream.isSuperimpose && stream.isCaption

    // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
    @Suppress("MagicNumber")
    fun captionKind(stream: AribElementaryStream): String =
        when {
            stream.isSuperimpose -> "superimpose"
            stream.dataComponentId == 0x0012 -> "one-seg-caption"
            else -> "caption"
        }

    fun isCs110SelectorAllowed(
        satelliteBand: String?,
        selector: StreamSelector,
    ): Boolean = satelliteBand != "110CS" || selector.type == StreamSelectorType.NONE

    private fun selectDefault(
        candidates: List<AribElementaryStream>,
        defaultComponentTag: Int,
        componentGroupTags: Set<Int>?,
    ): AribElementaryStream? {
        val grouped =
            componentGroupTags
                ?.takeIf { it.isNotEmpty() }
                ?.let { tags -> candidates.filter { stream -> stream.componentTag?.let(tags::contains) == true } }
                ?.takeIf { it.isNotEmpty() }
        if (grouped != null) {
            return grouped.minWithOrNull(componentTagOrder)
        }
        return candidates.firstOrNull { it.componentTag == defaultComponentTag }
            ?: candidates.minWithOrNull(componentTagOrder)
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    fun orderedAudioStreams(
        streams: List<AribElementaryStream>,
        componentGroupTags: Set<Int>? = null,
    ): List<AribElementaryStream> = orderedWithDefault(streams.filter(::isSupportedAudioStream), selectAudio(streams, componentGroupTags))

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    fun orderedCaptionStreams(
        streams: List<AribElementaryStream>,
        componentGroupTags: Set<Int>? = null,
    ): List<AribElementaryStream> = orderedWithDefault(streams.filter(::isCaptionStream), selectCaption(streams, componentGroupTags))

    private fun orderedWithDefault(
        candidates: List<AribElementaryStream>,
        selected: AribElementaryStream?,
    ): List<AribElementaryStream> =
        buildList {
            selected?.let(::add)
            candidates.filterNot { it == selected }.sortedWith(componentTagOrder).forEach(::add)
        }

    private val componentTagOrder =
        compareBy<AribElementaryStream> { it.componentTag ?: Int.MAX_VALUE }
            .thenBy { it.elementaryPid.value }

    /**
     * 現在の音声出力で主副を選択できると [selectable] が判定した音声ESを、TIF向けの主・副・主副の論理トラックに展開する。
     * 各論理トラックは、同じ物理音声ESの異なるAudioTrack出力モードに対応する。
     */
    fun withDualMonoPresentations(
        tracks: List<TunerController.TisTrack>,
        selectable: (TunerController.TisTrack) -> Boolean,
    ): List<TunerController.TisTrack> =
        tracks.flatMap { track ->
            if (track.type != TvTrackInfo.TYPE_AUDIO || !selectable(track)) {
                return@flatMap listOf(track)
            }
            listOf(
                track.copy(
                    id = "${track.id}:main",
                    audioPresentation = PlaybackPipeline.DualMonoPresentation.MAIN,
                ),
                track.copy(
                    id = "${track.id}:sub",
                    audioPresentation = PlaybackPipeline.DualMonoPresentation.SUB,
                ),
                track.copy(
                    id = "${track.id}:main_sub",
                    audioPresentation = PlaybackPipeline.DualMonoPresentation.MAIN_SUB,
                ),
            )
        }

    fun physicalAudioTrackId(track: TunerController.TisTrack): String =
        if (track.audioPresentation == null) track.id else track.id.substringBeforeLast(':')

    fun isSelectableTrack(
        type: Int,
        trackId: String?,
        tracks: List<TunerController.TisTrack>,
    ): Boolean =
        when (type) {
            TvTrackInfo.TYPE_AUDIO,
            TvTrackInfo.TYPE_SUBTITLE,
            -> trackId != null && tracks.any { it.type == type && it.id == trackId }

            TvTrackInfo.TYPE_VIDEO -> trackId != null && tracks.firstOrNull { it.type == type }?.id == trackId

            else -> false
        }

    private const val DEFAULT_VIDEO_COMPONENT_TAG = 0x00
    private const val DEFAULT_AUDIO_COMPONENT_TAG = 0x10
    private const val DEFAULT_CAPTION_COMPONENT_TAG = 0x30
    private const val DEFAULT_SUPERIMPOSE_COMPONENT_TAG = 0x38
}

/**
 * ARIB audio_component_descriptorのfactをAndroid live-track metadataへ投影する。
 * codecの正本はPMT stream_typeとし、有効かつTvTrackInfoへ直接表現できるfactだけを使う。
 * reservedまたは曖昧な値は未設定のままにする。
 */
object AudioTrackMetadataPolicy {
    data class Projection(
        val language: String?,
        val encoding: String?,
        val channelCount: Int?,
        val sampleRateHz: Int?,
        val description: String?,
        val audioDescription: Boolean,
        val hardOfHearing: Boolean,
    )

    fun project(
        pmtStreamType: Int,
        fallbackLanguage: String?,
        component: AribComponentEntry?,
        presentation: PlaybackPipeline.DualMonoPresentation? = null,
    ): Projection {
        val valid = component?.takeIf { it.parseStatus == SiParseStatus.OK }
        val language =
            if (presentation == PlaybackPipeline.DualMonoPresentation.SUB) {
                valid?.secondLanguage?.takeIf { it.isNotBlank() }
            } else {
                valid?.language?.takeIf { it.isNotBlank() } ?: fallbackLanguage
            }
        val label =
            when (presentation) {
                PlaybackPipeline.DualMonoPresentation.MAIN -> "主音声"
                PlaybackPipeline.DualMonoPresentation.SUB -> "副音声"
                PlaybackPipeline.DualMonoPresentation.MAIN_SUB -> "主音声＋副音声"
                null -> null
            }
        val text = valid?.text?.takeIf { it.isNotBlank() }
        return Projection(
            language = language,
            encoding = encodingForPmtStreamType(pmtStreamType),
            channelCount = valid?.channelCount,
            sampleRateHz = valid?.sampleRateHz,
            description = if (label == null) text else listOfNotNull(text, label).joinToString(" / "),
            audioDescription = valid?.audioDescription == true,
            hardOfHearing = valid?.hardOfHearing == true,
        )
    }

    // PMT stream_typeからAndroid MIMEへの写像だけをTISが所有する。
    @Suppress("MagicNumber")
    fun encodingForPmtStreamType(streamType: Int): String? =
        when (streamType) {
            0x03, 0x04 -> MediaFormat.MIMETYPE_AUDIO_MPEG
            0x0f -> MediaFormat.MIMETYPE_AUDIO_AAC
            else -> null
        }
}

/** EIT component_descriptorのうちTvTrackInfo videoへ直接表現できるfactだけを投影する。 */
object VideoTrackMetadataPolicy {
    data class Projection(
        val description: String?,
        val width: Int?,
        val height: Int?,
    )

    fun project(
        component: AribComponentEntry?,
        exact: PlaybackPipeline.VideoFormatInfo? = null,
    ): Projection {
        val valid = component?.takeIf { it.parseStatus == SiParseStatus.OK }
        val geometry = exact?.takeIf { it.width > 0 && it.height > 0 }
        return Projection(
            description = valid?.text?.takeIf { it.isNotBlank() },
            width = geometry?.width,
            height = geometry?.height,
        )
    }
}
