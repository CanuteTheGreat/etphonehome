package com.etphonehome

import java.io.File
import javax.xml.parsers.DocumentBuilderFactory
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.w3c.dom.Element

/**
 * Least privilege: the app asks for exactly this list. A new permission has to be added here on purpose,
 * with the code that needs it, so it cannot arrive unnoticed.
 */
class ManifestPermissionsTest {
    private val manifest: Element = DocumentBuilderFactory.newInstance().newDocumentBuilder()
        .parse(File("src/main/AndroidManifest.xml")).documentElement

    private fun permissions(): Map<String, String> {
        val nodes = manifest.getElementsByTagName("uses-permission")
        return (0 until nodes.length).map { nodes.item(it) as Element }
            .associate { it.getAttribute("android:name").removePrefix("android.permission.") to it.getAttribute("android:maxSdkVersion") }
    }

    @Test fun requestsOnlyThePermissionsTheCodeUses() {
        assertEquals(
            setOf(
                "INTERNET", "ACCESS_NETWORK_STATE", "CHANGE_NETWORK_STATE", // sockets; UpstreamNetworks.requestNetwork
                "BLUETOOTH", "BLUETOOTH_ADMIN", "BLUETOOTH_CONNECT", "BLUETOOTH_ADVERTISE", // RFCOMM server in TetherService
                "FOREGROUND_SERVICE", "FOREGROUND_SERVICE_SPECIAL_USE", "WAKE_LOCK", "POST_NOTIFICATIONS", // TetherService
            ),
            permissions().keys,
        )
    }

    @Test fun legacyBluetoothPermissionsStopAtAndroid11() {
        val p = permissions()
        assertEquals("30", p["BLUETOOTH"])
        assertEquals("30", p["BLUETOOTH_ADMIN"])
    }

    @Test fun backupExcludesTheTetheringTokens() {
        val app = manifest.getElementsByTagName("application").item(0) as Element
        assertEquals("@xml/backup_rules", app.getAttribute("android:fullBackupContent"))
        assertEquals("@xml/data_extraction_rules", app.getAttribute("android:dataExtractionRules"))
        assertTrue(File("src/main/res/xml/data_extraction_rules.xml").readText().contains("etphonehome_tokens.xml"))
    }
}
