package com.hantekllc.iptvrs.host

import android.accessibilityservice.AccessibilityServiceInfo
import android.annotation.SuppressLint
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ActivityInfo
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.database.ContentObserver
import android.hardware.display.DisplayManager
import android.hardware.input.InputManager
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.media.MediaFormat
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.PowerManager
import android.provider.Settings
import android.util.DisplayMetrics
import android.util.Log
import android.view.Display
import android.view.InputDevice
import android.view.MotionEvent
import android.view.View
import android.view.WindowManager
import android.view.accessibility.AccessibilityManager
import androidx.annotation.RequiresApi
import com.longbridge.nsh.NshComponent
import com.longbridge.nsh.NshComponentContext
import java.util.concurrent.Executor

/**
 * Reports the device's form factor, name, connected input and video decoder
 * capacity to the Rust app (`device.rs`) as a `device` event, `{"form",
 * "name", "keyboard", "dpad", "decoders"?}`: on attach and when the display,
 * configuration or input devices change. A display listener also catches
 * fold and display changes that do not reach the view's configuration.
 *
 * Also the accessibility settings that panels hiding by themselves follow,
 * as an `accessibility` event, `{"controls_ms", "text_ms",
 * "switch_access"}`: the timeouts `AccessibilityManager` recommends (the
 * "time to take action" setting) and whether Switch Access runs. They are
 * reported when it attaches, whenever accessibility is switched on or off
 * or its services or timeouts change, and when the window regains the
 * focus (back from the system's settings).
 *
 * It reports what can stop a capture ([CaptureLimits]) as a `limits` event
 * on attach and when the default network or Low Power Standby changes.
 *
 * And the display the window is on, as a `display` event (`DeviceEvent.Display`,
 * typed in `DeviceContract.kt`): its identity, connection, active and
 * supported modes, and the system's frame-rate matching preference. Sent on
 * attach, when a display changes (from Android 16 the listener asks for
 * refresh-rate changes too, which no longer arrive as plain changes) and
 * when the window regains the focus (back from the system's settings,
 * where the preference is set). Its `displayMode` prop ([DeviceProps]) asks
 * the activity's window for a display mode: [DisplayModeHost] executes it
 * and answers with `displayMode` events. Its `landscape` prop goes to the
 * activity's [ScreenOrientation].
 */
internal class DeviceComponent(
    private val context: NshComponentContext,
    private val orientation: ScreenOrientation,
    private val displayModes: DisplayModeHost,
) : NshComponent {
    companion object {
        const val NAME = "tv.device"
    }

    private var reported: Map<String, Any>? = null
    private var lastDimensions: Pair<Int, Int>? = null
    private var reportedAccessibility: Map<String, Any>? = null
    private var limits: Map<String, Any>? = null
    private var reportedDisplay: DeviceEvent.Display? = null
    private val main = Handler(Looper.getMainLooper())
    private val inputs = context.context.getSystemService(InputManager::class.java)
    private val displays = context.context.getSystemService(DisplayManager::class.java)
    private val refreshDevice =
        Runnable {
            if (observer.isAttachedToWindow) {
                report(observer.resources.configuration)
                reportDisplay()
            }
        }
    private val inputChanges =
        object : InputManager.InputDeviceListener {
            override fun onInputDeviceAdded(id: Int) = refreshDeviceSoon()

            override fun onInputDeviceRemoved(id: Int) = refreshDeviceSoon()

            override fun onInputDeviceChanged(id: Int) = refreshDeviceSoon()
        }
    private val displayChanges =
        object : DisplayManager.DisplayListener {
            override fun onDisplayAdded(id: Int) {
                refreshDeviceSoon()
                displayModes.displayChanged(id)
            }

            override fun onDisplayRemoved(id: Int) {
                refreshDeviceSoon()
                displayModes.displayChanged(id)
            }

            override fun onDisplayChanged(id: Int) {
                refreshDeviceSoon()
                displayModes.displayChanged(id)
            }
        }
    private val accessibility = context.context.getSystemService(AccessibilityManager::class.java)
    private val accessibilityChanged = AccessibilityManager.AccessibilityStateChangeListener { reportAccessibilitySoon() }
    private val accessibilitySettings =
        object : ContentObserver(main) {
            override fun onChange(selfChange: Boolean) = reportAccessibilitySoon()
        }
    private val network =
        object : ConnectivityManager.NetworkCallback() {
            override fun onCapabilitiesChanged(
                network: Network,
                capabilities: NetworkCapabilities,
            ) {
                main.post { reportLimits() }
            }

            override fun onLost(network: Network) {
                main.post { reportLimits() }
            }
        }
    private val standby =
        object : BroadcastReceiver() {
            override fun onReceive(
                context: Context,
                intent: Intent,
            ) = reportLimits()
        }

    /** Read once: the codecs do not change while the app runs. */
    private val decoders: Int? by lazy { DeviceSignals.probeDecoders() }
    private val observer =
        object : View(context.context) {
            override fun onAttachedToWindow() {
                super.onAttachedToWindow()
                inputs?.registerInputDeviceListener(inputChanges, main)
                watchDisplays()
                displayModes.attached(::emitDisplayMode)
                report(resources.configuration)
                reportDisplay()
                accessibility?.addAccessibilityStateChangeListener(accessibilityChanged)
                for (name in AccessibilitySignals.SETTINGS) {
                    context.contentResolver.registerContentObserver(
                        Settings.Secure.getUriFor(name),
                        false,
                        accessibilitySettings,
                    )
                }
                reportAccessibility()
                watchLimits(true)
                reportLimits()
            }

            override fun onDetachedFromWindow() {
                inputs?.unregisterInputDeviceListener(inputChanges)
                displays?.unregisterDisplayListener(displayChanges)
                displayModes.listener = null
                accessibility?.removeAccessibilityStateChangeListener(accessibilityChanged)
                context.contentResolver.unregisterContentObserver(accessibilitySettings)
                watchLimits(false)
                // Drop reports queued before detaching.
                main.removeCallbacksAndMessages(null)
                super.onDetachedFromWindow()
            }

            override fun onWindowFocusChanged(hasWindowFocus: Boolean) {
                super.onWindowFocusChanged(hasWindowFocus)
                if (hasWindowFocus) {
                    report(resources.configuration)
                    reportAccessibility()
                    reportDisplay()
                    displayModes.focused()
                }
            }

            override fun onConfigurationChanged(config: Configuration) {
                super.onConfigurationChanged(config)
                report(config)
                reportLimits()
            }
        }.apply {
            importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
            isFocusable = false
        }

    /**
     * Display changes, refresh-rate changes included: from Android 16 a
     * listener registered the old way no longer hears a refresh-rate change.
     */
    private fun watchDisplays() {
        val manager = displays ?: return
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.BAKLAVA) {
            val events =
                DisplayManager.EVENT_TYPE_DISPLAY_ADDED or DisplayManager.EVENT_TYPE_DISPLAY_CHANGED or
                    DisplayManager.EVENT_TYPE_DISPLAY_REMOVED or DisplayManager.EVENT_TYPE_DISPLAY_REFRESH_RATE
            manager.registerDisplayListener(Executor { main.post(it) }, events, displayChanges)
        } else {
            manager.registerDisplayListener(displayChanges, main)
        }
    }

    private fun emitDisplayMode(event: DeviceEvent.DisplayMode) {
        context.emit(event.name, event.data())
    }

    private fun refreshDeviceSoon() {
        main.removeCallbacks(refreshDevice)
        main.post(refreshDevice)
    }

    private fun report(config: Configuration) {
        val host = observer.context
        val leanback = host.packageManager.hasSystemFeature(PackageManager.FEATURE_LEANBACK)
        val tv = DeviceSignals.tv(config.uiMode, leanback)
        val display = DeviceSignals.displaySmallestDp(host, config)
        val keys = DeviceSignals.inputs(inputs, config, tv)
        val form = DeviceSignals.form(tv, display)
        val next =
            buildMap {
                put("form", form)
                put("name", deviceName(host))
                put("directApk", BuildConfig.BUILD_TYPE == "directRelease")
                put("versionCode", BuildConfig.VERSION_CODE)
                put("androidApi", Build.VERSION.SDK_INT)
                put("keyboard", keys.keyboard)
                put("dpad", keys.dpad)
                decoders?.let { put("decoders", it) }
            }
        val dimensions = display to config.smallestScreenWidthDp
        if (next != reported || dimensions != lastDimensions) {
            // The name may hold the user's own: it stays out of the log.
            Log.i("nsh", "iptv device: ${next - "name"} (display ${display}dp, window ${config.smallestScreenWidthDp}dp)")
            lastDimensions = dimensions
        }
        if (next != reported) {
            val formChanged = reported?.get("form") != form
            reported = next
            context.emit("device", next)
            if (formChanged) orientation.phone(form == "phone")
        }
    }

    /** What its user called the device, else its model. */
    private fun deviceName(host: Context): String =
        Settings.Global.getString(host.contentResolver, Settings.Global.DEVICE_NAME)?.takeIf { it.isNotBlank() }
            ?: Build.MODEL

    /**
     * A settings change reaches this observer before `AccessibilityManager`
     * has its new values (seen on the emulator: a timeout or a service
     * switched on read as before), so read now and again once they settled.
     */
    private fun reportAccessibilitySoon() {
        if (!observer.isAttachedToWindow) return
        reportAccessibility()
        main.removeCallbacks(settledReport)
        main.postDelayed(settledReport, AccessibilitySignals.SETTLE_MS)
    }

    private val settledReport = Runnable { reportAccessibility() }

    private fun reportAccessibility() {
        val manager = accessibility ?: return
        val recommended = { flags: Int ->
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) manager.getRecommendedTimeoutMillis(0, flags) else 0
        }
        val services =
            manager
                .getEnabledAccessibilityServiceList(AccessibilityServiceInfo.FEEDBACK_ALL_MASK)
                .mapNotNull { it.id }
        val next =
            mapOf(
                "controls_ms" to recommended(AccessibilitySignals.CONTROLS),
                "text_ms" to recommended(AccessibilitySignals.TEXT),
                "switch_access" to AccessibilitySignals.switchAccess(services),
            )
        if (next != reportedAccessibility) {
            Log.i("nsh", "iptv accessibility: $next")
            reportedAccessibility = next
            context.emit("accessibility", next)
        }
    }

    /** The display the window is on, as a `display` event, when it changed. */
    private fun reportDisplay() {
        if (!observer.isAttachedToWindow) return
        val display = observer.display ?: displays?.getDisplay(Display.DEFAULT_DISPLAY) ?: return
        val next =
            runCatching { displayFacts(display) }
                .onFailure { Log.w("nsh", "iptv display: not read", it) }
                .getOrNull() ?: return
        if (next != reportedDisplay) {
            reportedDisplay = next
            Log.i(
                "nsh",
                "iptv display: ${next.active.width}x${next.active.height}@${next.active.hz} " +
                    "modes=${next.modes.size} connection=${next.connection.wire} " +
                    "preference=${next.preference.wire} identified=${next.identity != null}",
            )
            context.emit(next.name, next.data())
        }
    }

    private fun displayFacts(display: Display): DeviceEvent.Display {
        val modes =
            display.supportedModes.map { mode ->
                val hdr = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) mode.supportedHdrTypes else null
                DisplayFacts.mode(mode, hdr)
            }
        val sink = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) sink(display) else null
        return DeviceEvent.Display(
            identity = sink?.first,
            connection = DisplayConnection.of(sink?.second),
            // The mode's own rate, what the panel runs at: the display's
            // `refreshRate` can be an app's frame-rate override instead.
            active = DisplayFacts.mode(display.mode, null),
            modes = modes,
            preference = preference(),
        )
    }

    /** The sink's identity and connection type from its product info (null fields without one). */
    @RequiresApi(Build.VERSION_CODES.S)
    private fun sink(display: Display): Pair<String?, Int?> {
        val product = display.deviceProductInfo ?: return null to null
        val identity = DisplayFacts.identity(product.manufacturerPnpId, product.productId, product.modelYear, product.name)
        return identity to product.connectionToSinkType
    }

    /** The system's "match content frame rate" setting; `unsupported` before Android 12. */
    private fun preference(): MatchPreference {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S) return MatchPreference.UNSUPPORTED
        val manager = displays ?: return MatchPreference.UNKNOWN
        return MatchPreference.of(manager.matchContentFrameRateUserPreference)
    }

    private fun reportLimits() {
        if (!observer.isAttachedToWindow) return
        val next = CaptureLimits.report(observer.context)
        if (next != limits) {
            limits = next
            Log.i("nsh", "iptv capture limits: $next")
            context.emit("limits", next)
        }
    }

    private fun watchLimits(on: Boolean) {
        val host = observer.context
        try {
            val connectivity = host.getSystemService(ConnectivityManager::class.java)
            if (on) {
                connectivity?.registerDefaultNetworkCallback(network)
                if (Build.VERSION.SDK_INT >= 33) {
                    host.registerReceiver(
                        standby,
                        IntentFilter(PowerManager.ACTION_LOW_POWER_STANDBY_ENABLED_CHANGED),
                        Context.RECEIVER_NOT_EXPORTED,
                    )
                }
            } else {
                connectivity?.unregisterNetworkCallback(network)
                if (Build.VERSION.SDK_INT >= 33) host.unregisterReceiver(standby)
            }
        } catch (_: RuntimeException) {
            // Not registered (or already removed): the report on each
            // attach and configuration change still applies.
        }
    }

    override fun view(): View = observer

    /** A malformed request is no request: nothing is answered. */
    private val props =
        object : DeviceProps {
            override fun displayMode(request: DisplayModeRequest?) {
                request?.let { displayModes.request(it.modeId, it.request) }
            }

            override val orientation = this@DeviceComponent.orientation
        }

    override fun setProp(
        name: String,
        value: Any?,
    ) {
        props.setProp(name, value)
    }
}

/**
 * What [DeviceSignals.orientation] is asked with, kept as each part changes,
 * and the activity's request brought up to date with the answer.
 */
internal class ScreenOrientation(
    private val windowed: () -> Boolean,
    private val current: () -> Int,
    private val request: (Int) -> Unit,
) {
    private var phone = false
    private var tv = false
    private var landscapeAsked = false

    /** The device, as the activity reads it on each configuration change. */
    fun device(
        phone: Boolean,
        tv: Boolean,
    ) {
        this.phone = phone
        this.tv = tv
        apply()
    }

    /** The form factor again, as the device observer reports a change of it. */
    fun phone(phone: Boolean) {
        this.phone = phone
        apply()
    }

    /** The app's `landscape` prop (Sports is on screen). */
    fun landscapeAsked(asked: Boolean) {
        landscapeAsked = asked
        apply()
    }

    private fun apply() {
        val wanted = DeviceSignals.orientation(phone, tv, landscapeAsked, windowed())
        if (current() != wanted) request(wanted)
    }
}

/**
 * The device signals from Android's reports, as `iptv_core::capabilities`
 * names them. The form factor follows the physical display, never the
 * app's window: a tablet's split-screen window is narrower than a phone's
 * screen, and stays a tablet.
 */
internal object DeviceSignals {
    /** A display narrower than this, at its smallest, is a phone's (`FormFactor::PHONE_MAX_DP`). */
    const val PHONE_MAX_DP = 600

    /** A TV: by its UI mode, or by the leanback feature. */
    fun tv(
        uiMode: Int,
        leanback: Boolean,
    ): Boolean = leanback || (uiMode and Configuration.UI_MODE_TYPE_MASK) == Configuration.UI_MODE_TYPE_TELEVISION

    /** `FormFactor::android`: a TV, otherwise a phone or a tablet by the display's smallest width (dp; 0 if unknown). */
    fun form(
        tv: Boolean,
        displaySmallestDp: Int,
    ): String =
        when {
            tv -> "tv"
            phone(displaySmallestDp) -> "phone"
            else -> "tablet"
        }

    fun phone(displaySmallestDp: Int): Boolean = displaySmallestDp in 1 until PHONE_MAX_DP

    /**
     * The orientation the activity asks for. Nothing in multi-window and
     * picture in picture (the window is not the screen) and nothing on a TV.
     * When the app asks for landscape (Sports) every other device asks for it
     * on either side whatever the rotation lock says (a request: Android 16
     * and later ignores it on displays 600 dp and wider); otherwise a phone
     * follows the lock's landscape, and a tablet rotates freely.
     */
    fun orientation(
        phone: Boolean,
        tv: Boolean,
        landscapeAsked: Boolean,
        windowed: Boolean,
    ): Int =
        when {
            windowed || tv -> ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
            landscapeAsked -> ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
            phone -> ActivityInfo.SCREEN_ORIENTATION_USER_LANDSCAPE
            else -> ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
        }

    data class Input(
        val keyboard: Boolean,
        val dpad: Boolean,
    )

    data class KeyDevice(
        val external: Boolean,
        val keyboard: Boolean,
        val dpad: Boolean,
    )

    data class ConfiguredKeys(
        val keyboard: Int,
        val keyboardHidden: Int,
        val navigation: Int,
        val navigationHidden: Int,
    )

    fun inputs(
        manager: InputManager?,
        config: Configuration,
        tv: Boolean,
    ): Input {
        // The enumerated devices are current even while Configuration still
        // describes the keyboard or controller that was just disconnected.
        val devices =
            manager?.inputDeviceIds?.asIterable()?.mapNotNull { id ->
                val device = manager.getInputDevice(id) ?: return@mapNotNull null
                if (device.isVirtual || (Build.VERSION.SDK_INT >= 27 && !device.isEnabled)) {
                    return@mapNotNull null
                }
                val hats =
                    device.getMotionRange(MotionEvent.AXIS_HAT_X) != null &&
                        device.getMotionRange(MotionEvent.AXIS_HAT_Y) != null
                KeyDevice(
                    external = Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q && device.isExternal,
                    keyboard = device.keyboardType == InputDevice.KEYBOARD_TYPE_ALPHABETIC,
                    dpad = dpadSource(device.sources, hats),
                )
            }
        return connectedKeys(
            devices,
            ConfiguredKeys(config.keyboard, config.hardKeyboardHidden, config.navigation, config.navigationHidden),
            tv,
        )
    }

    fun dpadSource(
        sources: Int,
        hats: Boolean,
    ): Boolean {
        val supports = { source: Int -> (sources and source) == source }
        return supports(InputDevice.SOURCE_DPAD) ||
            (hats && (supports(InputDevice.SOURCE_GAMEPAD) || supports(InputDevice.SOURCE_JOYSTICK)))
    }

    fun connectedKeys(
        devices: List<KeyDevice>?,
        config: ConfiguredKeys,
        tv: Boolean,
    ): Input {
        val configuredKeyboard = keyboard(config.keyboard, config.keyboardHidden)
        val configuredDpad = dpad(config.navigation, config.navigationHidden)
        if (devices == null) return Input(configuredKeyboard, configuredDpad)

        // Android also sets the hidden flags when it has classified a class
        // of devices as absent. Ignore those flags for a newly connected
        // device whose type has yet to reach Configuration or is a hat-only pad.
        val keyboardHidden = config.keyboard == Configuration.KEYBOARD_QWERTY && !configuredKeyboard
        val navigationHidden = config.navigation == Configuration.NAVIGATION_DPAD && !configuredDpad
        return Input(
            keyboard = devices.any { it.keyboard && (it.external || !keyboardHidden) },
            // Some TVs expose a permanent D-pad through Configuration.
            dpad = devices.any { it.dpad && (it.external || !navigationHidden) } || (tv && configuredDpad),
        )
    }

    /** What the decoder probe reads of one codec. */
    data class Decoder(
        val encoder: Boolean,
        val hardware: Boolean,
        val avc: Boolean,
        val maxInstances: Int,
        /** Only for protected content (a `.secure` codec): not picked for a clear stream. */
        val secureOnly: Boolean = false,
        /** Another name for a codec listed too (Android 10+): Media3 skips it. */
        val alias: Boolean = false,
    )

    /**
     * The H.264 streams the device decodes in hardware at once: the
     * instance limit of the hardware H.264 decoder the player picks for a
     * clear stream (Media3 takes the first in the codec list's order), or
     * null without one (Media3 then decodes in software, which no instance
     * limit bounds) or when it reports no limit. The app only lowers its
     * two-tile budget by it (`Host::decoder_slots`).
     */
    fun decoders(codecs: List<Decoder>): Int? =
        codecs
            .firstOrNull { !it.encoder && !it.alias && !it.secureOnly && it.hardware && it.avc }
            ?.maxInstances
            ?.takeIf { it > 0 }

    /**
     * [decoders] on this device's codec list; null if any of it cannot be
     * read. Skipping an unreadable codec could lose the one decoder that
     * allows two instances, so the budget is then left as it is.
     */
    fun probeDecoders(): Int? =
        runCatching {
            val codecs =
                MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos.map { info ->
                    // The type as the codec spells it: its capabilities are
                    // looked up by that exact string.
                    val avc = info.supportedTypes.firstOrNull { it.equals(MediaFormat.MIMETYPE_VIDEO_AVC, ignoreCase = true) }
                    val capabilities = if (avc != null && !info.isEncoder) info.getCapabilitiesForType(avc) else null
                    Decoder(
                        encoder = info.isEncoder,
                        hardware = hardware(info),
                        avc = avc != null,
                        maxInstances = capabilities?.maxSupportedInstances ?: 0,
                        secureOnly =
                            capabilities?.isFeatureRequired(MediaCodecInfo.CodecCapabilities.FEATURE_SecurePlayback) == true,
                        alias = Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q && info.isAlias,
                    )
                }
            decoders(codecs)
        }.onFailure { Log.w("nsh", "iptv device: decoder probe failed", it) }
            .getOrNull()

    /** A hardware codec: as Android 10 reports it, before that by the software codecs' names. */
    private fun hardware(info: MediaCodecInfo): Boolean =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            info.isHardwareAccelerated
        } else {
            val name = info.name.lowercase()
            !name.startsWith("omx.google.") && !name.startsWith("c2.android.")
        }

    /** A hardware keyboard with keys for text is attached and not hidden (a folded-away keyboard is). */
    fun keyboard(
        keyboard: Int,
        hidden: Int,
    ): Boolean = keyboard == Configuration.KEYBOARD_QWERTY && hidden != Configuration.HARDKEYBOARDHIDDEN_YES

    /** A D-pad (a remote's, a game pad's) is attached and not hidden. */
    fun dpad(
        navigation: Int,
        hidden: Int,
    ): Boolean = navigation == Configuration.NAVIGATION_DPAD && hidden != Configuration.NAVIGATIONHIDDEN_YES

    /**
     * The smallest width of the physical display in dp: the largest window
     * the system would give the app, whatever its window is now (split
     * screen, a freeform window), at `config`'s density. 0 when it cannot
     * be read.
     */
    fun displaySmallestDp(
        context: Context,
        config: Configuration,
    ): Int {
        val windows = context.getSystemService(WindowManager::class.java) ?: return 0
        // The incoming configuration's density: the resources' can still
        // hold the previous one during `onConfigurationChanged`.
        val density = config.densityDpi / DisplayMetrics.DENSITY_DEFAULT.toFloat()
        if (density <= 0f) return 0
        val (width, height) =
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                val bounds = windows.maximumWindowMetrics.bounds
                bounds.width() to bounds.height()
            } else {
                val metrics = DisplayMetrics()
                @Suppress("DEPRECATION")
                windows.defaultDisplay.getRealMetrics(metrics)
                metrics.widthPixels to metrics.heightPixels
            }
        return (minOf(width, height) / density).toInt()
    }
}

/**
 * What Android's accessibility settings ask of panels that hide by
 * themselves (`device.rs`'s `Recommended` and `assistive`). The content
 * flags are API 29's constants, inlined at compile time and passed only to
 * the API 29 call that reads them.
 */
@SuppressLint("InlinedApi")
internal object AccessibilitySignals {
    /** Panels with controls: the control strip, the card's actions, the play bar. */
    const val CONTROLS = AccessibilityManager.FLAG_CONTENT_CONTROLS or AccessibilityManager.FLAG_CONTENT_TEXT

    /** How long after a change its new values are read again (ms). */
    const val SETTLE_MS = 1_000L

    /** Panels to read: the banner after a channel change, the info card. */
    const val TEXT = AccessibilityManager.FLAG_CONTENT_TEXT or AccessibilityManager.FLAG_CONTENT_ICONS

    /**
     * The secure settings whose change can change a report: the enabled
     * services, and the interactive and non-interactive timeouts behind
     * `getRecommendedTimeoutMillis` (named as `Settings.Secure` keeps them).
     */
    val SETTINGS =
        listOf(
            Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES,
            "accessibility_interactive_ui_timeout_ms",
            "accessibility_non_interactive_ui_timeout_ms",
        )

    /**
     * The class names of the switch services: Google's Switch Access (in
     * the Accessibility Suite, `com.google.android.marvin.talkback`, or
     * its own older package) and Samsung's Universal Switch.
     */
    private val SWITCH_SERVICES = setOf("SwitchAccessService", "UniversalSwitchService")

    /**
     * Whether a switch service runs, by the ids (`package/class`) of the
     * enabled accessibility services. A heuristic: no service property
     * sets a switch service apart, so it matches the services' class names
     * ([SWITCH_SERVICES]) exactly, whatever their package, and nothing
     * else that only contains those words.
     */
    fun switchAccess(serviceIds: List<String>): Boolean =
        serviceIds.any { id ->
            id.substringAfter('/').substringAfterLast('.') in SWITCH_SERVICES
        }
}
