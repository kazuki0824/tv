@file:Suppress("MagicNumber")

package com.maleicacid.tvinput.tis

import android.graphics.SurfaceTexture
import android.media.AudioFormat
import android.media.AudioTrack
import android.media.MediaSync
import android.view.Surface
import org.junit.Test

class MediaSyncLifetimeTest {
    @Test
    fun releasedGraphsDoNotExhaustPlaybackTracks() {
        val format =
            AudioFormat
                .Builder()
                .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                .setChannelMask(AudioFormat.CHANNEL_OUT_STEREO)
                .setSampleRate(48000)
                .build()
        // 同一UID・同一出力で観測した上限40本を超える。各回の所有は常に1本。
        repeat(48) { index ->
            val texture = SurfaceTexture(false)
            val surface = Surface(texture)
            try {
                verifyGraph(format, surface, index)
            } finally {
                surface.release()
                texture.release()
            }
        }
    }

    private fun verifyGraph(
        format: AudioFormat,
        surface: Surface,
        index: Int,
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
            if (index % 2 == 0) sync.setSurface(null)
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
