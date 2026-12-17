package com.hantekllc.iptvrs.host

import android.annotation.SuppressLint
import android.hardware.display.DeviceProductInfo
import android.hardware.display.DisplayManager
import android.view.Display

/*
 * The `tv.device` wire contract on this host, for the display facts and the
 * display-mode request: declared once in Rust
 * (`crates/iptv-player-mpv/src/device.rs`), whose fixtures in
 * `crates/iptv-player-mpv/fixtures` (`device-events.json`,
 * `device-props.json`) hold this side to the same names
 * (`DeviceContractTest`). The older reports (`device`, `accessibility`,
 * `limits`) are read field by field on the Rust side; only their names are
 * shared.
 */

/** How the display reaches the screen: `Connection` in the Rust contract. */
internal enum class DisplayConnection(
    val wire: String,
) {
    DIRECT("direct"),
    INDIRECT("indirect"),
    UNKNOWN("unknown"),
    ;

    companion object {
        /**
         * [DeviceProductInfo.getConnectionToSinkType]: a built-in panel and
         * a sink on the device's own port are direct, one behind another
         * device (a receiver, a switch) is not. The constants are API 31's,
         * inlined; the value only comes from API 31's call.
         */
        @SuppressLint("InlinedApi")
        fun of(sinkType: Int?): DisplayConnection =
            when (sinkType) {
                DeviceProductInfo.CONNECTION_TO_SINK_BUILT_IN, DeviceProductInfo.CONNECTION_TO_SINK_DIRECT -> DIRECT
                DeviceProductInfo.CONNECTION_TO_SINK_TRANSITIVE -> INDIRECT
                else -> UNKNOWN
            }
    }
}

/** The system's "match content frame rate" setting: `MatchPreference` in the Rust contract. */
internal enum class MatchPreference(
    val wire: String,
) {
    NEVER("never"),
    SEAMLESS("seamless"),
    ALWAYS("always"),
    UNKNOWN("unknown"),

    /** Before Android 12, which has no such setting. */
    UNSUPPORTED("unsupported"),
    ;

    companion object {
        /** [DisplayManager.getMatchContentFrameRateUserPreference]'s value (API 31, constants inlined). */
        @SuppressLint("InlinedApi")
        fun of(preference: Int): MatchPreference =
            when (preference) {
                DisplayManager.MATCH_CONTENT_FRAMERATE_NEVER -> NEVER
                DisplayManager.MATCH_CONTENT_FRAMERATE_SEAMLESSS_ONLY -> SEAMLESS
                DisplayManager.MATCH_CONTENT_FRAMERATE_ALWAYS -> ALWAYS
                else -> UNKNOWN
            }
    }
}

/** What became of a `displayMode` request: `ModeState` in the Rust contract. */
internal enum class DisplayModeState(
    val wire: String,
) {
    APPLIED("applied"),
    PENDING("pending"),
    REJECTED("rejected"),
}

/** One display mode; [hdr] is null where the platform does not report it (before Android 14). */
internal data class DisplayModeInfo(
    val id: Int,
    val width: Int,
    val height: Int,
    val hz: Double,
    val hdr: List<String>? = null,
) {
    fun data(): Map<String, Any?> {
        val data = mutableMapOf<String, Any?>("id" to id, "width" to width, "height" to height, "hz" to hz)
        hdr?.let { data["hdr"] = it }
        return data
    }

    companion object {
        /** HdrCapabilities' types as the contract names them; an unknown one is left out. */
        fun hdrName(type: Int): String? =
            when (type) {
                HDR_TYPE_DOLBY_VISION -> "dolbyVision"
                HDR_TYPE_HDR10 -> "hdr10"
                HDR_TYPE_HLG -> "hlg"
                HDR_TYPE_HDR10_PLUS -> "hdr10Plus"
                else -> null
            }

        // `Display.HdrCapabilities`' constants, stable since API 24/29.
        const val HDR_TYPE_DOLBY_VISION = 1
        const val HDR_TYPE_HDR10 = 2
        const val HDR_TYPE_HLG = 3
        const val HDR_TYPE_HDR10_PLUS = 4
    }
}

/**
 * One event of `tv.device` that the Rust contract types: its [name] on the
 * wire and its [data].
 */
internal sealed class DeviceEvent(
    val name: String,
) {
    abstract fun data(): Map<String, Any?>

    /** The display the window is on. */
    data class Display(
        /** The sink's EDID identity (Android 12+); null without one. */
        val identity: String?,
        val connection: DisplayConnection,
        val active: DisplayModeInfo,
        val modes: List<DisplayModeInfo>,
        val preference: MatchPreference,
    ) : DeviceEvent("display") {
        override fun data(): Map<String, Any?> {
            val data =
                mutableMapOf<String, Any?>(
                    "connection" to connection.wire,
                    // The active mode is one of the modes: its HDR types are there.
                    "active" to active.copy(hdr = null).data(),
                    "modes" to modes.map { it.data() },
                    "preference" to preference.wire,
                )
            identity?.let { data["identity"] = it }
            return data
        }
    }

    /** The outcome of request [request]; [active] is the mode active when sent. */
    data class DisplayMode(
        val request: Long,
        val state: DisplayModeState,
        val active: Int?,
    ) : DeviceEvent("displayMode") {
        override fun data(): Map<String, Any?> {
            val data = mutableMapOf<String, Any?>("request" to request, "state" to state.wire)
            active?.let { data["active"] = it }
            return data
        }
    }
}

/** The `displayMode` prop: the mode the app asks for (null: the system's own), and the request's number. */
internal data class DisplayModeRequest(
    val modeId: Int?,
    val request: Long,
) {
    companion object {
        /**
         * The prop's value; null (no request) for anything else: no object,
         * no whole request number, or a mode id that is not a whole number
         * no mode can have. Only an explicit null (or no) `modeId` clears
         * the mode.
         */
        fun from(value: Any?): DisplayModeRequest? {
            val map = value as? Map<*, *> ?: return null
            val request = whole(map["request"])?.takeIf { it >= 0 } ?: return null
            val mode = map["modeId"] ?: return DisplayModeRequest(null, request)
            val id = whole(mode)?.takeIf { it in 0..Int.MAX_VALUE } ?: return null
            return DisplayModeRequest(id.toInt(), request)
        }

        /** A JSON number that is whole and fits a Long; null otherwise. */
        private fun whole(value: Any?): Long? =
            when (value) {
                is Int -> value.toLong()
                is Long -> value
                is Number -> value.toDouble().takeIf { it % 1.0 == 0.0 && it in -9.0E18..9.0E18 }?.toLong()
                else -> null
            }
    }
}

/**
 * The props of `tv.device`, one typed setter each; [setProp] is the only
 * place their names are matched. False for a name the contract does not have.
 */
internal interface DeviceProps {
    fun displayMode(request: DisplayModeRequest?)

    /** Where the app's request for landscape, and its release, go. */
    val orientation: ScreenOrientation

    fun setProp(
        name: String,
        value: Any?,
    ): Boolean {
        when (name) {
            "displayMode" -> displayMode(DisplayModeRequest.from(value))
            "landscape" -> orientation.landscapeAsked(value == true)
            else -> return false
        }
        return true
    }
}

/** The `display` facts of an Android display. */
internal object DisplayFacts {
    /** The sink's identity from its product info: maker, product, year, name. Null without one. */
    fun identity(
        pnpId: String?,
        productId: String?,
        year: Int,
        name: String?,
    ): String? {
        val parts = listOf(pnpId.orEmpty(), productId.orEmpty(), year.takeIf { it > 0 }?.toString().orEmpty(), name.orEmpty())
        return if (parts.all { it.isEmpty() }) null else parts.joinToString(":")
    }

    fun mode(
        mode: Display.Mode,
        hdrTypes: IntArray?,
    ): DisplayModeInfo =
        DisplayModeInfo(
            id = mode.modeId,
            width = mode.physicalWidth,
            height = mode.physicalHeight,
            hz = mode.refreshRate.toDouble(),
            hdr = hdrTypes?.toList()?.mapNotNull { DisplayModeInfo.hdrName(it) }?.distinct(),
        )
}
