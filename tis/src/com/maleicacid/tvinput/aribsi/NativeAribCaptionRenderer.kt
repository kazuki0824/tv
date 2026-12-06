package com.maleicacid.tvinput.aribsi

import android.os.SystemClock
import com.maleicacid.tvinput.common.CaptionTimestamp
import java.nio.ByteBuffer
import java.nio.ByteOrder

// 同じ状態・境界を扱う操作群を一つの所有者に保つ。

/** libaribcaption decoder/rendererを一つの字幕generationに閉じ込めるJNI境界。 */
@Suppress("TooManyFunctions")
class NativeAribCaptionRenderer(
    dataComponentId: Int,
    private val superimpose: Boolean,
    languageId: Int = 1,
    factParser: NativeAribCaptionFactParser? = null,
) : AutoCloseable {
    init {
        System.loadLibrary("maleicacid_arib_caption_jni")
    }

    private var handle: Long =
        nativeCreateRenderer(
            dataComponentId,
            superimpose,
            languageId,
            factParser?.handle ?: 0L,
            SystemClock.elapsedRealtime(),
        )

    sealed interface DecodeResult {
        data class Rendered(
            val frame: RenderedCaptionFrame,
        ) : DecodeResult

        data object NoPtsRejected : DecodeResult

        data object NoOutput : DecodeResult
    }

    data class RenderedCaptionFrame(
        val ptsMillis: Long?,
        val durationMillis: Long?,
        val images: List<RenderedCaptionImage>,
    )

    data class RenderedCaptionImage(
        val dstX: Int,
        val dstY: Int,
        val width: Int,
        val height: Int,
        val stride: Int,
        val rgba8888: ByteArray,
    ) {
        override fun equals(other: Any?): Boolean {
            if (this === other) return true
            if (other !is RenderedCaptionImage) return false
            return dstX == other.dstX &&
                dstY == other.dstY &&
                width == other.width &&
                height == other.height &&
                stride == other.stride &&
                rgba8888.contentEquals(other.rgba8888)
        }

        override fun hashCode(): Int {
            var result = dstX
            result = 31 * result + dstY
            result = 31 * result + width
            result = 31 * result + height
            result = 31 * result + stride
            result = 31 * result + rgba8888.contentHashCode()
            return result
        }
    }

    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("ReturnCount")
    fun setViewport(
        width: Int,
        height: Int,
    ): Boolean {
        val current = handle.takeIf { it != 0L } ?: return false
        return width > 0 && height > 0 && nativeSetViewport(current, width, height)
    }

    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("ReturnCount")
    fun decodePes(
        pesData: ByteArray,
        timestamp: CaptionTimestamp,
    ): DecodeResult {
        val pts =
            when (timestamp) {
                is CaptionTimestamp.Pts -> timestamp.ptsMillis.value
                CaptionTimestamp.NoPts -> if (superimpose) NO_PTS_SENTINEL else return DecodeResult.NoPtsRejected
            }
        val current = handle.takeIf { it != 0L } ?: return DecodeResult.NoOutput
        if (pesData.isEmpty()) return DecodeResult.NoOutput
        val packet =
            nativeDecodeAndRender(current, pesData, pts)
                ?: return DecodeResult.NoOutput
        val frame = decodeFramePacket(packet) ?: return DecodeResult.NoOutput
        return DecodeResult.Rendered(frame)
    }

    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("ReturnCount")
    fun renderAt(mediaTimeMillis: Long): RenderedCaptionFrame? {
        val current = handle.takeIf { it != 0L } ?: return null
        if (mediaTimeMillis < 0L) return null
        val packet = nativeRenderAt(current, mediaTimeMillis) ?: return null
        return decodeFramePacket(packet)
    }

    fun flush() {
        handle.takeIf { it != 0L }?.let(::nativeFlush)
    }

    override fun close() {
        val current = handle
        if (current != 0L) nativeReleaseRenderer(current)
        handle = 0L
    }

    private external fun nativeCreateRenderer(
        dataComponentId: Int,
        superimpose: Boolean,
        languageId: Int,
        parserHandle: Long,
        elapsedMillis: Long,
    ): Long

    private external fun nativeSetViewport(
        handle: Long,
        width: Int,
        height: Int,
    ): Boolean

    private external fun nativeDecodeAndRender(
        handle: Long,
        pesData: ByteArray,
        ptsMillis: Long,
    ): ByteArray?

    private external fun nativeRenderAt(
        handle: Long,
        mediaTimeMillis: Long,
    ): ByteArray?

    private external fun nativeFlush(handle: Long)

    private external fun nativeReleaseRenderer(handle: Long)

    companion object {
        private const val FRAME_HEADER_BYTES = 8 + 8 + 4
        private const val IMAGE_HEADER_BYTES = 6 * 4
        private const val MAX_IMAGES_PER_FRAME = 256
        private const val NO_PTS_SENTINEL = Long.MIN_VALUE

        // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
        // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
        @Suppress("MaxLineLength", "ReturnCount")
        internal fun decodeFramePacket(packet: ByteArray): RenderedCaptionFrame? {
            if (packet.size < FRAME_HEADER_BYTES) return null
            val buffer = ByteBuffer.wrap(packet).order(ByteOrder.LITTLE_ENDIAN)
            val ptsMillis = buffer.getLong()
            val durationRaw = buffer.getLong()
            val imageCount = buffer.getInt()
            val invalidFrameHeader =
                (ptsMillis < 0L && ptsMillis != NO_PTS_SENTINEL) || durationRaw < -1L || imageCount !in 0..MAX_IMAGES_PER_FRAME
            if (invalidFrameHeader) return null
            val images = ArrayList<RenderedCaptionImage>(imageCount)
            repeat(imageCount) {
                if (buffer.remaining() < IMAGE_HEADER_BYTES) return null
                val dstX = buffer.getInt()
                val dstY = buffer.getInt()
                val width = buffer.getInt()
                val height = buffer.getInt()
                val stride = buffer.getInt()
                val byteCount = buffer.getInt()
                val requiredBytes = stride.toLong() * height.toLong()
                if (!validImageBuffer(width, height, stride, byteCount) ||
                    byteCount.toLong() != requiredBytes || buffer.remaining() < byteCount
                ) {
                    return null
                }
                val rgba = ByteArray(byteCount)
                buffer.get(rgba)
                images += RenderedCaptionImage(dstX, dstY, width, height, stride, rgba)
            }
            if (buffer.hasRemaining()) return null
            return RenderedCaptionFrame(
                ptsMillis = ptsMillis.takeUnless { it == NO_PTS_SENTINEL },
                durationMillis = durationRaw.takeIf { it >= 0L },
                images = images,
            )
        }

        // この処理の規格値・ビット幅・単位換算・固定上限をリテラルのまま照合できる形に保つ。
        // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
        @Suppress("MagicNumber", "ReturnCount")
        fun validImageBuffer(
            width: Int,
            height: Int,
            stride: Int,
            byteCount: Int,
        ): Boolean {
            val invalidImageDimensions =
                width <= 0 || height <= 0 || stride <= 0 || byteCount <= 0
            if (invalidImageDimensions) return false
            val minimumStride = width.toLong() * 4L
            if (stride.toLong() < minimumStride) return false
            val required = stride.toLong() * height.toLong()
            return required in 1..Int.MAX_VALUE.toLong() && byteCount.toLong() >= required
        }
    }
}
