@file:Suppress("MagicNumber")

package com.maleicacid.tvinput.tis

import android.graphics.Color
import android.graphics.SurfaceTexture
import android.media.AudioFormat
import android.media.AudioTrack
import android.media.MediaSync
import android.view.Surface
import org.junit.Test
import java.util.concurrent.CountDownLatch
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors
import java.util.concurrent.Future
import java.util.concurrent.TimeUnit
import java.util.concurrent.TimeoutException

class MediaSyncLifetimeTest {
    @Test
    fun releasedGraphsDoNotExhaustPlaybackTracks() = verifyReleasedGraphs { _, _ -> }

    @Test
    fun explicitlyDetachedGraphsDoNotExhaustPlaybackTracks() = verifyReleasedGraphs { sync, _ -> sync.setSurface(null) }

    @Test
    fun abandonedOutputGraphsDoNotExhaustPlaybackTracks() = verifyReleasedGraphs { _, texture -> texture.release() }

    private fun verifyReleasedGraphs(beforeRelease: (MediaSync, SurfaceTexture) -> Unit) {
        val format = stereoPcmFormat()
        // 同一UID・同一出力で観測した上限40本を超える。各回の所有は常に1本。
        repeat(48) { index ->
            val texture = SurfaceTexture(false)
            val surface = Surface(texture)
            try {
                verifyGraph(format, surface, index) { sync -> beforeRelease(sync, texture) }
            } finally {
                surface.release()
                if (!texture.isReleased) texture.release()
            }
        }
    }

    @Test(timeout = 30_000L)
    fun releaseWakesPausedFrameProducer() {
        val texture = SurfaceTexture(false)
        val output = Surface(texture)
        // 旧実装でnative待機が解除されない場合も、試験自体を無期限に待たせない。
        val producer =
            Executors.newSingleThreadExecutor { task ->
                Thread(task, "MediaSync test producer").apply { isDaemon = true }
            }
        var input: Surface? = null
        try {
            val track = AudioTrack.Builder().setAudioFormat(stereoPcmFormat()).build()
            try {
                check(track.state == AudioTrack.STATE_INITIALIZED)
                val sync = MediaSync()
                val waiting =
                    try {
                        sync.setSurface(output)
                        val createdInput = sync.createInputSurface()
                        input = createdInput
                        sync.setAudioTrack(track)
                        // 初期rateは0。flushや出力切断で待機を解除せずreleaseそのものを検証する。
                        waitForPausedFramePost(createdInput, producer)
                    } finally {
                        sync.release()
                    }
                waiting.get(5, TimeUnit.SECONDS)
            } finally {
                track.release()
            }
            // Java側の解放確認とnative Trackの残数確認を区別する。
            check(track.state == AudioTrack.STATE_UNINITIALIZED)
        } finally {
            producer.shutdown()
            // Surface.release()も実行中のunlockCanvasAndPostと同じlockを取る。
            // 失敗した旧実装ではnative呼出しが戻ってからでないと入力Surfaceを解放できない。
            if (producer.awaitTermination(5, TimeUnit.SECONDS)) input?.release()
            output.release()
            texture.release()
        }
    }

    private fun waitForPausedFramePost(
        input: Surface,
        producer: ExecutorService,
    ): Future<*> {
        // BufferQueueのslot上限64回までに、停止中のMediaSyncではinput callbackが返却待ちになる。
        repeat(64) { frame ->
            val posting = CountDownLatch(1)
            val posted =
                producer.submit {
                    val canvas = input.lockCanvas(null)
                    canvas.drawColor(Color.BLACK)
                    posting.countDown()
                    input.unlockCanvasAndPost(canvas)
                }
            // dequeue待ちではなく、実際にbufferを取得してqueue呼出しへ進んだことを要求する。
            check(posting.await(5, TimeUnit.SECONDS)) { "入力frameを取得できません" }
            try {
                posted.get(3, TimeUnit.SECONDS)
            } catch (error: TimeoutException) {
                // 少なくとも1枚は正常にinputへ配送済み。nativeの2秒待機周期も超えて停止中であること。
                if (frame == 0 || posted.isDone) {
                    throw AssertionError("入力frame返却待ちに到達していません", error)
                }
                return posted
            }
        }
        error("停止中のMediaSyncで入力frameの返却待ちに到達していません")
    }

    private fun stereoPcmFormat(): AudioFormat =
        AudioFormat
            .Builder()
            .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
            .setChannelMask(AudioFormat.CHANNEL_OUT_STEREO)
            .setSampleRate(48000)
            .build()

    private fun verifyGraph(
        format: AudioFormat,
        surface: Surface,
        index: Int,
        beforeRelease: (MediaSync) -> Unit,
    ) {
        val sync = MediaSync()
        var input: Surface? = null
        var track: AudioTrack? = null
        try {
            sync.setSurface(surface)
            input = sync.createInputSurface()
            track = AudioTrack.Builder().setAudioFormat(format).build()
            check(track.state == AudioTrack.STATE_INITIALIZED) { "${index + 1}本目の初期化失敗" }
            sync.setAudioTrack(track)
            beforeRelease(sync)
        } finally {
            try {
                sync.release()
            } finally {
                input?.release()
                track?.release()
            }
        }
    }
}
