package com.hantekllc.iptvrs.host

import androidx.media3.common.Tracks
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Test

class PlayerTracksTokenTest {
    @Test
    fun sourceTokenAcceptsNonNegativeMediaIds() {
        assertEquals(0L, PlayerTracks.sourceToken("0"))
        assertEquals(42L, PlayerTracks.sourceToken("42"))
        assertNull(PlayerTracks.sourceToken(null))
        assertNull(PlayerTracks.sourceToken(""))
        assertNull(PlayerTracks.sourceToken("-7"))
        assertNull(PlayerTracks.sourceToken("not-a-token"))
    }

    @Test
    fun tracksEventSerializesTokenWhenPresentAndOmitsWhenNull() {
        val zero = PlayerTracks.event(Tracks.EMPTY, PlayerTracks.Choice(), token = 0L)
        assertEquals(0L, zero.token)
        assertEquals(0L, zero.data()["token"])

        val tagged = PlayerTracks.event(Tracks.EMPTY, PlayerTracks.Choice(), token = 9L)
        assertEquals(9L, tagged.token)
        assertEquals(9L, tagged.data()["token"])

        val untagged = PlayerTracks.event(Tracks.EMPTY, PlayerTracks.Choice())
        assertNull(untagged.token)
        assertFalse(untagged.data().containsKey("token"))
    }
}
