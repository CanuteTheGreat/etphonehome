package com.etphonehome.util

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class WifiTextTest {
    private val token = "CvDlGZbNpOr1lye1"

    @Test
    fun tokenAppearsOnceOnScreenNotInTheCommandLine() {
        val info = WifiText.info("192.168.1.5", 8765, token)
        assertEquals(info, 1, info.split(token).size - 1)
        assertTrue(info, info.contains("Auth Token: $token"))
        assertFalse(info, info.contains("--token"))
        assertTrue(info, info.contains("export ETPH_TOKEN=<Auth Token>"))
        assertTrue(info, info.contains("sudo -E etphonehome wifi --host 192.168.1.5 --port 8765"))
        assertTrue(info, info.contains("Windows / macOS"))
        assertTrue(info, info.contains("192.168.1.5:8765"))
    }

    @Test
    fun copiedCommandCarriesTheFullToken() {
        assertEquals("sudo -E etphonehome wifi --host 10.0.0.2 --port 8765", WifiText.desktopCommand("10.0.0.2", 8765))
        assertEquals("sudo -E etphonehome wifi --host 10.0.0.2", WifiText.desktopCommand("10.0.0.2", 8888))
        assertEquals("ETPH_TOKEN=$token sudo -E etphonehome wifi --host 10.0.0.2 --port 8765", WifiText.clipboardCommand("10.0.0.2", 8765, token))
    }

    @Test
    fun shortTokensAreFullyMasked() {
        assertEquals("\u2022\u2022\u2022", WifiText.mask("abc"))
    }

    @Test
    fun encryptionLabelStatesTheStateWhileLocked() {
        assertEquals(WifiText.EncryptionLabel.IDLE, WifiText.encryptionLabel(true, false))
        assertEquals(WifiText.EncryptionLabel.IDLE, WifiText.encryptionLabel(false, false))
        assertEquals(WifiText.EncryptionLabel.LOCKED_ON, WifiText.encryptionLabel(true, true))
        assertEquals(WifiText.EncryptionLabel.LOCKED_OFF, WifiText.encryptionLabel(false, true))
    }
}
