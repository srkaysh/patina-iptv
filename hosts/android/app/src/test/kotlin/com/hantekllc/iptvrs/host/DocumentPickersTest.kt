package com.hantekllc.iptvrs.host

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.Date
import java.util.TimeZone

class DocumentPickersTest {
    @Test fun noResolvingActivityIsNoPicker() {
        assertFalse(DocumentPickers.usable(emptyList()))
        assertFalse(DocumentPickers.usable(listOf(null)))
    }

    @Test fun theTvFrameworkStubsAreNoPicker() {
        assertFalse(DocumentPickers.usable(listOf("com.android.tv.frameworkpackagestubs")))
        assertFalse(DocumentPickers.usable(listOf("com.android.frameworkpackagestubs")))
        assertFalse(DocumentPickers.usable(listOf("com.android.tv.frameworkpackagestubs", null)))
    }

    @Test fun anyOtherResolvingPackageIsAPicker() {
        assertTrue(DocumentPickers.usable(listOf("com.android.documentsui")))
        assertTrue(DocumentPickers.usable(listOf("com.android.tv.frameworkpackagestubs", "com.example.files")))
    }

    @Test fun theLaunchSkipsTheStubForTheBestRealPicker() {
        assertEquals(
            "com.example.files",
            DocumentPickers.choose(
                listOf("com.android.tv.frameworkpackagestubs", null, "com.example.files", "com.example.other"),
            ),
        )
        assertNull(DocumentPickers.choose(listOf("com.android.tv.frameworkpackagestubs")))
    }

    @Test fun aDisplayNameKeepsOnlyItsFileName() {
        assertEquals("list.m3u", DocumentPickers.basename("list.m3u"))
        assertEquals("家庭.m3u8", DocumentPickers.basename("/generated/path/家庭.m3u8"))
        assertEquals("list.m3u", DocumentPickers.basename("C:\\generated\\list.m3u"))
        assertNull(DocumentPickers.basename(null))
        assertNull(DocumentPickers.basename("/generated/"))
        assertNull(DocumentPickers.basename("  "))
    }

    @Test fun aLongDisplayNameNeverEndsInHalfASurrogatePair() {
        assertEquals(255, DocumentPickers.basename("a".repeat(300))!!.length)
        val name = DocumentPickers.basename("a".repeat(254) + "\uD83D\uDCFA.m3u")!!
        assertEquals("a".repeat(254), name)
    }

    @Test fun defaultBackupTitleUsesDateTimeAndPtnExtension() {
        val instant = Date(1_700_000_000_000L)
        assertEquals(
            "Patina-20231114-221320.ptn",
            DocumentPickers.defaultBackupTitle(instant, TimeZone.getTimeZone("UTC")),
        )
        assertEquals(
            "Patina-20231114-171320.ptn",
            DocumentPickers.defaultBackupTitle(instant, TimeZone.getTimeZone("GMT-05:00")),
        )
        assertEquals(
            "Patina-20231115-011320.ptn",
            DocumentPickers.defaultBackupTitle(instant, TimeZone.getTimeZone("GMT+03:00")),
        )
        assertEquals(
            "Patina.ptn",
            DocumentPickers.defaultBackupTitle(Date(0L), TimeZone.getTimeZone("UTC")),
        )
        assertEquals(
            "Patina.ptn",
            DocumentPickers.defaultBackupTitle(Date(0L), TimeZone.getTimeZone("GMT-05:00")),
        )
        assertEquals(
            "Patina.ptn",
            DocumentPickers.defaultBackupTitle(Date(-1_000L), TimeZone.getTimeZone("UTC")),
        )
    }
}
