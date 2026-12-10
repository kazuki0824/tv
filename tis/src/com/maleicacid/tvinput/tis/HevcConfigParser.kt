package com.maleicacid.tvinput.tis

/** 起動時の寸法・能力照合情報・CSDを抽出する。画像の復号・全構文の適合判定は行わない。 */
internal class HevcConfigParser {
    data class ProfileTierLevel(
        val profileSpace: Int,
        val highTier: Boolean,
        val profileIdc: Int,
        val levelIdc: Int,
    )

    data class Config(
        val width: Int,
        val height: Int,
        val csd: ByteArray,
        val profileTierLevel: ProfileTierLevel,
    ) {
        override fun equals(other: Any?): Boolean =
            this === other ||
                (
                    other is Config && width == other.width && height == other.height &&
                        profileTierLevel == other.profileTierLevel && csd.contentEquals(other.csd)
                )

        override fun hashCode(): Int {
            var result = width
            result = 31 * result + height
            result = 31 * result + csd.contentHashCode()
            result = 31 * result + profileTierLevel.hashCode()
            return result
        }
    }

    private class Sps(
        val id: Int,
        val vpsId: Int,
        val nal: ByteArray,
        val width: Int,
        val height: Int,
        val profileTierLevel: ProfileTierLevel,
    )

    private class Pps(
        val spsId: Int,
        val temporalIdPlus1: Int,
        val nal: ByteArray,
    )

    private val videoParameterSets = arrayOfNulls<ByteArray>(MAX_PARAMETER_SET_ID + 1)
    private val sequenceParameterSets = arrayOfNulls<Sps>(MAX_PARAMETER_SET_ID + 1)
    private val pictureParameterSets = arrayOfNulls<Pps>(MAX_PPS_ID + 1)

    fun reset() {
        videoParameterSets.fill(null)
        sequenceParameterSets.fill(null)
        pictureParameterSets.fill(null)
    }

    /** 終端済み構成NAL、または有限slice先頭を受け取る。Annex-Bの境界はprobeだけが扱う。 */
    fun consume(nal: ByteArray): Config? {
        require(nal.size >= NAL_HEADER_BYTES) { "HEVC NAL headerが切断されています" }
        val first = nal[0].toInt() and BYTE_MASK
        val second = nal[1].toInt() and BYTE_MASK
        val layerId = ((first and 1) shl LAYER_ID_LOW_BITS) or (second ushr TEMPORAL_ID_BITS)
        // Annex Aの基本層の構成を抽出する。拡張層の同一IDで上書きしない。
        if (layerId != 0) return null
        require(first and FORBIDDEN_BIT == 0) { "HEVC forbidden_zero_bitが不正です" }
        val temporalIdPlus1 = second and TEMPORAL_ID_MASK
        require(temporalIdPlus1 != 0) { "HEVC temporal_id_plus1が0です" }
        val type = (first ushr 1) and NAL_TYPE_MASK
        validateVclTemporalId(type, temporalIdPlus1)
        return when (type) {
            VPS, SPS, PPS -> {
                if (type != PPS) require(temporalIdPlus1 == 1) { "HEVC VPS/SPSのTemporalIdが0ではありません" }
                val bits = CodecBitReader(rbsp(nal))
                when (type) {
                    VPS -> {
                        videoParameterSets[bits.readBits(VPS_ID_BITS)] = nal
                    }

                    SPS -> {
                        val sps = parseSps(nal, bits)
                        sequenceParameterSets[sps.id] = sps
                    }

                    PPS -> {
                        val id = bits.readUE()
                        val spsId = bits.readUE()
                        require(id <= MAX_PPS_ID && spsId <= MAX_PARAMETER_SET_ID) { "HEVC PPSの参照IDが範囲外です" }
                        pictureParameterSets[id] = Pps(spsId, temporalIdPlus1, nal)
                    }
                }
                null
            }

            in 0..LAST_NON_IRAP_SLICE, in FIRST_IRAP_SLICE..LAST_IRAP_SLICE -> {
                configForSlice(nal, type, temporalIdPlus1)
            }

            else -> {
                null
            }
        }
    }

    private fun validateVclTemporalId(
        type: Int,
        temporalIdPlus1: Int,
    ) {
        // H.265 V11 7.4.2.2。非ゼロlayerは呼出し前に除外済み。
        if (type in FIRST_IRAP_SLICE..LAST_IRAP_TYPE) {
            require(temporalIdPlus1 == 1) { "HEVC IRAPのTemporalIdが0ではありません" }
        }
        if (type in FIRST_TSA_SLICE..LAST_STSA_SLICE) {
            require(temporalIdPlus1 > 1) { "HEVC 基本層TSA/STSAのTemporalIdが0です" }
        }
    }

    // 未到着の参照を別IDのparameter setで補わない。
    @Suppress("ReturnCount")
    private fun configForSlice(
        nal: ByteArray,
        type: Int,
        temporalIdPlus1: Int,
    ): Config? {
        val bits = CodecBitReader(nal.copyOfRange(NAL_HEADER_BYTES, nal.size))
        val firstSlice = bits.readBit() == 1
        if (type in FIRST_IRAP_SLICE..LAST_IRAP_SLICE) bits.readBit() // no_output_of_prior_pics_flag
        val ppsId = bits.readUE()
        require(ppsId <= MAX_PPS_ID) { "HEVC sliceのPPS IDが範囲外です" }
        val pps = pictureParameterSets[ppsId] ?: return null
        require(pps.temporalIdPlus1 <= temporalIdPlus1) { "HEVC PPSのTemporalIdがsliceより大きいです" }
        // MediaCodecの開始契約はIDR/CRAの先頭slice。通常sliceの参照検証だけでは構成を確定しない。
        if (!firstSlice || type !in FIRST_IDR_SLICE..LAST_IRAP_SLICE) return null
        val sps = sequenceParameterSets[pps.spsId] ?: return null
        val vps = videoParameterSets[sps.vpsId] ?: return null
        val csd = ByteArray(vps.size + sps.nal.size + pps.nal.size + PARAMETER_SET_TYPE_COUNT * startCode.size)
        var offset = 0
        for (parameterSet in arrayOf(vps, sps.nal, pps.nal)) {
            startCode.copyInto(csd, offset)
            offset += startCode.size
            parameterSet.copyInto(csd, offset)
            offset += parameterSet.size
        }
        return Config(sps.width, sps.height, csd, sps.profileTierLevel)
    }

    private fun rbsp(nal: ByteArray): ByteArray {
        require(nal.size > NAL_HEADER_BYTES) { "HEVC parameter setが空です" }
        val out = ByteArray(nal.size - NAL_HEADER_BYTES)
        var length = 0
        var zeros = 0
        for (index in NAL_HEADER_BYTES until nal.size) {
            val byte = nal[index].toInt() and BYTE_MASK
            if (zeros >= 2 && byte == ESCAPE_BYTE) {
                require(index + 1 < nal.size && (nal[index + 1].toInt() and BYTE_MASK) <= ESCAPE_BYTE) {
                    "HEVC emulation_prevention_three_byteが不正です"
                }
                zeros = 0
            } else {
                require(zeros < 2 || byte > ESCAPE_BYTE) { "HEVC parameter setのemulation preventionが欠落しています" }
                out[length++] = byte.toByte()
                zeros = if (byte == 0) zeros + 1 else 0
            }
        }
        return if (length == out.size) out else out.copyOf(length)
    }

    private fun parseSps(
        nal: ByteArray,
        bits: CodecBitReader,
    ): Sps {
        val vpsId = bits.readBits(VPS_ID_BITS)
        val maxSubLayersMinus1 = bits.readBits(SUB_LAYER_COUNT_BITS)
        require(maxSubLayersMinus1 <= MAX_SUB_LAYERS_MINUS_ONE) { "HEVC sub-layer数が予約値です" }
        bits.readBit()
        val profileTierLevel = readHevcProfileTierLevel(bits, maxSubLayersMinus1)
        val id = bits.readUE()
        require(id <= MAX_PARAMETER_SET_ID) { "HEVC SPS IDが範囲外です" }
        val chromaFormatIdc = bits.readUE()
        require(chromaFormatIdc in 0..CHROMA_444) { "HEVC chroma_format_idcが予約値です" }
        val separateColourPlaneFlag = if (chromaFormatIdc == CHROMA_444) bits.readBit() else 0
        val width = bits.readUE()
        val height = bits.readUE()
        var left = 0
        var right = 0
        var top = 0
        var bottom = 0
        if (bits.readBit() == 1) {
            left = bits.readUE()
            right = bits.readUE()
            top = bits.readUE()
            bottom = bits.readUE()
        }
        val subWidthC =
            if (separateColourPlaneFlag == 1) {
                1
            } else if (chromaFormatIdc == 1 || chromaFormatIdc == 2) {
                2
            } else {
                1
            }
        val subHeightC =
            if (separateColourPlaneFlag == 1) {
                1
            } else if (chromaFormatIdc == 1) {
                2
            } else {
                1
            }
        val croppedWidth = width.toLong() - subWidthC * (left.toLong() + right)
        val croppedHeight = height.toLong() - subHeightC * (top.toLong() + bottom)
        require(croppedWidth in 1..Int.MAX_VALUE.toLong() && croppedHeight in 1..Int.MAX_VALUE.toLong()) {
            "HEVC寸法またはconformance windowが不正です"
        }
        return Sps(id, vpsId, nal, croppedWidth.toInt(), croppedHeight.toInt(), profileTierLevel)
    }

    private fun readHevcProfileTierLevel(
        bits: CodecBitReader,
        maxSubLayersMinus1: Int,
    ): ProfileTierLevel {
        val profileSpace = bits.readBits(PROFILE_SPACE_BITS)
        val highTier = bits.readBit() == 1
        val profileIdc = bits.readBits(PROFILE_ID_BITS)
        bits.skipBits(GENERAL_PROFILE_REMAINING_BITS)
        val levelIdc = bits.readBits(LEVEL_BITS)
        val profilePresent = BooleanArray(maxSubLayersMinus1)
        val levelPresent = BooleanArray(maxSubLayersMinus1)
        repeat(maxSubLayersMinus1) { index ->
            profilePresent[index] = bits.readBit() == 1
            levelPresent[index] = bits.readBit() == 1
        }
        if (maxSubLayersMinus1 > 0) repeat(SUB_LAYER_FLAG_SLOTS - maxSubLayersMinus1) { bits.skipBits(2) }
        repeat(maxSubLayersMinus1) { index ->
            if (profilePresent[index]) bits.skipBits(SUB_LAYER_PROFILE_BITS)
            if (levelPresent[index]) bits.skipBits(LEVEL_BITS)
        }
        return ProfileTierLevel(profileSpace, highTier, profileIdc, levelIdc)
    }

    private companion object {
        const val VPS = 32
        const val SPS = 33
        const val PPS = 34
        const val NAL_HEADER_BYTES = 2
        const val NAL_TYPE_MASK = 0x3f
        const val FORBIDDEN_BIT = 0x80
        const val TEMPORAL_ID_MASK = 0x07
        const val TEMPORAL_ID_BITS = 3
        const val LAYER_ID_LOW_BITS = 5
        const val PARAMETER_SET_TYPE_COUNT = 3
        const val ESCAPE_BYTE = 3
        const val BYTE_MASK = 0xff
        const val VPS_ID_BITS = 4
        const val SUB_LAYER_COUNT_BITS = 3
        const val MAX_SUB_LAYERS_MINUS_ONE = 6
        const val MAX_PARAMETER_SET_ID = 15
        const val MAX_PPS_ID = 63
        const val FIRST_TSA_SLICE = 2
        const val LAST_STSA_SLICE = 5
        const val LAST_NON_IRAP_SLICE = 9
        const val FIRST_IRAP_SLICE = 16
        const val FIRST_IDR_SLICE = 19
        const val LAST_IRAP_SLICE = 21
        const val LAST_IRAP_TYPE = 23
        const val CHROMA_444 = 3
        const val PROFILE_SPACE_BITS = 2
        const val PROFILE_ID_BITS = 5
        const val GENERAL_PROFILE_REMAINING_BITS = 80
        const val SUB_LAYER_FLAG_SLOTS = 8
        const val SUB_LAYER_PROFILE_BITS = 88
        const val LEVEL_BITS = 8
        val startCode = byteArrayOf(0, 0, 0, 1)
    }
}
