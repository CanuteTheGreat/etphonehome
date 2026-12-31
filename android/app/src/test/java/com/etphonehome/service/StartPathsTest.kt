package com.etphonehome.service

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File

/**
 * Every place that starts TetherService must take its port from the one saved setting
 * (TetherService.startIntent -> Settings.port). Reads the sources, like ManifestPermissionsTest
 * reads the manifest; the real intents are exercised by the emulator test.
 */
class StartPathsTest {
    private fun src(name: String): String {
        val dirs = listOf("src/main/java/com/etphonehome", "app/src/main/java/com/etphonehome")
        val f = dirs.map { File(it, name) }.first { it.exists() }
        return f.readText()
    }

    @Test
    fun everyStartPathUsesTheSharedIntent() {
        for (name in listOf("MainActivity.kt", "AutoStartActivity.kt", "AccessoryActivity.kt")) {
            val s = src(name)
            assertTrue("$name must build its start intent with TetherService.startIntent", s.contains("TetherService.startIntent("))
            assertFalse("$name must not hard-code the port", s.contains("DEFAULT_PORT"))
            assertFalse("$name must not build the start extras itself", s.contains("EXTRA_PORT"))
        }
    }

    @Test
    fun onlyTheServiceHelperPutsThePortExtra() {
        val s = src("service/TetherService.kt")
        assertEquals(1, Regex("""putExtra\(EXTRA_PORT""").findAll(s).count())
        assertTrue(s.contains("Settings.port(context)"))
        assertFalse("the service must not default to a fixed number", s.contains("getIntExtra(EXTRA_PORT, DEFAULT_PORT)"))
    }

    @Test
    fun mainScreenShowsTheSavedPortNotTheDefault() {
        val s = src("MainActivity.kt")
        assertTrue(s.contains("WifiText.info(wifiIp, Settings.port(this), token)"))
        assertTrue(s.contains("WifiText.clipboardCommand(wifiIp, Settings.port(this), token)"))
    }
}
