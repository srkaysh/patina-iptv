package com.hantekllc.iptvrs.host

import androidx.media3.common.Format
import androidx.media3.common.MediaItem
import androidx.media3.common.VideoSize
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

    private fun item(id: String): MediaItem = MediaItem.Builder().setMediaId(id).build()

    private fun report(
        origin: MediaItem,
        current: MediaItem,
        hasPeriod: Boolean = true,
        index: Int = 0,
    ): AnalyticsListener.EventTime {
        fun timeline(item: MediaItem) = SinglePeriodTimeline(1000L, false, false, false, null, item)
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
        val current = item("38")
        assertNull(report(item("37"), current).measurementToken(current))
        assertEquals(38L, report(current, current).measurementToken(current))
    }

    @Test
    fun reopeningTheSameAddressRejectsReportsFromItsPreviousToken() {
        val url = "https://stream.example.test/a.m3u8"

        fun open(token: Long): MediaItem {
            val source = requireNotNull(PlayerSource.from(mapOf("url" to url, "token" to token)))
            return item(source.token.toString())
        }

        val first = open(37)
        val reopened = open(38)
        assertNull(report(first, reopened).measurementToken(reopened))
        val fresh = report(reopened, reopened)
        val token = requireNotNull(fresh.measurementToken(reopened))
        assertEquals(38L, PlayerEvent.Size(640, 360, token).data()["token"])
        assertEquals(38L, PlayerTracks.format(Format.Builder().setFrameRate(25f).build(), null, token).data()["token"])
    }

    @Test
    fun anInternalRetryCanReuseTheTokenButNotTheOpener() {
        for (id in listOf("0", "37")) {
            val previous = item(id)
            val retry = item(id)
            assertNull(report(previous, retry).measurementToken(retry))
            assertEquals(id.toLong(), report(retry, retry).measurementToken(retry))
        }
    }

    @Test
    fun firstFrameResendsUnchangedMeasurementsOnlyForItsOwnOpen() {
        val previous = item("37")
        val active = item("38")
        val video = Format.Builder().setFrameRate(25f).build()
        val size = VideoSize(640, 360)
        val sent = mutableListOf<PlayerEvent>()
        report(previous, active).replayMeasurements(active, 38L, size, video, null, sent::add)
        report(active, active).replayMeasurements(active, 37L, size, video, null, sent::add)
        report(active, active, hasPeriod = false).replayMeasurements(active, 38L, size, video, null, sent::add)
        assertEquals(emptyList<PlayerEvent>(), sent)
        report(active, active).replayMeasurements(active, 38L, size, video, null, sent::add)
        assertEquals(listOf(PlayerEvent.Size(640, 360, 38L), PlayerEvent.Format(25f, null, 38L)), sent)
    }

    @Test
    fun unknownOriginsCannotFallBackToTheCurrentWindow() {
        val invalid = item("bad")
        val current = item("38")
        assertNull(report(invalid, invalid).measurementToken(invalid))
        assertNull(report(current, current, hasPeriod = false).measurementToken(current))
        assertNull(report(current, current, index = 1).measurementToken(current))
        assertNull(report(current, current).measurementToken(null))
    }
}
