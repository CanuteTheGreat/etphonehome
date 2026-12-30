package com.etphonehome.util

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class BluetoothTextTest {

    @Test
    fun commandUsesThePhoneNameNeverTheHiddenAddress() {
        val info = BluetoothText.info("Galaxy Note20 Ultra 5G", "CvDlGZbNpOr1lye1")
        assertFalse(info, info.contains(BluetoothText.HIDDEN_ADDRESS))
        assertTrue(
            info,
            info.contains("sudo -E etphonehome bluetooth --address \"Galaxy Note20 Ultra 5G\""),
        )
        assertFalse(info, info.contains("--token"))
        assertEquals(info, 1, info.split("CvDlGZbNpOr1lye1").size - 1)
    }

    @Test
    fun quotesInTheNameAreEscapedForTheShell() {
        assertEquals(
            "sudo -E etphonehome bluetooth --address \"Bob\\\"s phone\"",
            BluetoothText.desktopCommand("Bob\"s phone"),
        )
        assertEquals(
            "ETPH_TOKEN=T sudo -E etphonehome bluetooth --address \"Bob\\\"s phone\"",
            BluetoothText.clipboardCommand("Bob\"s phone", "T"),
        )
    }

    @Test
    fun missingNameGivesAPlaceholderNotAnEmptyArgument() {
        val cmd = BluetoothText.desktopCommand(null)
        assertTrue(cmd, cmd.contains("\"<phone name or address>\""))
    }
}
