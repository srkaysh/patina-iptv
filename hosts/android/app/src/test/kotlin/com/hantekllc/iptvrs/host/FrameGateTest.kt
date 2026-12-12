package com.hantekllc.iptvrs.host

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** [FrameGate]'s rule, its fail-open cases, its resets and its trust in the period. */
class FrameGateTest {
    @Test fun periodFollowsTheVideoDisplayEvenIfAnOldTimelineArrivesLate() {
        val timeline = 8_333_333L // A phone running at 120 Hz.
        assertEquals(timeline, VsyncPeriod.samplePeriod(0, 60f, timeline))
        assertEquals(20_000_000L, VsyncPeriod.samplePeriod(2, 50f, timeline))
        assertEquals(0L, VsyncPeriod.samplePeriod(null, 60f, timeline))
        assertEquals(0L, VsyncPeriod.samplePeriod(2, Float.NaN, timeline))
        assertEquals(16_683_350L, VsyncPeriod.samplePeriod(0, 59.94f, 0L))
    }

    /** 29.97 Hz. */
    private val period = 33_366_700L

    /** A gate that has seen Media3 snap: [LATTICE_MIN] targets a vsync apart. */
    private fun snapping(start: Long = 1_000_000_000L): Pair<FrameGate, Long> {
        val gate = FrameGate()
        gate.setPeriod(period)
        var t = start
        repeat(FrameGate.LATTICE_MIN + 2) {
            assertTrue(gate.admit(t, t))
            t += period
        }
        assertTrue(gate.isSnapping)
        return gate to t
    }

    @Test fun aSameVsyncNearDuplicateIsSkippedEitherSide() {
        val (gate, t) = snapping()
        assertTrue(gate.admit(t, t))
        assertFalse("1 µs later", gate.admit(t + 1_000, t))
        assertFalse("3 µs earlier", gate.admit(t - 3_000, t))
        assertFalse("0.4 ms later", gate.admit(t + 400_000L, t))
        assertTrue("the next vsync", gate.admit(t + period, t + 1_000))
        assertEquals(3L, gate.skipped)
        // Within a quarter but off the lattice: a target Media3 did not
        // snap, which stock Media3 would release too.
        assertTrue(gate.admit(t + period + period / 4 - 1, t + 2_000))
    }

    /** 59.94 fps snapped to 29.97 Hz: two frames per vsync, one shown. */
    @Test fun twoToOneKeepsOneFramePerVsync() {
        val (gate, start) = snapping()
        var shown = 0
        for (i in 0 until 600) {
            val vsync = start + (i / 2) * period
            val jitter = if (i % 3 == 0) -2_000L else 1_500L
            if (gate.admit(vsync + jitter, vsync)) shown++
        }
        assertEquals(300, shown)
        assertTrue(gate.isSnapping)
    }

    /** 50 fps snapped to 29.97 Hz (3:5): one admitted per distinct vsync. */
    @Test fun threeToFiveKeepsOneFramePerDistinctVsync() {
        val (gate, start) = snapping()
        val vsyncs = mutableSetOf<Long>()
        var shown = 0
        for (i in 0 until 500) {
            val ideal = start + i * 20_000_000L
            val k = Math.round((ideal - start).toDouble() / period)
            val vsync = start + k * period
            vsyncs += vsync
            if (gate.admit(vsync + (i % 5) * 700L, ideal)) shown++
        }
        assertEquals(vsyncs.size, shown)
    }

    /**
     * Targets Media3 did not snap (no vsync sample): spaced by the frame
     * duration, off the lattice. The gate falls back to the stock rule and
     * skips nothing distinct, at 3:5, 2:1 and 120 fps on 29.97 Hz.
     */
    @Test fun unsnappedTargetsAreNeverSkipped() {
        for (frame in listOf(20_000_000L, 16_683_350L, 8_341_675L)) {
            val gate = FrameGate()
            gate.setPeriod(period)
            for (i in 0 until 300) {
                val t = 1_000_000_000L + i * frame
                assertTrue("frame $frame #$i", gate.admit(t, t))
            }
            assertFalse(gate.isSnapping)
            assertEquals(0L, gate.skipped)
            assertTrue(gate.offLattice > 250)
        }
    }

    /** Without a trusted period only an identical target is skipped. */
    @Test fun anUntrustedPeriodFallsBackToTheStockRule() {
        for (untrusted in listOf(0L, 3_000_000L, 60_000_000L)) {
            val gate = FrameGate()
            gate.setPeriod(untrusted)
            var t = 1_000_000_000L
            repeat(20) {
                assertTrue(gate.admit(t, t))
                assertFalse("identical", gate.admit(t, t))
                assertTrue("1 µs apart", gate.admit(t + 1_000, t))
                t += period
            }
            assertFalse(gate.isSnapping)
        }
    }

    @Test fun theFirstFrameAfterAResetIsAdmitted() {
        val (gate, t) = snapping()
        assertTrue(gate.admit(t, t))
        assertFalse(gate.admit(t + 1_000, t))
        gate.reset()
        assertTrue("the same target again", gate.admit(t, t))
        // The first frame after a reset may be released at once, off the
        // lattice: no frame is taken for its same-vsync twin, as stock.
        assertTrue(gate.admit(t + 1_000, t))
        assertTrue("the evidence outlives a reset", gate.isSnapping)
        assertTrue(gate.admit(t + period, t))
        assertFalse("then the rule holds again", gate.admit(t + period + 1_000, t))
    }

    @Test fun aForcedReleaseIsAdmittedAndMovesTheMarker() {
        val (gate, t) = snapping()
        assertTrue(gate.admit(t, t))
        gate.markForced()
        assertTrue("forced", gate.admit(t + 2_000, t))
        gate.onProcessed()
        assertEquals(1L, gate.forcedCount)
        // A forced release goes out now, off the lattice: the frame after it
        // is judged by the stock rule (an identical target is skipped).
        assertFalse("identical to the forced frame", gate.admit(t + 2_000, t))
        assertTrue("near it", gate.admit(t + 3_000, t))
        assertTrue(gate.admit(t + period + 3_000, t))
        // A flag cleared without a release forces nothing.
        gate.markForced()
        gate.onProcessed()
        assertFalse(gate.admit(t + period + 4_000, t))
    }

    @Test fun aFrameIsAdmittedAfterTwoPeriodsOfNothing() {
        val (gate, t) = snapping()
        assertTrue(gate.admit(t, t))
        assertFalse(gate.admit(t + 1_000, t + period))
        assertTrue("stalled", gate.admit(t + 2_000, t + 2 * period))
    }

    @Test fun aMaterialPeriodChangeResetsAndARefinementDoesNot() {
        val (gate, t) = snapping()
        assertTrue(gate.admit(t, t))
        gate.setPeriod(period + period / 100)
        assertTrue("1% refinement keeps the evidence", gate.isSnapping)
        assertFalse(gate.admit(t + 1_000, t))
        gate.setPeriod(16_683_350L)
        assertFalse("59.94 Hz: the evidence is gone", gate.isSnapping)
        assertTrue("and the marker", gate.admit(t + 1_000, t))
        assertFalse("identical: the stock rule", gate.admit(t + 1_000, t))
        assertTrue(gate.admit(t + 2_000, t))
    }

    /** No interval spans a reset or a forced frame, so a seek leaves no false evidence. */
    @Test fun intervalsNeverSpanAResetOrAForcedFrame() {
        val gate = FrameGate()
        gate.setPeriod(period)
        var t = 1_000_000_000L
        repeat(5) {
            gate.admit(t, t)
            gate.reset()
            t += 7_000_000L
        }
        assertEquals(0L, gate.intervals)
        gate.admit(t, t)
        gate.markForced()
        gate.admit(t + 7_000_000L, t)
        gate.onProcessed()
        gate.admit(t + 7_000_000L + period, t)
        assertEquals(0L, gate.intervals)
    }

    /**
     * After a pause Media3 has no vsync sample and releases unsnapped
     * frames, while the history still says it snapped: a distinct 120 fps
     * frame 8.33 ms after the last is not on the lattice and goes out.
     */
    @Test fun staleSnappingEvidenceNeverSkipsAnUnsnappedFrame() {
        val (gate, t) = snapping()
        gate.reset()
        var next = t + 7_000_000L
        repeat(40) {
            assertTrue("8.33 ms apart", gate.admit(next, next))
            next += 8_333_333L
        }
        assertEquals(0L, gate.skipped)
    }

    /** One off-lattice interval among the recent ones is tolerated; two are not. */
    @Test fun theLatticeToleratesOneOutlier() {
        val (gate, t) = snapping()
        // One interval off the lattice (the phase moves by half a period),
        // then on it again.
        var next = t + period / 2
        gate.admit(next, next)
        repeat(FrameGate.LATTICE_HISTORY - 1) {
            next += period
            gate.admit(next, next)
        }
        assertTrue(gate.isSnapping)
        gate.admit(next + period / 3, next)
        gate.admit(next + 2 * period / 3, next)
        assertFalse("two outliers", gate.isSnapping)
    }

    /** With no trusted period the stall rule waits two of the longest periods, 100 ms. */
    @Test fun anUntrustedPeriodStallsForTheLongestPeriod() {
        val gate = FrameGate()
        gate.setPeriod(0L)
        val t = 1_000_000_000L
        assertTrue(gate.admit(t, t))
        assertFalse(gate.admit(t, t + 99_000_000L))
        assertTrue(gate.admit(t, t + 100_000_000L))
    }

    /**
     * A variable cadence whose intervals alternate 2.5 ms and 39.2 ms on a
     * 24 Hz display (both near a whole number of periods at a looser
     * tolerance): distinct unsnapped targets, none of which is skipped.
     */
    @Test fun closeUnsnappedPairsAreNotTakenForSnappedOnes() {
        val gate = FrameGate()
        val period24 = 41_666_667L
        gate.setPeriod(period24)
        var t = 1_000_000_000L
        repeat(100) { i ->
            assertTrue("#$i", gate.admit(t, t))
            t += if (i % 2 == 0) 2_500_000L else period24 - 2_500_000L
        }
        assertEquals(0L, gate.skipped)
    }
}
