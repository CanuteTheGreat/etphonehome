package com.etphonehome.util

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class PortSettingTest {
    @Test
    fun defaultIs8888() {
        assertEquals(8888, PortSetting.DEFAULT)
        assertEquals(8888, PortSetting.orDefault(null))
    }

    @Test
    fun validPortsAreAccepted() {
        assertEquals(1024, PortSetting.parse("1024"))
        assertEquals(65535, PortSetting.parse("65535"))
        assertEquals(9999, PortSetting.parse(" 9999 "))
        assertEquals(8888, PortSetting.parse("08888"))
        assertNull(PortSetting.error("18889"))
    }

    @Test
    fun malformedAndOutOfRangeAreRefused() {
        val bad = listOf(
            null, "", "   ", "abc", "88 88", "8888.0", "+8888", "-1", "-8888", "0", "80", "1023",
            "65536", "99999", "100000", "123456789012", "٨٨٨٨", "0x22b8", "8888;",
        )
        for (t in bad) {
            assertNull("parse($t)", PortSetting.parse(t))
            assertNotNull("error($t)", PortSetting.error(t))
        }
        assertEquals(PortSetting.ERROR_RANGE, PortSetting.error("70000"))
    }

    @Test
    fun invalidStoredNumbersFallBackToTheDefault() {
        for (p in listOf(-1, 0, 80, 1023, 65536, Int.MAX_VALUE)) {
            assertFalse(PortSetting.isValid(p))
            assertEquals(8888, PortSetting.orDefault(p))
        }
        assertEquals(2234, PortSetting.orDefault(2234))
    }

    @Test
    fun restartIsNeededOnlyWhileRunningOnAnotherPort() {
        assertFalse(PortSetting.restartNeeded(9000, null))
        assertFalse(PortSetting.restartNeeded(9000, 9000))
        assertTrue(PortSetting.restartNeeded(9000, 8888))
        val text = PortSetting.restartText(9000, 8888)
        assertTrue(text, text.contains("9000") && text.contains("8888") && text.contains("Stop"))
    }

    @Test
    fun desktopFlagOnlyForNonDefault() {
        assertEquals("", PortSetting.desktopFlag(8888))
        assertEquals(" --port 9000", PortSetting.desktopFlag(9000))
    }
}
