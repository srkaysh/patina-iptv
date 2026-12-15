package com.hantekllc.iptvrs.host

import androidx.annotation.OptIn
import androidx.media3.common.Format
import androidx.media3.common.MediaItem
import androidx.media3.common.Timeline
import androidx.media3.common.VideoSize
import androidx.media3.common.util.UnstableApi
import androidx.media3.exoplayer.analytics.AnalyticsListener

/**
 * Use the reading period's item, never currentTimeline. The latter can already
 * belong to a replacement, even when both opens have the same URL and index.
 * Without a period Media3 may fall back to the current window, so fail closed.
 */
@OptIn(UnstableApi::class)
internal fun AnalyticsListener.EventTime.readingItem(): MediaItem? {
    if (mediaPeriodId == null || windowIndex !in 0 until timeline.windowCount) return null
    return timeline.getWindow(windowIndex, Timeline.Window()).mediaItem
}

/**
 * The tag on one open's MediaItem, shared by its live spare and Media3's
 * copies. Internal retries can have the same wire token, but get a new tag.
 * Keep only measurements reported by this open. Player-wide getters may
 * still contain the previous decoder's dimensions when a frame arrives.
 */
internal class PlayerMeasurements(
    private val token: Long,
) {
    private var size: PlayerEvent.Size? = null
    private var decoderSize: PlayerEvent.Size? = null
    private var format = PlayerEvent.Format(null, null, token)

    fun owns(
        mediaId: String,
        tag: Any?,
    ): Boolean = tag === this && PlayerTracks.sourceToken(mediaId) == token

    fun size(value: VideoSize): PlayerEvent.Size? {
        if (value.width <= 0 || value.height <= 0) return null
        return PlayerEvent.Size(value.width, value.height, token).also { size = it }
    }

    @OptIn(UnstableApi::class)
    fun format(
        video: Format?,
        audio: Format?,
    ): PlayerEvent.Format? {
        // Media3 can omit a size callback for unchanged dimensions. In that
        // case use this open's decoder input until the renderer reports size.
        if (video != null) {
            decoderSize =
                when {
                    video.width <= 0 || video.height <= 0 -> null
                    // Match the dimensions Media3 reports after decoder rotation.
                    video.rotationDegrees == 90 || video.rotationDegrees == 270 ->
                        PlayerEvent.Size(video.height, video.width, token)
                    else -> PlayerEvent.Size(video.width, video.height, token)
                }
        }
        val update = PlayerTracks.format(video, audio, token)
        format =
            PlayerEvent.Format(
                if (video == null) format.fps else update.fps,
                if (audio == null) format.channels else update.channels,
                token,
            )
        return update.takeUnless { it.isEmpty }
    }

    fun videoDisabled() {
        size = null
        decoderSize = null
        format = format.copy(fps = null)
    }

    fun audioDisabled() {
        format = format.copy(channels = null)
    }

    fun replay(
        frameToken: Long,
        emit: (PlayerEvent) -> Unit,
    ) {
        if (frameToken != token) return
        (size ?: decoderSize)?.let(emit)
        if (!format.isEmpty) emit(format)
    }
}
