package com.longbridge.nsh

import android.content.pm.ActivityInfo
import com.hantekllc.iptvrs.host.DeviceEvent
import com.hantekllc.iptvrs.host.DeviceProps
import com.hantekllc.iptvrs.host.DisplayConnection
import com.hantekllc.iptvrs.host.DisplayFacts
import com.hantekllc.iptvrs.host.DisplayModeInfo
import com.hantekllc.iptvrs.host.DisplayModeRequest
import com.hantekllc.iptvrs.host.DisplayModeState
import com.hantekllc.iptvrs.host.MatchPreference
import com.hantekllc.iptvrs.host.ScreenOrientation
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File

/**
 * This host's side of the `tv.device` contract against the fixtures the Rust
 * contract reads and writes exactly (`crates/iptv-player-mpv/fixtures`,
 * `device.rs`).
 */
class DeviceContractTest {
    private fun fixture(name: String): Any? = Json.parse(File("../../../crates/iptv-player-mpv/fixtures/$name").readText())

    /** JSON as the Rust decoder tells it apart: any number is a number, a null field a missing one. */
    private fun canon(value: Any?): Any? =
        when (value) {
            is Map<*, *> -> value.filterValues { it != null }.mapValues { canon(it.value) }
            is List<*> -> value.map { canon(it) }
            is Number -> value.toDouble()
            else -> value
        }

    private val hz2997 = 29.970029830932617
    private val hz5994 = 59.940059661865234

    private fun mode(
        id: Int,
        width: Int,
        height: Int,
        hz: Double,
        hdr: List<String>? = null,
    ) = DisplayModeInfo(id, width, height, hz, hdr)

    /** Each fixture event is what this host's typed event of the same value emits, in order. */
    @Test fun everyFixtureEventIsWhatTheHostEmits() {
        val hdr = listOf("hdr10", "hlg")
        val single = { id: Int, hz: Double -> listOf(mode(id, 1920, 1080, hz)) }
        val events: List<DeviceEvent> =
            listOf(
                DeviceEvent.Display(
                    identity = "SYN:0001:2024",
                    connection = DisplayConnection.DIRECT,
                    // The active mode's HDR types are its entry's in the modes.
                    active = mode(1, 3840, 2160, hz2997, hdr),
                    modes =
                        listOf(
                            mode(1, 3840, 2160, hz2997, hdr),
                            mode(2, 3840, 2160, 50.0, hdr),
                            mode(3, 3840, 2160, hz5994, listOf("hdr10", "hlg", "dolbyVision")),
                            mode(4, 3840, 2160, 60.0, listOf("hdr10Plus")),
                            mode(5, 1920, 1080, 60.0, emptyList()),
                        ),
                    preference = MatchPreference.SEAMLESS,
                ),
                DeviceEvent.Display(
                    null,
                    DisplayConnection.UNKNOWN,
                    mode(7, 1920, 1080, 60.0),
                    single(7, 60.0),
                    MatchPreference.UNSUPPORTED,
                ),
                DeviceEvent.Display(
                    "SYN:0002:2023",
                    DisplayConnection.INDIRECT,
                    mode(2, 1920, 1080, 50.0),
                    single(2, 50.0),
                    MatchPreference.NEVER,
                ),
                DeviceEvent.Display(
                    "SYN:0003:2022",
                    DisplayConnection.DIRECT,
                    mode(1, 1920, 1080, 60.0),
                    single(1, 60.0),
                    MatchPreference.ALWAYS,
                ),
                DeviceEvent.Display(null, DisplayConnection.UNKNOWN, mode(1, 1920, 1080, 60.0), single(1, 60.0), MatchPreference.UNKNOWN),
                DeviceEvent.DisplayMode(7L, DisplayModeState.APPLIED, 3),
                DeviceEvent.DisplayMode(8L, DisplayModeState.PENDING, 1),
                DeviceEvent.DisplayMode(9L, DisplayModeState.REJECTED, null),
            )
        val fixture = fixture("device-events.json") as List<*>
        assertEquals(fixture.size, events.size)
        for ((index, event) in events.withIndex()) {
            val entry = fixture[index] as Map<*, *>
            assertEquals(setOf("name", "data"), entry.keys)
            assertEquals("event $index", entry["name"], event.name)
            assertEquals("event $index (${event.name})", canon(entry["data"]), canon(event.data()))
        }
        val displays = events.filterIsInstance<DeviceEvent.Display>()
        assertEquals(DisplayConnection.entries.toSet(), displays.map { it.connection }.toSet())
        assertEquals(MatchPreference.entries.toSet(), displays.map { it.preference }.toSet())
        assertEquals(
            DisplayModeState.entries.toSet(),
            events.filterIsInstance<DeviceEvent.DisplayMode>().map { it.state }.toSet(),
        )
        val named = (1..4).mapNotNull { DisplayModeInfo.hdrName(it) }.toSet()
        assertEquals(named, displays.flatMap { d -> d.modes.flatMap { it.hdr.orEmpty() } }.toSet())
    }

    /** What each setter was given, by prop. */
    private class Seen : DeviceProps {
        val props = linkedMapOf<String, Any?>()

        override fun displayMode(request: DisplayModeRequest?) {
            assertFalse("displayMode was set twice", "displayMode" in props)
            props["displayMode"] = request
        }

        val orientations = mutableListOf<Int>()
        private var requested = ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
        override val orientation =
            ScreenOrientation(
                windowed = { false },
                current = { requested },
                request = {
                    requested = it
                    orientations.add(it)
                },
            )
    }

    @Test fun aFalseLandscapePropGivesTheOrientationBack() {
        val seen = Seen()
        assertTrue(seen.setProp("landscape", true))
        assertTrue(seen.setProp("landscape", false))
        assertEquals(
            listOf(ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE, ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED),
            seen.orientations,
        )
    }

    @Test fun everyFixturePropReachesItsSetterWithItsValue() {
        val seen = Seen()
        for ((name, value) in fixture("device-props.json") as Map<*, *>) {
            assertTrue("the host has no prop named $name", seen.setProp(name as String, value))
        }
        assertEquals(mapOf<String, Any?>("displayMode" to DisplayModeRequest(3, 7L)), seen.props)
        assertEquals(listOf(ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE), seen.orientations)
        assertEquals(
            setOf("modeId", "request"),
            ((fixture("device-props.json") as Map<*, *>)["displayMode"] as Map<*, *>).keys,
        )
    }

    /** No mode is the system's own choice; a value without a request number is no request. */
    @Test fun aClearedOrMistypedRequestIsRead() {
        assertEquals(DisplayModeRequest(null, 4L), DisplayModeRequest.from(mapOf("modeId" to null, "request" to 4)))
        assertEquals(DisplayModeRequest(null, 4L), DisplayModeRequest.from(mapOf("request" to 4)))
        assertNull(DisplayModeRequest.from(mapOf("modeId" to 3)))
        assertNull(DisplayModeRequest.from(mapOf("modeId" to 3, "request" to -1)))
        // A mode id or a request that is not a whole number in range is no request, never a clear.
        assertNull(DisplayModeRequest.from(mapOf("modeId" to -1, "request" to 4)))
        assertNull(DisplayModeRequest.from(mapOf("modeId" to 2_147_483_648L, "request" to 4)))
        assertNull(DisplayModeRequest.from(mapOf("modeId" to 1.5, "request" to 4)))
        assertNull(DisplayModeRequest.from(mapOf("modeId" to "3", "request" to 4)))
        assertNull(DisplayModeRequest.from(mapOf("modeId" to 3, "request" to 4.5)))
        assertEquals(DisplayModeRequest(3, 4L), DisplayModeRequest.from(mapOf("modeId" to 3.0, "request" to 4L)))
        assertNull(DisplayModeRequest.from(null))
        assertNull(DisplayModeRequest.from(listOf(1)))
        assertFalse(Seen().setProp("source", null))
    }

    /** The platform's values as the contract names them. */
    @Test fun platformValuesMapToTheContract() {
        assertEquals(DisplayConnection.DIRECT, DisplayConnection.of(1))
        assertEquals(DisplayConnection.DIRECT, DisplayConnection.of(2))
        assertEquals(DisplayConnection.INDIRECT, DisplayConnection.of(3))
        assertEquals(DisplayConnection.UNKNOWN, DisplayConnection.of(0))
        assertEquals(DisplayConnection.UNKNOWN, DisplayConnection.of(null))
        assertEquals(MatchPreference.NEVER, MatchPreference.of(0))
        assertEquals(MatchPreference.SEAMLESS, MatchPreference.of(1))
        assertEquals(MatchPreference.ALWAYS, MatchPreference.of(2))
        assertEquals(MatchPreference.UNKNOWN, MatchPreference.of(-1))
        assertEquals("dolbyVision", DisplayModeInfo.hdrName(1))
        assertEquals("hdr10", DisplayModeInfo.hdrName(2))
        assertEquals("hlg", DisplayModeInfo.hdrName(3))
        assertEquals("hdr10Plus", DisplayModeInfo.hdrName(4))
        assertNull(DisplayModeInfo.hdrName(5))
        assertEquals("SYN:5B09:2021:SYN TV", DisplayFacts.identity("SYN", "5B09", 2021, "SYN TV"))
        assertEquals("SYN:5B09::", DisplayFacts.identity("SYN", "5B09", -1, null))
        assertNull(DisplayFacts.identity(null, null, 0, ""))
    }
}
