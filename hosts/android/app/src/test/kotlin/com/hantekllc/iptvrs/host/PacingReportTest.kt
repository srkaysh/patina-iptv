package com.hantekllc.iptvrs.host

import androidx.media3.common.C
import androidx.media3.common.ColorInfo
import androidx.media3.common.Format
import androidx.media3.common.MimeTypes
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** [PacingReport]: windows of the `pacing` event, its merged rate and its HDR type. */
class PacingReportTest {
    private var now = 0L
    private val pacing = FramePacing(stock = false, countPresented = false) { 33_366_700L }
    private val report = PacingReport(pacing) { now }
    private val playing = PacingReport.Facts(playing = true, speed = 1.0, video = null)

    /** [seconds] of 50 fps decoded, every other frame released (59.94 Hz → 29.97 Hz style). */
    private var pts = 0L

    private fun play(seconds: Int) {
        repeat(seconds * 50) {
            pacing.onProcessed(pts)
            pts += 20_000L
        }
        repeat(seconds * 25) {
            if (pacing.admit(it * 40_000_000L + now * 1_000_000L, now * 1_000_000L)) pacing.onReleased(0L)
        }
        now += seconds * 1000L
    }

    /** The player opens [token]; the renderer then starts it (a reset), as Media3 does. */
    private fun open(
        token: Long,
        facts: PacingReport.Facts,
    ) = report.open(token, facts).also { pacing.onPositionReset() }

    private fun format(build: Format.Builder.() -> Unit) = Format.Builder().apply(build).build()

    @Test fun aWindowEveryFiveSecondsWhilePlaying() {
        assertNull(open(7L, playing))
        play(1)
        assertNull("0.98 s of intervals: nothing known, nothing due", report.tick(playing))
        play(1)
        // The family (1 s of inliers) is new: a window at once.
        val first = report.tick(playing)!!
        assertEquals(7L, first.token)
        assertEquals(50.0, first.fps!!, 0.0)
        assertNull(first.measured)
        assertFalse("a source's first window holds its start", first.clean)
        play(3)
        assertNull(report.tick(playing))
        play(1)
        // The exact rate is new (5 s): at once again.
        val second = report.tick(playing)!!
        assertTrue(second.clean)
        assertEquals(50.0, second.measured!!, 0.0)
        assertEquals(50.0, second.decoded, 0.01)
        assertEquals(25.0, second.rendered, 0.01)
        play(4)
        assertNull("4 s", report.tick(playing))
        play(1)
        assertNotNull("5 s", report.tick(playing))
    }

    @Test fun pausedNoWindowIsDueAndTheNextIsNotClean() {
        open(7L, playing)
        play(2)
        assertNotNull(report.tick(playing))
        val paused = playing.copy(playing = false)
        now += 6_000L
        assertNull("not playing", report.tick(paused))
        play(1)
        val after = report.tick(playing)!!
        assertFalse(after.clean)
        play(5)
        assertTrue(report.tick(playing)!!.clean)
        report.dirty()
        play(5)
        assertFalse("a seek in the window", report.tick(playing)!!.clean)
        play(5)
        assertFalse("another speed", report.tick(playing.copy(speed = 1.05))!!.clean)
    }

    @Test fun theClosingWindowCarriesTheOldTokenAndTheNewSourceStartsUnknown() {
        open(7L, playing)
        play(6)
        report.tick(playing)
        play(2)
        val closing = open(8L, playing)!!
        assertEquals(7L, closing.token)
        assertTrue("it played to the end", closing.clean)
        assertEquals(50.0, closing.fps!!, 0.0)
        play(0)
        assertNull("nothing measured yet", report.tick(playing))
        assertNull(open(8L, playing))
        assertEquals(8L, open(0L, playing)!!.token)
        assertNull("no source: nothing to close", open(0L, playing))
    }

    /** An exact declared rate is not downgraded to a measured family; a measured exact one wins. */
    @Test fun theRateToShowIsMerged() {
        val declared = playing.copy(video = format { setFrameRate(25f) })
        open(7L, playing)
        play(2)
        assertEquals("declared exact beats measured family", 25.0, report.tick(declared)!!.fps!!, 0.0)
        play(5)
        val measured = report.tick(declared)!!
        assertEquals("measured exact wins", 50.0, measured.fps!!, 0.0)
        // An inexact declared rate never shows through this event.
        val odd = playing.copy(video = format { setFrameRate(14.5f) })
        open(8L, declared)
        play(2)
        assertEquals(50.0, report.tick(odd)!!.fps!!, 0.0)
    }

    @Test fun hdrTypes() {
        val hdr = PacingReport::hdrOf

        fun color(transfer: Int) = ColorInfo.Builder().setColorTransfer(transfer).build()
        assertEquals(HdrType.UNKNOWN, hdr(null))
        assertEquals("8-bit, no colour", HdrType.SDR, hdr(format { setCodecs("avc1.640028") }))
        assertEquals(HdrType.SDR, hdr(format { setColorInfo(color(C.COLOR_TRANSFER_SDR)) }))
        assertEquals(HdrType.HDR10, hdr(format { setColorInfo(color(C.COLOR_TRANSFER_ST2084)) }))
        assertEquals(HdrType.HLG, hdr(format { setColorInfo(color(C.COLOR_TRANSFER_HLG)) }))
        assertEquals(
            "Dolby Vision without a transfer",
            HdrType.UNKNOWN,
            hdr(format { setSampleMimeType(MimeTypes.VIDEO_DOLBY_VISION) }),
        )
        assertEquals(
            HdrType.DOLBY_VISION,
            hdr(
                format {
                    setCodecs("dvh1.05.06")
                    setColorInfo(color(C.COLOR_TRANSFER_ST2084))
                },
            ),
        )
        assertEquals("HEVC Main10, no transfer", HdrType.UNKNOWN, hdr(format { setCodecs("hvc1.2.4.L153.B0") }))
        assertEquals("HEVC Main", HdrType.SDR, hdr(format { setCodecs("hvc1.1.6.L120.90") }))
        assertEquals(HdrType.UNKNOWN, hdr(format { setCodecs("av01.0.08M.10") }))
        assertEquals(
            "10-bit luma, no transfer",
            HdrType.UNKNOWN,
            hdr(format { setColorInfo(ColorInfo.Builder().setLumaBitdepth(10).build()) }),
        )
    }

    @Test fun declaredExactRates() {
        assertEquals(59.94, PacingReport.declaredExact(format { setFrameRate(59.94f) })!!, 0.001)
        assertEquals(25.0, PacingReport.declaredExact(format { setFrameRate(25f) })!!, 0.0)
        assertNull(PacingReport.declaredExact(format { setFrameRate(59.9f) }))
        assertNull(PacingReport.declaredExact(format { }))
        assertNull(PacingReport.declaredExact(null))
    }

    /** Media3's live speed control: a window that starts off 1.0 is not clean, even back at 1.0. */
    @Test fun aWindowStartingOffSpeedIsNotClean() {
        open(7L, playing)
        play(2)
        pacing.onSpeed(1.03f)
        assertNotNull(report.tick(playing))
        pacing.onSpeed(1.0f)
        play(5)
        val back = report.tick(playing)!!
        assertFalse(back.clean)
        play(5)
        assertTrue(report.tick(playing)!!.clean)
    }

    /** The previous source's format, still shown when the next opens, is not the next one's. */
    @Test fun theFormatOfThePreviousSourceIsNotCarriedOver() {
        val old = playing.copy(video = format { setFrameRate(50f) })
        open(7L, old)
        play(2)
        report.tick(old)
        open(8L, old)
        val closing = open(9L, old)!!
        assertEquals(8L, closing.token)
        assertNull("no rate of 7's", closing.fps)
    }

    /** Until the renderer starts the new source, nothing measured or shown is taken as its. */
    @Test fun nothingIsTheNewSourcesUntilTheRendererStartsIt() {
        val old = playing.copy(video = format { setFrameRate(50f) })
        report.open(7L, old)
        play(6)
        val window = report.tick(old.copy(video = format { setFrameRate(25f) }))!!
        assertNull(window.fps)
        assertNull(window.measured)
        assertFalse(window.clean)
    }

    /** On API 34+ the codec's frame-rendered callbacks are `presented`; without them it is absent. */
    @Test fun presentedComesFromTheCodecCallbacksWhenCounted() {
        assertNull(
            "not counted",
            open(7L, playing).let {
                play(6)
                report.tick(playing)!!.presented
            },
        )
        val counted = FramePacing(stock = false, countPresented = true) { 33_366_700L }
        val withCallbacks = PacingReport(counted) { now }
        withCallbacks.open(7L, playing)
        counted.onPositionReset()
        now += 5_000L
        repeat(150) { counted.onPresented(it.toLong()) }
        assertEquals(30.0, withCallbacks.tick(playing)!!.presented!!, 0.001)
    }

    @Test fun codecTimestampsRevealUnevenHoldsEvenAtFullThroughput() {
        val counted = FramePacing(stock = false, countPresented = true) { 20_000_000L }
        val windows = PacingReport(counted) { now }
        windows.open(1L, playing)
        counted.onPositionReset()
        var rendered = 1_000_000_000L

        fun sample(vararg intervals: Long): PlayerEvent.Pacing {
            repeat(125) {
                pts += 40_000L
                counted.onProcessed(pts)
                rendered += intervals[it % intervals.size]
                counted.onPresented(rendered)
            }
            now += 5_000L
            return windows.tick(playing)!!
        }

        assertNull(sample(40_000_000L).unevenShare)
        sample(40_000_000L) // Establish the exact rate.
        val smooth = sample(40_000_000L)
        assertEquals(0.0, smooth.unevenShare!!, 0.001)
        val uneven = sample(33_333_333L, 33_333_333L, 33_333_333L, 33_333_333L, 66_666_667L)
        assertEquals(25.0, uneven.presented!!, 0.001)
        assertEquals(1.0, uneven.unevenShare!!, 0.001)
        assertEquals(1.0, uneven.data()["unevenShare"])
        assertNull(sample(0L).unevenShare)
        windows.dirty()
        assertNull(sample(33_333_333L).unevenShare)
    }
}
