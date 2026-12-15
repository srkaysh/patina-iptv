package com.hantekllc.iptvrs.host

import androidx.media3.common.Format
import androidx.media3.common.MediaItem
import androidx.media3.common.VideoSize
import androidx.media3.exoplayer.analytics.AnalyticsListener
import androidx.media3.exoplayer.source.MediaSource
import androidx.media3.exoplayer.source.SinglePeriodTimeline
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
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
        val previous = item("37")
        val current = item("38")
        assertSame(previous, report(previous, current).readingItem())
        assertSame(current, report(current, current).readingItem())
        assertNull(report(current, current, hasPeriod = false).readingItem())
        assertNull(report(current, current, index = 1).readingItem())
    }

    @Test
    fun sameAddressAndEqualTokenRetriesStillRequireTheOriginalTag() {
        val url = "https://stream.example.test/a.m3u8"

        fun open(token: Long): PlayerMeasurements {
            val source = requireNotNull(PlayerSource.from(mapOf("url" to url, "token" to token)))
            return PlayerMeasurements(source.token)
        }

        for (token in listOf(0L, 37L)) {
            val previous = open(token)
            val retry = open(token)
            val replacement = open(38L)
            val id = token.toString()
            assertFalse(retry.owns(id, previous))
            assertTrue(retry.owns(id, retry))
            assertFalse(replacement.owns(id, retry))
            assertFalse(replacement.owns(id, replacement))
            assertFalse(replacement.owns("bad", replacement))
            assertFalse(replacement.owns("38", null))
            assertTrue(replacement.owns("38", replacement))
        }
    }

    @Test
    fun firstFrameReplaysOnlyMeasurementsSeenOnThisOpen() {
        val first = PlayerMeasurements(37L)
        val video = Format.Builder().setFrameRate(25f).build()
        val audio = Format.Builder().setChannelCount(2).build()
        val size = VideoSize(640, 360)
        first.size(size)
        first.format(video, audio)
        val next = PlayerMeasurements(38L)
        val sent = mutableListOf<PlayerEvent>()
        next.replay(38L, sent::add)
        assertEquals(emptyList<PlayerEvent>(), sent)

        assertNull(next.size(VideoSize.UNKNOWN))
        assertEquals(PlayerEvent.Size(640, 360, 38L), next.size(size))
        assertEquals(PlayerEvent.Format(25f, null, 38L), next.format(video, null))
        assertEquals(PlayerEvent.Format(null, 2, 38L), next.format(null, audio))
        next.replay(37L, sent::add)
        assertEquals(emptyList<PlayerEvent>(), sent)
        next.replay(38L, sent::add)
        assertEquals(listOf(PlayerEvent.Size(640, 360, 38L), PlayerEvent.Format(25f, 2, 38L)), sent)
    }

    @Test
    fun unchangedDimensionsCanComeFromTheCurrentDecoderWithoutASizeCallback() {
        val active = PlayerMeasurements(38L)
        val sent = mutableListOf<PlayerEvent>()

        fun video(
            width: Int,
            height: Int,
            rotation: Int = 0,
        ) = Format
            .Builder()
            .setWidth(width)
            .setHeight(height)
            .setRotationDegrees(rotation)
            .build()

        active.format(video(320, 180), null)
        active.format(video(640, 360), null)
        active.replay(38L, sent::add)
        assertEquals(listOf(PlayerEvent.Size(640, 360, 38L)), sent)
        for (rotation in listOf(90, 270, 180)) {
            sent.clear()
            active.format(video(640, 360, rotation), null)
            active.replay(38L, sent::add)
            val expected = if (rotation == 180) PlayerEvent.Size(640, 360, 38L) else PlayerEvent.Size(360, 640, 38L)
            assertEquals(listOf(expected), sent)
        }
        sent.clear()
        active.size(VideoSize(1280, 720))
        active.replay(38L, sent::add)
        assertEquals(listOf(PlayerEvent.Size(1280, 720, 38L)), sent)
    }

    @Test
    fun disabledDecodersContributeNothingToLaterFrames() {
        val active = PlayerMeasurements(38L)
        val video = Format.Builder().setFrameRate(25f).build()
        val audio = Format.Builder().setChannelCount(6).build()
        active.format(video, audio)
        active.size(VideoSize(640, 360))
        val sent = mutableListOf<PlayerEvent>()
        active.audioDisabled()
        active.replay(38L, sent::add)
        assertEquals(listOf(PlayerEvent.Size(640, 360, 38L), PlayerEvent.Format(25f, null, 38L)), sent)
        sent.clear()
        active.format(null, audio)
        active.videoDisabled()
        active.replay(38L, sent::add)
        assertEquals(listOf(PlayerEvent.Format(null, 6, 38L)), sent)
    }
}
