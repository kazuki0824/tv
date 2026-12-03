package com.maleicacid.tvinput.tis

import java.io.ByteArrayOutputStream
import java.nio.ByteBuffer

/**
 * MediaFormatの構成に必要なヘッダだけを保存する。ESやaccess unitの組立て・queue境界は扱わない。
 * AVC/HEVCはconfig NAL、HEVCは参照ID用のslice先頭、他codecは固定長headerまたはADTS frameを対象とする。
 * 規格ヘッダの固定長・ビットマスクを対応する構文と直接照合する。
 */
@Suppress("MagicNumber")
internal class CodecHeaderProbe(
    private val kind: Kind,
) {
    enum class Kind { MPEG2_VIDEO, AVC, HEVC, AAC_ADTS, MPEG_AUDIO }

    sealed interface Candidate {
        class Header(
            val bytes: ByteArray,
        ) : Candidate

        class Hevc(
            val config: HevcConfigParser.Config,
            val startsInput: Boolean,
        ) : Candidate
    }

    private val recent = ByteArray(if (kind == Kind.MPEG2_VIDEO) 8 else 4)
    private var recentCount = 0
    private var zeroRun = 0
    private var nextNalHeader = false
    private var nal: ByteArrayOutputStream? = null
    private var hevcSlice = false
    private var hevcLayerIdHigh = false
    private var hevcInputStartsAtBoundary = false
    private var hevcNalStartsInInput = false
    private var hevcSawVclInInput = false
    private var hevcFirstVclInInput = false
    private val hevc = if (kind == Kind.HEVC) HevcConfigParser() else null
    private var sps: ByteArray? = null
    private var pps: ByteArray? = null
    private val adts = ByteArrayOutputStream()
    private var adtsFrameLength = 0

    val partialAdtsBytes: Int get() = adts.size()

    fun adtsPrefixSnapshot(): ByteArray = adts.toByteArray()

    /** 受信済みのADTSだけを続け、次の同期語は探索しない。 */
    fun finishAdtsPrefix(input: ByteBuffer): ByteArray? {
        var frame: ByteArray? = null
        while (input.hasRemaining() && partialAdtsBytes != 0) {
            frame = scanAdts(input.get().toInt() and 0xff, resync = false)
        }
        return frame
    }

    fun reset() {
        recentCount = 0
        zeroRun = 0
        nextNalHeader = false
        nal = null
        hevcSlice = false
        hevcLayerIdHigh = false
        resetHevcInputBoundary()
        hevc?.reset()
        sps = null
        pps = null
        adts.reset()
        adtsFrameLength = 0
    }

    /** acceptがtrueを返した時点で探索を終了する。入力本体のコピーは行わない。 */
    fun find(
        input: ByteBuffer,
        accept: (Candidate) -> Boolean,
    ): Boolean {
        resetHevcInputBoundary()
        val start = input.position()
        var leadingZeros = true
        while (input.hasRemaining()) {
            val offset = input.position() - start
            val byte = input.get().toInt() and 0xff
            if (kind == Kind.HEVC && leadingZeros && byte != 0) {
                hevcInputStartsAtBoundary = byte == 1 && offset >= 2
                leadingZeros = false
            }
            val candidate = scanCandidate(byte, offset)
            if (candidate != null && accept(candidate)) return true
        }
        return false
    }

    private fun scanCandidate(
        byte: Int,
        offset: Int,
    ): Candidate? =
        when (kind) {
            Kind.MPEG2_VIDEO, Kind.MPEG_AUDIO -> {
                scanFixedHeader(byte)?.let { Candidate.Header(it) }
            }

            Kind.AVC -> {
                scanNal(byte, offset)?.let { Candidate.Header(it) }
            }

            Kind.HEVC -> {
                val nal = scanNal(byte, offset)
                val config = nal?.let { hevc?.consume(it) }
                config?.let { Candidate.Hevc(it, hevcFirstVclInInput) }
            }

            Kind.AAC_ADTS -> {
                scanAdts(byte)?.let { Candidate.Header(it) }
            }
        }

    private fun resetHevcInputBoundary() {
        hevcInputStartsAtBoundary = false
        hevcNalStartsInInput = false
        hevcSawVclInInput = false
        hevcFirstVclInInput = false
    }

    private fun scanFixedHeader(byte: Int): ByteArray? {
        if (recentCount == recent.size) {
            recent.copyInto(recent, 0, 1)
        } else {
            recentCount++
        }
        recent[recentCount - 1] = byte.toByte()
        if (recentCount != recent.size) return null
        return when (kind) {
            Kind.MPEG2_VIDEO -> {
                val leadingZeros = recent[0] == 0.toByte() && recent[1] == 0.toByte()
                if (leadingZeros &&
                    recent[2] == 1.toByte() && recent[3] == 0xb3.toByte()
                ) {
                    recent.copyOf()
                } else {
                    null
                }
            }

            Kind.MPEG_AUDIO -> {
                if (recent[0] == 0xff.toByte() && recent[1].toInt() and 0xe0 == 0xe0) {
                    recent.copyOf()
                } else {
                    null
                }
            }

            else -> {
                null
            }
        }
    }

    // 不完全ヘッダの各境界から、その場で未取得を返す。
    @Suppress("ReturnCount")
    private fun scanNal(
        byte: Int,
        offset: Int,
    ): ByteArray? {
        if (byte == 0) {
            // start codeを跨いだ時だけ必要なzero-run。NAL末尾のtrailing zeroは構成に不要。
            zeroRun = (zeroRun + 1).coerceAtMost(3)
            return null
        }
        if (byte == 1 && zeroRun >= 2) {
            if (kind == Kind.HEVC) require(!nextNalHeader) { "HEVC NAL headerが空です" }
            val completed = completeNal()
            zeroRun = 0
            nextNalHeader = true
            hevcNalStartsInInput = offset >= 2
            return completed
        }
        var completed: ByteArray? = null
        repeat(zeroRun) { completed = appendNal(0) ?: completed }
        zeroRun = 0
        return appendNal(byte) ?: completed
    }

    private fun beginNal(byte: Int) {
        nextNalHeader = false
        val type = if (kind == Kind.AVC) byte and 0x1f else (byte ushr 1) and 0x3f
        hevcSlice = kind == Kind.HEVC && type <= 31
        if (hevcSlice) {
            hevcFirstVclInInput = hevcInputStartsAtBoundary && hevcNalStartsInInput && !hevcSawVclInInput
            hevcSawVclInInput = true
        }
        hevcLayerIdHigh = byte and 1 != 0
        val required = if (kind == Kind.AVC) type == 7 || type == 8 else type in 32..34 || hevcSlice
        nal = if (required) ByteArrayOutputStream() else null
        if (kind == Kind.AVC) nal?.write(byteArrayOf(0, 0, 0, 1))
    }

    private fun appendNal(byte: Int): ByteArray? {
        if (nextNalHeader) beginNal(byte)
        val active = nal ?: return null
        require(active.size() < MAX_CONFIGURATION_NAL_BYTES) { "codec構成NALが上限を超えました" }
        active.write(byte)
        val enhancementLayer = hevcLayerIdHigh || byte and 0xf8 != 0
        return when {
            kind == Kind.HEVC && active.size() == 2 && enhancementLayer -> {
                // 基本層の構成に使わない拡張層は、構成NALの保存予算も消費しない。
                nal = null
                null
            }

            hevcSlice && active.size() == HEVC_SLICE_PREFIX_BYTES -> {
                nal = null
                active.toByteArray()
            }

            else -> {
                null
            }
        }
    }

    // 不完全ヘッダの各境界から、その場で未取得を返す。
    @Suppress("ReturnCount", "CyclomaticComplexMethod")
    private fun completeNal(): ByteArray? {
        val completed = nal?.toByteArray()
        nal = null
        if (kind == Kind.HEVC) return completed
        if (completed == null || completed.size < 5) return null
        val type = completed[4].toInt() and 0x1f
        when (type) {
            7 -> sps = completed
            8 -> pps = completed
        }
        val spsBytes = sps ?: return null
        val ppsBytes = pps ?: return null
        return spsBytes + ppsBytes + byteArrayOf(0, 0, 0, 1)
    }

    // 不完全ヘッダの各境界から、その場で未取得を返す。
    @Suppress("ReturnCount", "CyclomaticComplexMethod")
    private fun scanAdts(
        byte: Int,
        resync: Boolean = true,
    ): ByteArray? {
        val size = adts.size()
        if (size == 0) {
            if (byte == 0xff) adts.write(byte)
            return null
        }
        val invalidSync = size == 1 && byte and 0xf6 != 0xf0
        val invalidFrequency = size == 2 && (byte ushr 2 and 0x0f) >= 13
        if (invalidSync || invalidFrequency) {
            adts.reset()
            if (resync && byte == 0xff) adts.write(byte)
            return null
        }
        adts.write(byte)
        if (adts.size() < 7) return null
        if (adtsFrameLength == 0) {
            val header = adts.toByteArray()
            val length =
                ((header[3].toInt() and 0x03) shl 11) or
                    ((header[4].toInt() and 0xff) shl 3) or
                    ((header[5].toInt() and 0xe0) ushr 5)
            val rawBlocks = header[6].toInt() and 0x03
            val headerSize = if (header[1].toInt() and 1 != 0) 7 else 9 + 2 * rawBlocks
            // raw_data_blockに最低1byte必要。無効ヘッダの末尾は次の同期語と重なり得る。
            if (length !in (headerSize + 1)..MAX_ADTS_FRAME_BYTES) {
                adts.reset()
                if (resync) {
                    if (header[5] == 0xff.toByte() && header[6].toInt() and 0xf6 == 0xf0) {
                        adts.write(header, 5, 2)
                    } else if (byte == 0xff) {
                        adts.write(byte)
                    }
                }
                return null
            }
            adtsFrameLength = length
        }
        if (adts.size() < adtsFrameLength) return null
        val frame = adts.toByteArray()
        adts.reset()
        adtsFrameLength = 0
        return frame
    }

    private companion object {
        // Access-unit再構成用予算ではない。構成NAL一つだけの安全上限。
        const val MAX_CONFIGURATION_NAL_BYTES = 16 * 1024

        // NAL header 2byte + first_slice/IRAP flagとPPS ID（最大15bit）。AUは保存しない。
        const val HEVC_SLICE_PREFIX_BYTES = 4

        // ADTSフレーム長は13bit。
        const val MAX_ADTS_FRAME_BYTES = (1 shl 13) - 1
    }
}
