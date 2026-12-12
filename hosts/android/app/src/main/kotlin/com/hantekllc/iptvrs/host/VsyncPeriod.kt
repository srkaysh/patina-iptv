package com.hantekllc.iptvrs.host

import android.hardware.display.DisplayManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.view.Choreographer
import android.view.Display
import android.view.View

/**
 * The video surface's vsync period, for [FrameGate]. A phone/tablet window
 * may move to another display. Only use the main [Choreographer]'s frame
 * timelines on the default display (API 33+). Otherwise sample the attached
 * display's refresh rate. Sampled on the main
 * thread at [start], whenever the display changes, and every
 * [RESAMPLE_MS]; read from any thread ([periodNs]).
 */
internal class VsyncPeriod(
    private val surface: View,
) {
    companion object {
        const val RESAMPLE_MS = 2_000L

        fun samplePeriod(
            displayId: Int?,
            hz: Float,
            timelineNs: Long,
        ): Long =
            when {
                displayId == null -> 0L
                displayId == Display.DEFAULT_DISPLAY && timelineNs > 0 -> timelineNs
                hz.isFinite() && hz > 0f -> (1_000_000_000.0 / hz).toLong()
                else -> 0L
            }
    }

    /** The period in ns; 0 while unknown. */
    @Volatile var periodNs = 0L
        private set

    private val main = Handler(Looper.getMainLooper())
    private val displays = surface.context.applicationContext.getSystemService(DisplayManager::class.java)
    private var running = false

    private val attachment =
        object : View.OnAttachStateChangeListener {
            override fun onViewAttachedToWindow(v: View) = sample()

            override fun onViewDetachedFromWindow(v: View) {
                periodNs = 0L
            }
        }

    private val listener =
        object : DisplayManager.DisplayListener {
            override fun onDisplayAdded(displayId: Int) {}

            override fun onDisplayRemoved(displayId: Int) = sample()

            override fun onDisplayChanged(displayId: Int) {
                if (displayId == surface.display?.displayId) sample()
            }
        }

    private val resample =
        object : Runnable {
            override fun run() {
                sample()
                main.postDelayed(this, RESAMPLE_MS)
            }
        }

    /** Starts sampling (main thread). */
    fun start() {
        if (running) return
        running = true
        surface.addOnAttachStateChangeListener(attachment)
        displays?.registerDisplayListener(listener, main)
        resample.run()
    }

    /** Stops sampling (main thread). */
    fun stop() {
        if (!running) return
        running = false
        surface.removeOnAttachStateChangeListener(attachment)
        periodNs = 0L
        displays?.unregisterDisplayListener(listener)
        main.removeCallbacks(resample)
        if (Build.VERSION.SDK_INT >= 33) {
            (vsyncCallback as? Choreographer.VsyncCallback)?.let { Choreographer.getInstance().removeVsyncCallback(it) }
        }
    }

    /** The one vsync callback (API 33+), posted once per sample. */
    private val vsyncCallback: Any? =
        if (Build.VERSION.SDK_INT >= 33) {
            Choreographer.VsyncCallback { data ->
                if (!running) return@VsyncCallback
                val timelines = data.frameTimelines
                val spacing =
                    if (timelines.size >= 2) {
                        timelines[1].expectedPresentationTimeNanos - timelines[0].expectedPresentationTimeNanos
                    } else {
                        0L
                    }
                publish(spacing)
            }
        } else {
            null
        }

    private fun publish(timelineNs: Long) {
        // A callback posted on the old display may arrive after a move.
        val display = surface.display?.takeIf { it.isValid }
        periodNs = samplePeriod(display?.displayId, display?.refreshRate ?: 0f, timelineNs)
    }

    private fun sample() {
        if (!running) return
        if (Build.VERSION.SDK_INT < 33 || surface.display?.displayId != Display.DEFAULT_DISPLAY) {
            publish(0L)
            return
        }
        val callback = vsyncCallback as Choreographer.VsyncCallback
        Choreographer.getInstance().run {
            removeVsyncCallback(callback)
            postVsyncCallback(callback)
        }
    }
}
