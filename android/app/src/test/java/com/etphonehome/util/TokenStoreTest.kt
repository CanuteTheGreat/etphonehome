package com.etphonehome.util

import android.content.SharedPreferences
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

/** Token persistence without a device: a fake vault and an in-memory SharedPreferences. */
class TokenStoreTest {

    private class FakeVault(var broken: Boolean = false, var lost: Boolean = false) : TokenVault {
        override fun seal(plain: String, aad: String): String {
            if (broken) throw java.security.GeneralSecurityException("keystore down")
            return "v1:" + plain.reversed() + "|" + aad
        }
        override fun open(sealed: String, aad: String): String? {
            if (lost || !sealed.endsWith("|$aad")) return null
            return sealed.removePrefix("v1:").removeSuffix("|$aad").reversed()
        }
    }

    private class MemPrefs : SharedPreferences {
        val m = HashMap<String, String>()
        override fun getAll(): MutableMap<String, *> = m
        override fun getString(key: String, defValue: String?): String? = m[key] ?: defValue
        override fun getStringSet(key: String, defValues: MutableSet<String>?): MutableSet<String>? = defValues
        override fun getInt(key: String, defValue: Int) = defValue
        override fun getLong(key: String, defValue: Long) = defValue
        override fun getFloat(key: String, defValue: Float) = defValue
        override fun getBoolean(key: String, defValue: Boolean) = defValue
        override fun contains(key: String) = m.containsKey(key)
        override fun registerOnSharedPreferenceChangeListener(listener: SharedPreferences.OnSharedPreferenceChangeListener) {}
        override fun unregisterOnSharedPreferenceChangeListener(listener: SharedPreferences.OnSharedPreferenceChangeListener) {}
        override fun edit(): SharedPreferences.Editor = object : SharedPreferences.Editor {
            val puts = HashMap<String, String>()
            val removes = HashSet<String>()
            var clear = false
            override fun putString(key: String, value: String?) = apply { if (value == null) removes += key else puts[key] = value }
            override fun remove(key: String) = apply { removes += key }
            override fun clear() = apply { clear = true }
            override fun commit(): Boolean {
                if (clear) m.clear()
                removes.forEach { m.remove(it) }
                m.putAll(puts)
                return true
            }
            override fun apply() { commit() }
            override fun putStringSet(key: String, values: MutableSet<String>?) = this
            override fun putInt(key: String, value: Int) = this
            override fun putLong(key: String, value: Long) = this
            override fun putFloat(key: String, value: Float) = this
            override fun putBoolean(key: String, value: Boolean) = this
        }
    }

    @Test
    fun newTokenIsStoredOnlySealed() {
        val p = MemPrefs()
        val t = TokenStore(p, FakeVault()).getOrCreate("wifi_token") { "AbC123XyZ4567890" }
        assertEquals("AbC123XyZ4567890", t)
        assertNull(p.m["wifi_token"])
        assertFalse(p.m.values.any { it.contains("AbC123XyZ4567890") })
        assertEquals(t, TokenStore(p, FakeVault()).getOrCreate("wifi_token") { error("must not regenerate") })
    }

    @Test
    fun legacyPlaintextTokenIsMigratedWithTheSameValue() {
        val p = MemPrefs().apply { m["wifi_token"] = "LegacyToken123456" }
        val t = TokenStore(p, FakeVault()).getOrCreate("wifi_token") { error("pairing must be kept") }
        assertEquals("LegacyToken123456", t)
        assertNull("plaintext removed", p.m["wifi_token"])
        assertTrue(p.m.containsKey("wifi_token_enc"))
        assertEquals(t, TokenStore(p, FakeVault()).getOrCreate("wifi_token") { error("no regenerate") })
    }

    @Test
    fun migrationDeferredWhenKeystoreIsDownAndPairingKept() {
        val p = MemPrefs().apply { m["bluetooth_token"] = "LegacyToken123456" }
        val t = TokenStore(p, FakeVault(broken = true)).getOrCreate("bluetooth_token") { error("kept") }
        assertEquals("LegacyToken123456", t)
        assertEquals("LegacyToken123456", p.m["bluetooth_token"])
    }

    @Test
    fun newTokenIsNeverWrittenInClearWhenKeystoreIsDown() {
        val p = MemPrefs()
        try {
            TokenStore(p, FakeVault(broken = true)).getOrCreate("wifi_token") { "AbC123XyZ4567890" }
            fail("must fail closed")
        } catch (e: java.security.GeneralSecurityException) {
            // expected
        }
        assertTrue(p.m.isEmpty())
    }

    @Test
    fun unrecoverableSealedTokenIsReplacedNotReused() {
        val p = MemPrefs()
        val first = TokenStore(p, FakeVault()).getOrCreate("wifi_token") { "FirstToken1234567" }
        val second = TokenStore(p, FakeVault(lost = true)).getOrCreate("wifi_token") { "SecondToken123456" }
        assertNotEquals(first, second)
        assertEquals("SecondToken123456", second)
    }

    @Test
    fun sealedValueIsBoundToItsPreferenceKey() {
        val v = FakeVault()
        val s = v.seal("abc", "wifi_token_enc")
        assertNull(v.open(s, "bluetooth_token_enc"))
    }
}
