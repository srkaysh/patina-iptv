package com.hantekllc.iptvrs.host

import android.content.pm.ActivityInfo
import android.content.res.Configuration
import android.view.InputDevice
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class DeviceSignalsTest {
    @Test
    fun aTvIsATvWhateverItsDisplay() {
        val television = Configuration.UI_MODE_TYPE_TELEVISION or Configuration.UI_MODE_NIGHT_YES
        assertTrue(DeviceSignals.tv(television, leanback = false))
        assertTrue(DeviceSignals.tv(Configuration.UI_MODE_TYPE_NORMAL, leanback = true))
        assertFalse(DeviceSignals.tv(Configuration.UI_MODE_TYPE_NORMAL, leanback = false))
        assertEquals("tv", DeviceSignals.form(tv = true, displaySmallestDp = 360))
    }

    @Test
    fun sportsAsksForLandscapeOnEveryDeviceThatTurnsAndAPhoneKeepsItsOwn() {
        val unspecified = ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
        val sensor = ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
        val user = ActivityInfo.SCREEN_ORIENTATION_USER_LANDSCAPE

        fun want(
            phone: Boolean,
            tv: Boolean = false,
            asked: Boolean = false,
            windowed: Boolean = false,
        ) = DeviceSignals.orientation(phone, tv, asked, windowed)
        // Asked: a phone and a tablet both hold landscape on either side, past the rotation lock.
        assertEquals(sensor, want(phone = true, asked = true))
        assertEquals(sensor, want(phone = false, asked = true))
        // Not asked: a phone follows the lock's landscape, a tablet rotates freely.
        assertEquals(user, want(phone = true))
        assertEquals(unspecified, want(phone = false))
        // Windows that are not the screen, and TVs, are left alone.
        assertEquals(unspecified, want(phone = true, asked = true, windowed = true))
        assertEquals(unspecified, want(phone = false, asked = true, windowed = true))
        assertEquals(unspecified, want(phone = false, tv = true, asked = true))
    }

    @Test
    fun theOrientationRequestFollowsTheDeviceTheWindowAndTheAppsAsk() {
        var windowed = false
        var requested = ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
        var requests = 0
        val orientation =
            ScreenOrientation(
                windowed = { windowed },
                current = { requested },
                request = {
                    requested = it
                    requests++
                },
            )

        fun expect(wanted: Int) = assertEquals(wanted, requested)
        orientation.device(phone = false, tv = false)
        expect(ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED)
        assertEquals("nothing to change", 0, requests)
        orientation.landscapeAsked(true)
        expect(ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE)
        // Split screen leaves the window alone; the whole screen asks again.
        windowed = true
        orientation.device(phone = false, tv = false)
        expect(ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED)
        windowed = false
        orientation.device(phone = false, tv = false)
        expect(ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE)
        // Released: a tablet rotates freely, and a phone keeps its own landscape.
        orientation.landscapeAsked(false)
        expect(ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED)
        orientation.device(phone = true, tv = false)
        expect(ActivityInfo.SCREEN_ORIENTATION_USER_LANDSCAPE)
        // The observer's later report of the form counts too.
        orientation.phone(false)
        expect(ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED)
        orientation.phone(true)
        expect(ActivityInfo.SCREEN_ORIENTATION_USER_LANDSCAPE)
        // A TV is never asked to turn.
        orientation.device(phone = false, tv = true)
        orientation.landscapeAsked(true)
        expect(ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED)
    }

    @Test
    fun phonesAndTabletsAreClassedByTheDisplayNotTheWindow() {
        // The display's smallest width is passed, never the window's: a
        // tablet's 400 dp split-screen window still reports its 800 dp display.
        assertEquals("phone", DeviceSignals.form(tv = false, displaySmallestDp = 360))
        assertEquals("phone", DeviceSignals.form(tv = false, displaySmallestDp = 599))
        assertEquals("tablet", DeviceSignals.form(tv = false, displaySmallestDp = 600))
        assertEquals("tablet", DeviceSignals.form(tv = false, displaySmallestDp = 800))
        assertEquals("tablet", DeviceSignals.form(tv = false, displaySmallestDp = 0))
    }

    @Test
    fun theDecoderProbeReadsTheHardwareH264DecoderThePlayerPicks() {
        fun codec(
            encoder: Boolean = false,
            hardware: Boolean = true,
            avc: Boolean = true,
            max: Int,
            secureOnly: Boolean = false,
            alias: Boolean = false,
        ) = DeviceSignals.Decoder(encoder, hardware, avc, max, secureOnly, alias)
        assertEquals(null, DeviceSignals.decoders(emptyList()))
        // Software decoders and encoders do not bound the tiles.
        assertEquals(null, DeviceSignals.decoders(listOf(codec(hardware = false, max = 32), codec(encoder = true, max = 1))))
        assertEquals(1, DeviceSignals.decoders(listOf(codec(hardware = false, max = 32), codec(max = 1))))
        // The first one listed is picked, not the one with the most.
        assertEquals(2, DeviceSignals.decoders(listOf(codec(avc = false, max = 64), codec(max = 2), codec(max = 16))))
        // A secure-only decoder or an alias is never picked for a clear stream.
        assertEquals(8, DeviceSignals.decoders(listOf(codec(max = 1, secureOnly = true), codec(max = 1, alias = true), codec(max = 8))))
        // A decoder that reports no limit leaves the budget as it is.
        assertEquals(null, DeviceSignals.decoders(listOf(codec(max = 0), codec(max = 1))))
    }

    @Test
    fun aKeyboardOrDPadCountsOnlyWhileAttachedAndShown() {
        assertTrue(DeviceSignals.keyboard(Configuration.KEYBOARD_QWERTY, Configuration.HARDKEYBOARDHIDDEN_NO))
        assertFalse(DeviceSignals.keyboard(Configuration.KEYBOARD_QWERTY, Configuration.HARDKEYBOARDHIDDEN_YES))
        assertFalse(DeviceSignals.keyboard(Configuration.KEYBOARD_NOKEYS, Configuration.HARDKEYBOARDHIDDEN_NO))
        assertFalse(DeviceSignals.keyboard(Configuration.KEYBOARD_12KEY, Configuration.HARDKEYBOARDHIDDEN_NO))
        assertTrue(DeviceSignals.dpad(Configuration.NAVIGATION_DPAD, Configuration.NAVIGATIONHIDDEN_NO))
        assertFalse(DeviceSignals.dpad(Configuration.NAVIGATION_DPAD, Configuration.NAVIGATIONHIDDEN_YES))
        assertFalse(DeviceSignals.dpad(Configuration.NAVIGATION_NONAV, Configuration.NAVIGATIONHIDDEN_NO))
    }

    @Test
    fun connectedDevicesCanReportBothKeyboardAndDpad() {
        val keyboard = DeviceSignals.KeyDevice(external = false, keyboard = true, dpad = false)
        val pad = DeviceSignals.KeyDevice(external = true, keyboard = false, dpad = true)
        val config =
            DeviceSignals.ConfiguredKeys(
                Configuration.KEYBOARD_QWERTY,
                Configuration.HARDKEYBOARDHIDDEN_NO,
                Configuration.NAVIGATION_DPAD,
                Configuration.NAVIGATIONHIDDEN_YES,
            )
        val hidden = config.copy(keyboardHidden = Configuration.HARDKEYBOARDHIDDEN_YES)
        assertEquals(DeviceSignals.Input(true, true), DeviceSignals.connectedKeys(listOf(keyboard, pad), config, tv = false))
        assertEquals(DeviceSignals.Input(false, true), DeviceSignals.connectedKeys(listOf(keyboard, pad), hidden, tv = false))
        assertEquals(DeviceSignals.Input(true, false), DeviceSignals.connectedKeys(listOf(keyboard), config, tv = false))
        assertEquals(DeviceSignals.Input(false, false), DeviceSignals.connectedKeys(emptyList(), config, tv = false))
    }

    @Test
    fun staleConfigurationDoesNotMaskNewlyConnectedKeysOnOlderAndroid() {
        val keyboard = DeviceSignals.KeyDevice(external = false, keyboard = true, dpad = false)
        val pad = DeviceSignals.KeyDevice(external = false, keyboard = false, dpad = true)
        val absent =
            DeviceSignals.ConfiguredKeys(
                Configuration.KEYBOARD_NOKEYS,
                Configuration.HARDKEYBOARDHIDDEN_YES,
                Configuration.NAVIGATION_NONAV,
                Configuration.NAVIGATIONHIDDEN_YES,
            )
        val present =
            DeviceSignals.ConfiguredKeys(
                Configuration.KEYBOARD_QWERTY,
                Configuration.HARDKEYBOARDHIDDEN_NO,
                Configuration.NAVIGATION_DPAD,
                Configuration.NAVIGATIONHIDDEN_NO,
            )
        assertEquals(DeviceSignals.Input(true, true), DeviceSignals.connectedKeys(listOf(keyboard, pad), absent, tv = false))
        assertEquals(DeviceSignals.Input(false, false), DeviceSignals.connectedKeys(emptyList(), present, tv = false))
        assertEquals(DeviceSignals.Input(false, true), DeviceSignals.connectedKeys(emptyList(), present, tv = true))
        assertEquals(DeviceSignals.Input(true, true), DeviceSignals.connectedKeys(null, present, tv = false))
    }

    @Test
    fun hatAxesCountOnControllersButTrackballsAndAnalogSticksAloneDoNot() {
        assertTrue(DeviceSignals.dpadSource(InputDevice.SOURCE_DPAD or InputDevice.SOURCE_TRACKBALL, hats = false))
        assertTrue(DeviceSignals.dpadSource(InputDevice.SOURCE_GAMEPAD or InputDevice.SOURCE_JOYSTICK, hats = true))
        assertFalse(DeviceSignals.dpadSource(InputDevice.SOURCE_GAMEPAD or InputDevice.SOURCE_JOYSTICK, hats = false))
        assertFalse(DeviceSignals.dpadSource(InputDevice.SOURCE_TRACKBALL, hats = true))
    }

    @Test
    fun switchServicesAreToldFromOtherAccessibilityServices() {
        assertTrue(
            AccessibilitySignals.switchAccess(
                listOf("com.google.android.marvin.talkback/com.google.android.accessibility.switchaccess.SwitchAccessService"),
            ),
        )
        assertTrue(
            AccessibilitySignals.switchAccess(
                listOf("com.samsung.accessibility/.universalswitch.UniversalSwitchService"),
            ),
        )
        assertTrue(
            AccessibilitySignals.switchAccess(
                listOf("com.google.android.accessibility.switchaccess/com.android.switchaccess.SwitchAccessService"),
            ),
        )
        // A screen reader alone, a password manager, a lookalike, or nothing.
        assertFalse(
            AccessibilitySignals.switchAccess(
                listOf(
                    "com.google.android.marvin.talkback/com.google.android.marvin.talkback.TalkBackService",
                    "org.example.passwords/.AutofillAccessibilityService",
                    "org.example.switchaccessibility/.ReaderService",
                    "org.example.reader/.SwitchAccessServiceHelper",
                ),
            ),
        )
        assertFalse(AccessibilitySignals.switchAccess(emptyList()))
    }
}
