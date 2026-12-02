package com.etphonehome.util

import android.content.SharedPreferences
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import com.etphonehome.log.Log
import java.security.GeneralSecurityException
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/** Seals a short secret so it can be written to disk; [open] returns null when it cannot be recovered. */
internal interface TokenVault {
    fun seal(plain: String, aad: String): String
    fun open(sealed: String, aad: String): String?
}

/**
 * AES-256-GCM with a non-exportable key held by the Android Keystore (hardware-backed where the device has
 * it). The key never leaves the Keystore and is not backed up or transferred, so a copied prefs file is
 * useless off this device. Format: "v1:" + base64(iv || ciphertext+tag); the preference key is bound as AAD.
 */
internal object KeystoreTokenVault : TokenVault {
    private const val PROVIDER = "AndroidKeyStore"
    private const val ALIAS = "etph_token_key_v1"
    private const val PREFIX = "v1:"
    private const val IV_LEN = 12
    private const val TAG_BITS = 128

    @Synchronized
    private fun key(): SecretKey {
        val ks = KeyStore.getInstance(PROVIDER).apply { load(null) }
        (ks.getKey(ALIAS, null) as? SecretKey)?.let { return it }
        val gen = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, PROVIDER)
        gen.init(
            KeyGenParameterSpec.Builder(ALIAS, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .build(),
        )
        return gen.generateKey()
    }

    override fun seal(plain: String, aad: String): String {
        val c = Cipher.getInstance("AES/GCM/NoPadding")
        c.init(Cipher.ENCRYPT_MODE, key()) // the Keystore generates a fresh random IV
        c.updateAAD(aad.toByteArray())
        val ct = c.doFinal(plain.toByteArray())
        return PREFIX + Base64.encodeToString(c.iv + ct, Base64.NO_WRAP)
    }

    override fun open(sealed: String, aad: String): String? {
        if (!sealed.startsWith(PREFIX)) return null
        return try {
            val raw = Base64.decode(sealed.removePrefix(PREFIX), Base64.NO_WRAP)
            if (raw.size <= IV_LEN) return null
            val c = Cipher.getInstance("AES/GCM/NoPadding")
            c.init(Cipher.DECRYPT_MODE, key(), GCMParameterSpec(TAG_BITS, raw, 0, IV_LEN))
            c.updateAAD(aad.toByteArray())
            String(c.doFinal(raw, IV_LEN, raw.size - IV_LEN))
        } catch (e: GeneralSecurityException) {
            null
        } catch (e: IllegalArgumentException) {
            null
        }
    }
}

/**
 * Token persistence: sealed values live under "<name>_enc"; a plaintext "<name>" written by versions up to
 * 0.9.6 is migrated on first read (same token value, so existing pairings keep working) and removed in the
 * same atomic commit. A sealed value that cannot be opened (Keystore key lost, e.g. after a restore or a
 * lock-screen reset) is replaced with a NEW token: the user re-pairs; nothing is ever guessed or kept in clear.
 */
internal class TokenStore(private val prefs: SharedPreferences, private val vault: TokenVault) {

    fun getOrCreate(name: String, generate: () -> String): String {
        val encKey = name + SUFFIX
        prefs.getString(encKey, null)?.let { sealed ->
            vault.open(sealed, encKey)?.let { return it }
            Log.w(TAG, "Stored token could not be opened (key lost); issuing a new one")
            prefs.edit().remove(encKey).commit()
        }
        val legacy = prefs.getString(name, null)
        if (legacy != null) {
            try {
                val sealed = vault.seal(legacy, encKey)
                check(prefs.edit().putString(encKey, sealed).remove(name).commit()) { "token migration write failed" }
                Log.i(TAG, "Migrated a stored token to Keystore-sealed storage")
            } catch (e: GeneralSecurityException) {
                // Keystore unavailable right now: keep the existing pairing working, retry on the next read.
                Log.w(TAG, "Keystore unavailable; token migration deferred")
            }
            return legacy
        }
        val token = generate()
        put(name, token)
        Log.i(TAG, "Generated new token")
        return token
    }

    fun put(name: String, token: String) {
        val encKey = name + SUFFIX
        // fail closed: a token that cannot be sealed is not written (no plaintext fallback)
        val sealed = vault.seal(token, encKey)
        check(prefs.edit().putString(encKey, sealed).remove(name).commit()) { "token write failed" }
    }

    fun clear() {
        prefs.edit().clear().commit()
    }

    private companion object {
        const val TAG = "TokenStore"
        const val SUFFIX = "_enc"
    }
}
