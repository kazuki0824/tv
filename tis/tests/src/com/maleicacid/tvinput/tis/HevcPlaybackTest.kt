// 規格ビット列、不正入力、寸法の期待値を本体の定数と独立した具体値で記述する。
@file:Suppress("MagicNumber")

package com.maleicacid.tvinput.tis

import android.media.MediaCodecInfo.CodecProfileLevel
import android.media.MediaFormat
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Test
import java.nio.ByteBuffer

// 同じHEVC構成契約の各シナリオを独立したテストとして保ち、関数数だけで集合を分割しない。
@Suppress("TooManyFunctions")
class HevcPlaybackTest {
    @Test fun configUsesCsdContentForValueEquality() {
        val profile = HevcConfigParser.ProfileTierLevel(0, false, 1, 123)
        val first = HevcConfigParser.Config(1920, 1080, byteArrayOf(1, 2, 3), profile)
        val sameContent = HevcConfigParser.Config(1920, 1080, byteArrayOf(1, 2, 3), profile)
        val differentContent = HevcConfigParser.Config(1920, 1080, byteArrayOf(1, 2, 4), profile)
        assertEquals(first, sameContent)
        assertEquals(first.hashCode(), sameContent.hashCode())
        check(first != differentContent)
        check(first != sameContent.copy(profileTierLevel = profile.copy(profileIdc = 2)))
    }

    private fun probe(bytes: ByteArray): HevcConfigParser.Config? =
        CodecHeaderProbe(CodecHeaderProbe.Kind.HEVC).findHevc(ByteBuffer.wrap(bytes))

    private fun format(parts: List<ByteArray>) =
        probe(parts.reduce { bytes, nal -> bytes + nal } + slice())
            ?.let(PlaybackPipeline.EsHeaderParser::hevcVideoFormat)

    @Test fun realHevcHeadersProduceDimensionsMimeAndCompleteCsd() {
        val parts = hevcHeaders()
        val format = requireNotNull(format(parts))
        assertEquals(MediaFormat.MIMETYPE_VIDEO_HEVC, format.getString(MediaFormat.KEY_MIME))
        assertEquals(1920, format.getInteger(MediaFormat.KEY_WIDTH))
        assertEquals(1080, format.getInteger(MediaFormat.KEY_HEIGHT))
        val csd = requireNotNull(format.getByteBuffer("csd-0"))
        val bytes = ByteArray(csd.remaining()).also { csd.get(it) }
        assertArrayEquals(parts.reduce { left, right -> left + right }, bytes)
        assertEquals(0x24, PlaybackPipeline.VideoCodecKind.fromStreamType(0x24)?.streamType)
    }

    @Test fun hevcProfileAndLevelReachMediaFormatWithoutMimeOnlyFallback() {
        val parts = hevcHeaders()
        val profiles = listOf(1 to CodecProfileLevel.HEVCProfileMain, 2 to CodecProfileLevel.HEVCProfileMain10)
        for ((id, profile) in profiles) {
            val format = requireNotNull(format(listOf(parts[0], sps(1920, 1080, profileIdc = id), parts[2])))
            assertEquals(profile, format.getInteger(MediaFormat.KEY_PROFILE))
            assertEquals(CodecProfileLevel.HEVCMainTierLevel41, format.getInteger(MediaFormat.KEY_LEVEL))
        }
        assertThrows(UnsupportedCodecFormat::class.java) {
            format(listOf(parts[0], sps(1920, 1080, profileIdc = 3), parts[2]))
        }
        assertThrows(UnsupportedCodecFormat::class.java) {
            format(listOf(parts[0], sps(1920, 1080, levelIdc = 153), parts[2]))
        }
    }

    @Test fun eachParameterSetIsRequired() {
        val parts = hevcHeaders()
        parts.indices.forEach { omitted -> assertNull(format(parts.filterIndexed { index, _ -> index != omitted })) }
    }

    @Test fun truncatedSpsCannotConfigureDecoder() {
        val parts = hevcHeaders()
        assertNull(format(listOf(parts[0], parts[2])))
        for (size in 4..20) {
            assertThrows(IllegalArgumentException::class.java) {
                format(listOf(parts[0], parts[1].copyOf(size), parts[2]))
            }
        }
    }

    @Test fun threeByteStartCodesAreAccepted() {
        val parts = hevcHeaders().map { it.copyOfRange(1, it.size) }
        val result = requireNotNull(format(parts))
        assertEquals(1920, result.getInteger(MediaFormat.KEY_WIDTH))
        assertEquals(1080, result.getInteger(MediaFormat.KEY_HEIGHT))
        val csd = requireNotNull(result.getByteBuffer("csd-0"))
        assertArrayEquals(
            hevcHeaders().reduce { left, right -> left + right },
            ByteArray(csd.remaining()).also { csd.get(it) },
        )
    }

    @Test fun invalidNalHeadersAreRejected() {
        val parts = hevcHeaders()
        val forbidden = parts[1].copyOf().apply { this[4] = (this[4].toInt() or 0x80).toByte() }
        val temporalZero = parts[1].copyOf().apply { this[5] = 0 }
        for (sps in listOf(forbidden, temporalZero)) {
            assertThrows(IllegalArgumentException::class.java) { format(listOf(parts[0], sps, parts[2])) }
        }
    }

    private fun ue(value: Int): String {
        val binary = (value + 1).toString(2)
        return "0".repeat(binary.length - 1) + binary
    }

    // 独立したSPS構文fieldを省略値付きで指定し、ビット列の対照条件を明示する。
    @Suppress("LongParameterList")
    private fun sps(
        width: Int,
        height: Int,
        chroma: Int = 1,
        cropRight: Int = 0,
        id: Int = 0,
        vpsId: Int = 0,
        profileIdc: Int = 1,
        levelIdc: Int = 123,
    ): ByteArray {
        val fields =
            vpsId.toString(2).padStart(4, '0') + "0001" + "000" +
                profileIdc.toString(2).padStart(5, '0') + "0".repeat(80) + levelIdc.toString(2).padStart(8, '0') +
                ue(id) + ue(chroma) + ue(width) + ue(height) +
                "1" + ue(0) + ue(cropRight) + ue(0) + ue(0) + "1"
        val rbsp = fields.padEnd((fields.length + 7) / 8 * 8, '0').chunked(8).map { it.toInt(2).toByte() }
        // Annex-Bでstart codeと誤認されないようemulation preventionを挿入する。
        val escaped = mutableListOf<Byte>()
        var zeros = 0
        for (byte in rbsp) {
            if (zeros == 2 && byte.toInt() and 0xff <= 3) {
                escaped += 3.toByte()
                zeros = 0
            }
            escaped += byte
            zeros = if (byte == 0.toByte()) zeros + 1 else 0
        }
        return byteArrayOf(0, 0, 0, 1, 0x42, 1) + escaped.toByteArray()
    }

    private fun vps(id: Int): ByteArray = byteArrayOf(0, 0, 0, 1, 0x40, 1, ((id shl 4) or 8).toByte())

    private fun pps(
        id: Int,
        spsId: Int,
        temporalIdPlus1: Int = 1,
    ): ByteArray {
        val bits = ue(id) + ue(spsId) + "1"
        return byteArrayOf(0, 0, 0, 1, 0x44, temporalIdPlus1.toByte()) +
            bits
                .padEnd((bits.length + 7) / 8 * 8, '0')
                .chunked(8)
                .map { it.toInt(2).toByte() }
                .toByteArray()
    }

    private fun slice(
        ppsId: Int = 0,
        type: Int = 19,
        layer: Int = 0,
        temporalIdPlus1: Int = 1,
        first: Boolean = true,
    ): ByteArray {
        val flags = (if (first) "1" else "0") + (if (type in 16..23) "0" else "")
        // 構成選択までのprefixだけ。slice本体の復号が成功したというfixtureではない。
        val payload =
            (flags + ue(ppsId))
                .padEnd(16, '1')
                .chunked(8)
                .map { it.toInt(2).toByte() }
                .toByteArray()
        return byteArrayOf(
            0,
            0,
            0,
            1,
            ((type shl 1) or (layer ushr 5)).toByte(),
            ((layer shl 3) or temporalIdPlus1).toByte(),
        ) + payload
    }

    @Test fun invalidDimensionsAndConformanceWindowAreRejected() {
        val parts = hevcHeaders()
        for (invalid in listOf(
            sps(0, 1080),
            sps(1920, 0),
            sps(1920, 1080, cropRight = 960),
            sps(1920, 1080, cropRight = Int.MAX_VALUE - 1),
        )) {
            assertThrows(IllegalArgumentException::class.java) { format(listOf(parts[0], invalid, parts[2])) }
        }
    }

    @Test fun reservedChromaAndSubLayersAreRejected() {
        val parts = hevcHeaders()
        assertThrows(IllegalArgumentException::class.java) {
            format(listOf(parts[0], sps(1920, 1080, chroma = 4), parts[2]))
        }
        val reservedLayers = parts[1].copyOf().apply { this[6] = 0x0f }
        assertThrows(IllegalArgumentException::class.java) { format(listOf(parts[0], reservedLayers, parts[2])) }
    }

    @Test fun conformanceCropUsesChromaSubsamplingUnits() {
        val parts = hevcHeaders()
        val cropped = format(listOf(parts[0], sps(1920, 1080, cropRight = 8), parts[2]))
        assertNotNull(cropped)
        assertEquals(1904, cropped?.getInteger(MediaFormat.KEY_WIDTH))
        assertEquals(1080, cropped?.getInteger(MediaFormat.KEY_HEIGHT))
    }

    @Test fun everyPartialParameterSetWaitsForItsDelimiter() {
        val stream = hevcHeaders().reduce { left, right -> left + right } + byteArrayOf(0, 0, 0, 1)
        for (size in 0 until stream.size) {
            assertNull("受信長=$size", probe(stream.copyOf(size)))
        }
        assertNull(probe(stream))
        assertNotNull(probe(stream + slice().drop(4).toByteArray()))
    }

    @Test fun malformedDelimitedSpsFailsBeforePpsArrives() {
        val parts = hevcHeaders()
        val stream = parts[0] + parts[1].copyOf(12) + byteArrayOf(0, 0, 0, 1)
        assertThrows(IllegalArgumentException::class.java) { probe(stream) }
    }

    @Test fun emptyParameterSetsAreRejected() {
        val parts = hevcHeaders()
        for (index in parts.indices) {
            val broken = parts.toMutableList().apply { this[index] = this[index].copyOf(6) }
            assertThrows(IllegalArgumentException::class.java) { format(broken) }
        }
    }

    @Test fun invalidEmulationPreventionIsRejected() {
        val parts = hevcHeaders()
        for (suffix in listOf(byteArrayOf(0, 0, 3), byteArrayOf(0, 0, 3, 4))) {
            assertThrows(IllegalArgumentException::class.java) { format(listOf(parts[0], parts[1] + suffix, parts[2])) }
        }
    }

    @Test fun mixedPrefixesAndTrailingZerosProduceCanonicalCsd() {
        val parts = hevcHeaders()
        val stream =
            parts[0] + byteArrayOf(0, 0) + parts[1].copyOfRange(1, parts[1].size) + parts[2] +
                byteArrayOf(0, 0, 0, 0, 0, 1)
        val config = requireNotNull(probe(stream + slice().drop(4).toByteArray()))
        assertArrayEquals(parts.reduce { left, right -> left + right }, config.csd)
    }

    @Test fun sliceSelectsReferencedParameterSetsInsteadOfLastReceivedTypes() {
        val first = listOf(vps(3), sps(1280, 720, id = 2, vpsId = 3), pps(7, 2))
        val second = listOf(vps(4), sps(1920, 1080, id = 5, vpsId = 4), pps(8, 5))
        val stream = (first + second).reduce { left, right -> left + right }
        for ((id, expected) in listOf(7 to first, 8 to second)) {
            val config = requireNotNull(probe(stream + slice(ppsId = id)))
            assertEquals(if (id == 7) 1280 else 1920, config.width)
            assertArrayEquals(expected.reduce { left, right -> left + right }, config.csd)
        }
        assertNull(probe(stream + slice(ppsId = 9)))
    }

    @Test fun parameterSetsCanArriveInAnyOrderBeforeTheirSlice() {
        val parts = hevcHeaders()
        for (order in listOf(
            listOf(0, 1, 2),
            listOf(0, 2, 1),
            listOf(1, 0, 2),
            listOf(1, 2, 0),
            listOf(2, 0, 1),
            listOf(2, 1, 0),
        )) {
            val config = requireNotNull(probe(order.map { parts[it] }.reduce { left, right -> left + right } + slice()))
            assertArrayEquals(parts.reduce { left, right -> left + right }, config.csd)
        }
    }

    @Test fun missingReferencesWaitWithoutBorrowingAnotherId() {
        val parts = hevcHeaders()
        val complete = parts.reduce { left, right -> left + right }
        assertNull(probe(complete + pps(7, 4) + slice(ppsId = 7)))
        assertNull(probe(complete + sps(1280, 720, id = 4, vpsId = 3) + pps(7, 4) + slice(ppsId = 7)))
        val scanner = CodecHeaderProbe(CodecHeaderProbe.Kind.HEVC)
        assertNull(scanner.findHevc(ByteBuffer.wrap(complete + pps(7, 4) + slice(ppsId = 7))))
        assertNull(scanner.findHevc(ByteBuffer.wrap(sps(1280, 720, id = 4) + byteArrayOf(0, 0, 1))))
        val config = requireNotNull(scanner.findHevc(ByteBuffer.wrap(slice(ppsId = 7).drop(4).toByteArray())))
        assertEquals(1280, config.width)
    }

    @Test fun enhancementLayerCannotReplaceBaseParameterSetsOrSelectConfig() {
        val parts = hevcHeaders()
        val enhancement = sps(1280, 720).apply { this[5] = 9 }
        val stream = parts.reduce { left, right -> left + right } + enhancement
        assertNull(probe(stream + slice(layer = 1)))
        val config = requireNotNull(probe(stream + slice(layer = 1) + slice()))
        assertEquals(1920, config.width)
        assertArrayEquals(parts.reduce { left, right -> left + right }, config.csd)
    }

    @Test fun zeroFirstHeaderByteAndSlicePrefixSurviveEveryEventBoundary() {
        val stream = hevcHeaders().reduce { left, right -> left + right } + slice(type = 0, first = false) + slice()
        for (split in 0..stream.size) {
            val scanner = CodecHeaderProbe(CodecHeaderProbe.Kind.HEVC)
            val first = scanner.findHevc(ByteBuffer.wrap(stream.copyOfRange(0, split)))
            val config = first ?: scanner.findHevc(ByteBuffer.wrap(stream.copyOfRange(split, stream.size)))
            assertEquals("入力境界=$split", 1920, requireNotNull(config).width)
        }
        val scanner = CodecHeaderProbe(CodecHeaderProbe.Kind.HEVC)
        for (index in 0 until stream.lastIndex) {
            assertNull(scanner.findHevc(ByteBuffer.wrap(byteArrayOf(stream[index]))))
        }
        assertNotNull(scanner.findHevc(ByteBuffer.wrap(byteArrayOf(stream.last()))))
    }

    @Test fun shortDelimitedSliceAndMaximumPpsIdAreAccepted() {
        val parts = hevcHeaders().reduce { left, right -> left + right }
        assertNull(probe(parts + byteArrayOf(0, 0, 1, 0, 1, 0xc0.toByte(), 0, 0, 1)))
        assertNotNull(probe(parts + byteArrayOf(0, 0, 1, 0x26, 1, 0xa0.toByte(), 0, 0, 1)))
        val config = requireNotNull(probe(parts + pps(63, 0) + slice(ppsId = 63)))
        assertEquals(1920, config.width)
    }

    @Test fun invalidIdsAndTruncatedSliceAreRejected() {
        val parts = hevcHeaders().reduce { left, right -> left + right }
        for (invalid in listOf(pps(64, 0), pps(0, 16), sps(1920, 1080, id = 16))) {
            assertThrows(IllegalArgumentException::class.java) { probe(parts + invalid + slice()) }
        }
        assertThrows(IllegalArgumentException::class.java) { probe(parts + slice(ppsId = 64)) }
        assertThrows(IllegalArgumentException::class.java) {
            probe(parts + byteArrayOf(0, 0, 1, 0x26, 1, 0, 0, 1))
        }
    }

    @Test fun allParameterSetTypesValidateEscapingBeforeTheirReferencesArrive() {
        for (part in hevcHeaders()) {
            for (suffix in listOf(byteArrayOf(0, 0, 3), byteArrayOf(0, 0, 3, 4), byteArrayOf(0, 0, 2))) {
                assertThrows(IllegalArgumentException::class.java) { probe(part + suffix + byteArrayOf(0, 0, 1)) }
            }
        }
    }

    @Test fun parameterSetTemporalIdIsCheckedAtTheCorrectBoundary() {
        val parts = hevcHeaders().reduce { left, right -> left + right }
        val highPps = pps(7, 0, temporalIdPlus1 = 2)
        assertNull(probe(parts + highPps + slice(ppsId = 7, type = 1, temporalIdPlus1 = 2)))
        assertThrows(IllegalArgumentException::class.java) { probe(parts + highPps + slice(ppsId = 7)) }
        for (type in 16..23) {
            assertThrows(IllegalArgumentException::class.java) {
                probe(parts + slice(type = type, temporalIdPlus1 = 2))
            }
        }
        for (type in 2..5) {
            assertThrows(IllegalArgumentException::class.java) { probe(parts + slice(type = type)) }
            assertNull(probe(parts + slice(type = type, temporalIdPlus1 = 2)))
        }
        assertNotNull(probe(parts + slice(type = 19)))
        assertNotNull(probe(parts + slice(type = 21)))
        for (part in hevcHeaders().take(2)) {
            val invalid = part.copyOf().apply { this[5] = 2 }
            assertThrows(IllegalArgumentException::class.java) { probe(invalid + byteArrayOf(0, 0, 1)) }
        }
    }

    @Test fun resetDropsParameterSetsAndPartialSlice() {
        val scanner = CodecHeaderProbe(CodecHeaderProbe.Kind.HEVC)
        val parts = hevcHeaders().reduce { left, right -> left + right }
        assertNull(scanner.findHevc(ByteBuffer.wrap(parts + slice().copyOf(6))))
        scanner.reset()
        assertNull(scanner.findHevc(ByteBuffer.wrap(slice())))
        assertEquals(1920, requireNotNull(scanner.findHevc(ByteBuffer.wrap(parts + slice()))).width)
    }

    @Test fun sameIdReplacementUsesTheLatestValidatedParameterSet() {
        val parts = hevcHeaders().reduce { left, right -> left + right }
        assertEquals(1280, requireNotNull(probe(parts + sps(1280, 720) + slice())).width)
        val malformed = hevcHeaders()[1].copyOf(12)
        assertThrows(IllegalArgumentException::class.java) {
            probe(parts + malformed + sps(1280, 720) + slice())
        }
    }

    @Test fun largeVclBodyIsSkippedAndConfigurationNalRemainsBounded() {
        val scanner = CodecHeaderProbe(CodecHeaderProbe.Kind.HEVC)
        assertNull(scanner.findHevc(ByteBuffer.wrap(slice() + ByteArray(1024 * 1024) { 0x55 })))
        val parts = hevcHeaders().reduce { left, right -> left + right }
        assertNotNull(scanner.findHevc(ByteBuffer.wrap(parts + slice())))
        val ignoredLayer = byteArrayOf(0, 0, 1, 0x42, 9) + ByteArray(32 * 1024) { 0x55 }
        assertNotNull(probe(ignoredLayer + parts + slice()))
        assertThrows(IllegalArgumentException::class.java) {
            probe(byteArrayOf(0, 0, 1, 0x40, 1) + ByteArray(16 * 1024) { 0x55 })
        }
    }
}

// ffmpeg color=1920x1080:rate=25 / libx265 / 1 frameの実VPS/SPS/PPS。
internal fun hevcHeaders(): List<ByteArray> {
    val path = "hevc_1080p_headers.hex"
    val hostRoot = System.getProperty("maleicacid.tis.testAssetsRoot")
    val text =
        if (hostRoot != null) {
            java.io.File(hostRoot, path).readText()
        } else {
            InstrumentationRegistry
                .getInstrumentation()
                .context.assets
                .open(path)
                .bufferedReader()
                .use { it.readText() }
        }
    return text
        .lineSequence()
        .filter { it.isNotBlank() }
        .map { line ->
            line.chunked(2).map { it.toInt(16).toByte() }.toByteArray()
        }.toList()
}
