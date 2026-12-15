package com.hantekllc.iptvrs.host

import androidx.media3.common.Format
import org.junit.Assert.assertEquals
import org.junit.Test

class PlayerMeasurementsTest {
    @Test
    fun sizeCarriesTheSourceToken() {
        val size = PlayerEvent.Size(640, 360)
        assertEquals(37L, size.data()["token"])
    }

    @Test
    fun decoderFormatCarriesTheSourceToken() {
        val video = Format.Builder().setFrameRate(25f).build()
        val audio = Format.Builder().setChannelCount(2).build()
        val format = PlayerTracks.format(video, audio)
        assertEquals(37L, format.data()["token"])
    }
}
