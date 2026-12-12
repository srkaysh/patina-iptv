package com.hantekllc.iptvrs.host

/**
 * One player's frame pacing: the [FrameGate] and [FrameRateMeter] its video
 * renderer ([PacedVideoRenderer]) drives on the playback thread, and the
 * counters [PacingReport] reads from the main thread ([snapshot]). Every
 * method takes the object's lock, so the two threads see one state.
 *
 * In [stock] mode (the `PatinaVideoStock` debug switch, read when the
 * player is built) every release Media3 makes goes out and Media3
 * suppresses duplicates itself, exactly as without this class: the A/B
 * control. The gate still runs in the shadow, for its lattice evidence and
 * the frames it would have held ([Snapshot.shadowSkips]); the meter and
 * the counters run as usual.
 */
internal class FramePacing(
    val stock: Boolean,
    /**
     * Count the codec's frame-rendered callbacks (API 34+): for the `pacing`
     * event's `presented` once [PRESENTED_FROM_CODEC], else for `PatinaVideo`.
     */
    val countPresented: Boolean,
    /** The display's vsync period in ns, 0 while unknown ([VsyncPeriod]). */
    private val period: () -> Long,
) {
    companion object {
        /**
         * The codec's frame-rendered callbacks are the `presented` counter
         * (API 34+): Phase 0b's Q10 found them within 0.03 frames/s of what
         * SurfaceFlinger presented, a mode that does not really switch
         * included.
         */
        const val PRESENTED_FROM_CODEC = true
    }

    /** What the counters held at one moment; counts since the player was built. */
    data class Snapshot(
        /** Output buffers with a new timestamp, and those repeating one. */
        val decoded: Long,
        val duplicates: Long,
        /** Releases to the surface. */
        val rendered: Long,
        val presented: Long,
        val timedIntervals: Long,
        val unevenIntervals: Long,
        /** Releases the gate held back (0 in stock mode). */
        val gateSkips: Long,
        /** Releases Media3 forced that went to the surface. */
        val forced: Long,
        /** Renderer resets (enable, position reset): a new source has started once this moves. */
        val resets: Long,
        /** The renderer's playback speed now, and how often it was set to another than 1.0. */
        val speed: Float,
        val offSpeed: Long,
        /** The meter's 24/25/30/50/60 class, and its exact rate. */
        val family: Double?,
        val exact: Double?,
        // Diagnostics (`PatinaVideo`).
        val periodNs: Long,
        val intervals: Long,
        val offLattice: Long,
        val snappedDecisions: Long,
        val maxSkippedDeltaNs: Long,
        /** Input buffers Media3 dropped before decoding (late; Media3 1.11). */
        val droppedInputs: Long,
        /** In stock mode, the releases the gate would have held back. */
        val shadowSkips: Long,
        val estimate: Double?,
        val inliers: Int,
        val gaps: Int,
        val windowDuplicates: Int,
        val reacquired: Long,
        /** Admitted frames by their distance in source frames from the one before. */
        val admittedSpacing: Map<Long, Long>,
    )

    private val gate = FrameGate()
    private val meter = FrameRateMeter()
    private var decoded = 0L
    private var duplicates = 0L
    private var rendered = 0L
    private var presented = 0L
    private var previousNs = 0L
    private var timedIntervals = 0L
    private var unevenIntervals = 0L
    private var forced = 0L
    private var pendingForce = false
    private var speed = 1f
    private var offSpeed = 0L
    private var droppedInputs = 0L
    private var resets = 0L
    private var lastAdmittedPtsUs = Long.MIN_VALUE
    private val admittedSpacing = sortedMapOf<Long, Long>()
    private var frameTiming: VideoFrameTiming? = null

    @Synchronized fun setTiming(enabled: Boolean) {
        if (enabled != (frameTiming != null)) {
            frameTiming = if (enabled) VideoFrameTiming(System.nanoTime()) else null
        }
    }

    @Synchronized fun resetTiming() {
        if (frameTiming != null) frameTiming = VideoFrameTiming(System.nanoTime())
    }

    @Synchronized fun timingSample(): VideoFrameTiming.Sample? = frameTiming?.sample(System.nanoTime())

    @Synchronized fun playbackSpeed(): Float = speed

    /** Media3 forces the next release ([PacedVideoRenderer.shouldForceRenderOutputBuffer]). */
    @Synchronized fun markForced() {
        pendingForce = true
    }

    /**
     * Whether the frame Media3 releases for [releaseNs] goes to the surface,
     * at wall-clock [nowNs]. [onReleased] follows once it went.
     */
    @Synchronized fun admit(
        releaseNs: Long,
        nowNs: Long,
    ): Boolean {
        gate.setPeriod(period())
        if (pendingForce) gate.markForced()
        return gate.admit(releaseNs, nowNs) || stock
    }

    /** The frame at [ptsUs] was released to the surface. */
    @Synchronized fun onReleased(ptsUs: Long) {
        rendered++
        if (pendingForce) forced++
        noteSpacing(ptsUs)
        frameTiming?.released(System.nanoTime())
    }

    private fun noteSpacing(ptsUs: Long) {
        val last = lastAdmittedPtsUs
        lastAdmittedPtsUs = ptsUs
        val frame = meter.estimate?.let { 1_000_000.0 / it } ?: return
        if (last == Long.MIN_VALUE) return
        val frames = Math.round((ptsUs - last) / frame).coerceIn(-1L, 9L)
        admittedSpacing[frames] = (admittedSpacing[frames] ?: 0L) + 1
    }

    /**
     * Media3 processed the output buffer at [ptsUs] (rendered, skipped or
     * dropped). Called before Media3's own bookkeeping, which may end the
     * stream period with this, its last buffer ([onStreamChange]).
     */
    @Synchronized fun onProcessed(ptsUs: Long) {
        pendingForce = false
        gate.onProcessed()
        if (meter.add(ptsUs)) duplicates++ else decoded++
    }

    /** Media3's count of input buffers dropped before decoding. */
    @Synchronized fun onDroppedInputs(count: Long) {
        droppedInputs = count
    }

    /** The codec reported a frame rendered on the surface (API 34+). */
    @Synchronized fun onPresented(renderedNs: Long) {
        presented++
        // Callbacks may arrive in batches. Use the codec's render times,
        // never the time at which this listener happens to run.
        val fps = meter.exact
        if (fps != null && previousNs > 0L && renderedNs > previousNs) {
            val frames = (renderedNs - previousNs) * fps / 1_000_000_000.0
            // Exclude implausible timestamps and stalls. A 25p picture
            // held for 33 or 67 ms misses 40 ms by more than one eighth.
            if (frames in 0.4..2.1) {
                timedIntervals++
                if (kotlin.math.abs(frames - 1.0) > 0.125) unevenIntervals++
            }
        }
        previousNs = renderedNs
        frameTiming?.codecRendered(renderedNs)
    }

    /** The renderer's playback speed (Media3's live speed control included). */
    @Synchronized fun onSpeed(value: Float) {
        speed = value
        if (value != 1f) offSpeed++
    }

    /** A new period of the same source (the live bridge's next item). */
    @Synchronized fun onStreamChange() {
        previousNs = 0L
        gate.reset()
        meter.onStreamChange()
        lastAdmittedPtsUs = Long.MIN_VALUE
    }

    /** A seek, a new source's start, or the renderer enabled (again). */
    @Synchronized fun onPositionReset() {
        resets++
        pendingForce = false
        previousNs = 0L
        gate.reset()
        meter.reset()
        lastAdmittedPtsUs = Long.MIN_VALUE
        resetTiming()
    }

    /** The renderer got a new surface. */
    @Synchronized fun onOutputChanged() {
        previousNs = 0L
        gate.reset()
        resetTiming()
    }

    /** The player opened another source: nothing measured before is its. */
    @Synchronized fun newSource() {
        previousNs = 0L
        meter.reset()
        lastAdmittedPtsUs = Long.MIN_VALUE
    }

    @Synchronized fun snapshot(): Snapshot {
        meter.evaluate()
        return Snapshot(
            decoded = decoded,
            duplicates = duplicates,
            rendered = rendered,
            presented = presented,
            timedIntervals = timedIntervals,
            unevenIntervals = unevenIntervals,
            gateSkips = if (stock) 0L else gate.skipped,
            forced = forced,
            resets = resets,
            speed = speed,
            offSpeed = offSpeed,
            family = meter.family,
            exact = meter.exact,
            periodNs = gate.periodNs,
            intervals = gate.intervals,
            offLattice = gate.offLattice,
            snappedDecisions = gate.snappedDecisions,
            maxSkippedDeltaNs = gate.maxSkippedDeltaNs,
            droppedInputs = droppedInputs,
            shadowSkips = if (stock) gate.skipped else 0L,
            estimate = meter.estimate,
            inliers = meter.inliers,
            gaps = meter.gaps,
            windowDuplicates = meter.duplicates,
            reacquired = meter.reacquired,
            admittedSpacing = admittedSpacing.toMap(),
        )
    }
}
