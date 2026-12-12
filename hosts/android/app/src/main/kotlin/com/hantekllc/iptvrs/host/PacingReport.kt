package com.hantekllc.iptvrs.host

import androidx.annotation.OptIn
import androidx.media3.common.C
import androidx.media3.common.Format
import androidx.media3.common.MimeTypes
import androidx.media3.common.util.UnstableApi
import kotlin.math.abs

/**
 * The `pacing` event of one player: windows over its [FramePacing]
 * counters, each for the source token open at the time. A window is sent
 * every [EVERY_MS] while the stream plays, at once when the measured
 * family or exact rate changes, and when the source closes ([open] of the
 * next one, or none). Main thread only.
 *
 * The rate to show (`fps`) is merged here: an exact measured rate wins; an
 * exact declared rate is not downgraded to a measured family; a rate once
 * known is not replaced by none within the source.
 */
@OptIn(UnstableApi::class)
internal class PacingReport(
    private val pacing: FramePacing,
    private val clock: () -> Long,
) {
    /** What the player says at the moment. */
    data class Facts(
        /** Playing: ready, set to play, not suppressed. */
        val playing: Boolean,
        val speed: Double,
        /** The selected video format, if any. */
        val video: Format?,
    )

    companion object {
        const val EVERY_MS = 5_000L

        private val AV1_TEN_BIT = Regex("""^av01\.\d+\.\d+[mh]\.1[02]""")
        private val DOLBY_VISION_CODECS = listOf("dvh1", "dvhe", "dav1", "dva1", "dvav")

        /**
         * The HDR type of [format] (`pacing`'s `hdr`). 8-bit video without a
         * transfer is SDR; 10-bit video and Dolby Vision without one are
         * unknown (the policy never switches for them).
         */
        fun hdrOf(format: Format?): HdrType {
            format ?: return HdrType.UNKNOWN
            val codecs = format.codecs?.lowercase().orEmpty()
            val dolbyVision =
                format.sampleMimeType == MimeTypes.VIDEO_DOLBY_VISION ||
                    DOLBY_VISION_CODECS.any { codecs.startsWith(it) }
            val transfer =
                when (format.colorInfo?.colorTransfer ?: Format.NO_VALUE) {
                    C.COLOR_TRANSFER_ST2084 -> HdrType.HDR10
                    C.COLOR_TRANSFER_HLG -> HdrType.HLG
                    C.COLOR_TRANSFER_SDR, C.COLOR_TRANSFER_GAMMA_2_2, C.COLOR_TRANSFER_LINEAR, C.COLOR_TRANSFER_SRGB ->
                        HdrType.SDR
                    Format.NO_VALUE -> null
                    else -> null
                }
            return when {
                dolbyVision -> if (transfer == null) HdrType.UNKNOWN else HdrType.DOLBY_VISION
                transfer != null -> transfer
                // No transfer: 8-bit video is SDR; a 10-bit one could be anything.
                tenBit(format, codecs) -> HdrType.UNKNOWN
                else -> HdrType.SDR
            }
        }

        private fun tenBit(
            format: Format,
            codecs: String,
        ): Boolean {
            val depth = format.colorInfo?.lumaBitdepth ?: Format.NO_VALUE
            if (depth != Format.NO_VALUE) return depth > 8
            return codecs.startsWith("hvc1.2") ||
                codecs.startsWith("hev1.2") ||
                codecs.startsWith("avc1.6e") ||
                codecs.startsWith("vp09.02") ||
                codecs.startsWith("vp09.03") ||
                AV1_TEN_BIT.containsMatchIn(codecs)
        }

        /** [format]'s declared frame rate if it is one of the exact rates, as that rate. */
        fun declaredExact(format: Format?): Double? {
            val fps = format?.frameRate?.toDouble()?.takeIf { it > 0 } ?: return null
            return FrameRateMeter.CANDIDATES.firstOrNull { abs(it - fps) <= it * FrameRateMeter.EXACT_TOLERANCE }
        }

        /** The family (24/25/30/50/60 class) an exact rate belongs to. */
        private fun familyOf(rate: Double) = FrameRateMeter.FAMILIES.minBy { abs(it - rate) }
    }

    private var token = 0L
    private var startedAt = 0L
    private var base: FramePacing.Snapshot? = null
    private var dirty = true
    private var family: Double? = null
    private var exact: Double? = null

    /** The last rate shown for the source, and the last exact rate measured for it. */
    private var shown: Double? = null
    private var lastExact: Double? = null

    /** The source's video format as last seen (the player may clear it before the closing window). */
    private var video: Format? = null

    /**
     * The format the player showed when this source opened: the previous
     * source's, until Media3 reads the new one, so it is not this one's.
     */
    private var previousVideo: Format? = null

    /**
     * The renderer's reset count when this source opened: until it moves
     * (the renderer starts the new source), what the meter and the player
     * show may still be the previous source's, so neither is used.
     */
    private var resetsAtOpen = 0L

    /** The last snapshot taken, for `PatinaVideo`. */
    var last: FramePacing.Snapshot? = null
        private set

    /**
     * The player opened source [next] (0: none). Returns the closing window
     * of the source before it, if one was measured.
     */
    fun open(
        next: Long,
        facts: Facts,
    ): PlayerEvent.Pacing? {
        if (next == token) return null
        val closing = if (token > 0L) window(facts) else null
        token = next
        family = null
        exact = null
        shown = null
        lastExact = null
        video = null
        previousVideo = facts.video
        pacing.newSource()
        restart(facts)
        resetsAtOpen = base?.resets ?: 0L
        // The new source starts loading; the old one's last frames may still
        // be counted in this window, which is never clean.
        dirty = true
        return closing
    }

    /** Something made the window unclean: buffering, a pause, a seek, another speed. */
    fun dirty() {
        dirty = true
    }

    /** Once a second: the window, if it is due or the rate changed. */
    fun tick(facts: Facts): PlayerEvent.Pacing? {
        if (token <= 0L) return null
        if (!facts.playing || facts.speed != 1.0) dirty = true
        val snapshot = pacing.snapshot()
        val started = snapshot.resets != resetsAtOpen
        if (started) facts.video?.takeIf { it !== previousVideo }?.let { video = it }
        // A rate newly known or changed; losing one (after a seek) is not news.
        val changed =
            started &&
                ((snapshot.family != null && snapshot.family != family) || (snapshot.exact != null && snapshot.exact != exact))
        val due = clock() - startedAt >= EVERY_MS
        if (!(changed || (due && facts.playing))) return null
        return window(facts, snapshot = snapshot)
    }

    private fun restart(
        facts: Facts,
        snapshot: FramePacing.Snapshot = pacing.snapshot(),
    ) {
        base = snapshot
        startedAt = clock()
        dirty = !facts.playing || facts.speed != 1.0 || snapshot.speed != 1f
    }

    private fun window(
        facts: Facts,
        snapshot: FramePacing.Snapshot = pacing.snapshot(),
    ): PlayerEvent.Pacing? {
        val from = base ?: return null
        last = snapshot
        val seconds = ((clock() - startedAt) / 1000.0).coerceAtLeast(0.001)

        fun rate(count: Long) = count / seconds
        val started = snapshot.resets != resetsAtOpen
        if (started) facts.video?.takeIf { it !== previousVideo }?.let { video = it }
        val measuredFamily = snapshot.family.takeIf { started }
        val measured = snapshot.exact.takeIf { started }
        family = measuredFamily
        exact = measured
        measured?.let { lastExact = it }
        // A measured exact rate stays while the family agrees, so the badge
        // does not flip when the window briefly cannot prove it.
        val keptExact = lastExact?.takeIf { measuredFamily == null || familyOf(it) == measuredFamily }
        val fps = measured ?: keptExact ?: declaredExact(video) ?: measuredFamily ?: shown
        shown = fps
        // Media3's live speed control changes the renderer's speed, not the player's.
        val offSpeed = snapshot.offSpeed != from.offSpeed || snapshot.speed != 1f
        val clean = !dirty && !offSpeed && facts.playing && facts.speed == 1.0
        // Only compare timing across a stable, well-sampled window.
        val timed = snapshot.timedIntervals - from.timedIntervals
        val unevenShare =
            if (clean &&
                pacing.countPresented &&
                FramePacing.PRESENTED_FROM_CODEC &&
                measured != null &&
                measured == from.exact &&
                snapshot.resets == from.resets &&
                timed >= 2 * measured &&
                timed >= 0.9 * (snapshot.presented - from.presented)
            ) {
                (snapshot.unevenIntervals - from.unevenIntervals).toDouble() / timed
            } else {
                null
            }
        val event =
            PlayerEvent.Pacing(
                token = token,
                fps = fps,
                measured = measured,
                hdr = hdrOf(video),
                speed = snapshot.speed.toDouble(),
                clean = clean,
                decoded = rate(snapshot.decoded - from.decoded),
                rendered = rate(snapshot.rendered - from.rendered),
                presented =
                    if (FramePacing.PRESENTED_FROM_CODEC && pacing.countPresented) {
                        rate(snapshot.presented - from.presented)
                    } else {
                        null
                    },
                unevenShare = unevenShare,
                gateSkips = snapshot.gateSkips - from.gateSkips,
                forced = snapshot.forced - from.forced,
            )
        restart(facts, snapshot)
        return event
    }
}
