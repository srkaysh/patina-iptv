package com.hantekllc.iptvrs.host

import androidx.media3.common.Format
import androidx.media3.common.MediaItem
import androidx.media3.exoplayer.analytics.AnalyticsListener
import androidx.media3.exoplayer.source.MediaSource
import androidx.media3.exoplayer.source.SinglePeriodTimeline
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class PlayerMeasurementsTest {
    @Test
    fun sizeCarriesTheSourceToken() {
        val size = PlayerEvent.Size(640, 360, 37L)
        assertEquals(37L, size.data()["token"])
    }

    @Test
    fun decoderFormatCarriesTheSourceToken() {
        val video = Format.Builder().setFrameRate(25f).build()
        val audio = Format.Builder().setChannelCount(2).build()
        val format = PlayerTracks.format(video, audio, 37L)
        assertEquals(37L, format.data()["token"])
    }

    private fun report(
        origin: String,
        current: String,
        hasPeriod: Boolean = true,
        index: Int = 0,
    ): AnalyticsListener.EventTime {
        fun timeline(id: String): SinglePeriodTimeline {
            val item = MediaItem.Builder().setMediaId(id).build()
            return SinglePeriodTimeline(1000L, false, false, false, null, item)
        }
        val from = timeline(origin)
        val now = timeline(current)
        return AnalyticsListener.EventTime(
            0L,
            from,
            index,
            if (hasPeriod) MediaSource.MediaPeriodId(from.getUidOfPeriod(0)) else null,
            0L,
            now,
            0,
            MediaSource.MediaPeriodId(now.getUidOfPeriod(0)),
            0L,
            0L,
        )
    }

    @Test
    fun aReplacedItemCannotReportForTheNewOpen() {
        assertNull(report("37", "38").measurementToken(38L))
        assertEquals(38L, report("38", "38").measurementToken(38L))
    }

    @Test
    fun reopeningTheSameAddressRejectsReportsFromItsPreviousToken() {
        val url = "https://stream.example.test/a.m3u8"

        fun open(token: Long) = requireNotNull(PlayerSource.from(mapOf("url" to url, "token" to token)))

        val first = open(37)
        val reopened = open(38)
        val delayed = report(first.token.toString(), reopened.token.toString())
        assertNull(delayed.measurementToken(reopened.token))
        val fresh = report(reopened.token.toString(), reopened.token.toString())
        val token = requireNotNull(fresh.measurementToken(reopened.token))
        assertEquals(38L, PlayerEvent.Size(640, 360, token).data()["token"])
        assertEquals(38L, PlayerTracks.format(Format.Builder().setFrameRate(25f).build(), null, token).data()["token"])
    }

    @Test
    fun unknownOriginsCannotFallBackToTheCurrentWindow() {
        assertNull(report("bad", "38").measurementToken(38L))
        assertNull(report("38", "38", hasPeriod = false).measurementToken(38L))
        assertNull(report("38", "38", index = 1).measurementToken(38L))
        assertNull(report("38", "38").measurementToken(null))
        assertEquals(0L, report("0", "0").measurementToken(0L))
    }
}
