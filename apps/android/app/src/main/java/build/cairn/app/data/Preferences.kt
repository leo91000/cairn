package build.cairn.app.data

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import androidx.datastore.preferences.core.booleanPreferencesKey
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.stringPreferencesKey
import androidx.datastore.preferences.preferencesDataStore
import build.cairn.app.analytics.Analytics
import java.io.File
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.map

internal val Context.dataStore by preferencesDataStore("cairn_preferences")

/** The account that signed in last; no [provider] means a code by e-mail. */
data class LastSignIn(val email: String, val provider: AccountProvider?)

class Preferences(private val context: Context) {
    private val telemetryKey = booleanPreferencesKey("performance_telemetry")
    val telemetryEnabled = context.dataStore.data.map { it[telemetryKey] ?: true }

    suspend fun setTelemetryEnabled(enabled: Boolean) {
        context.dataStore.edit { it[telemetryKey] = enabled }
    }

    private val analyticsKey = booleanPreferencesKey("product_analytics")
    val analyticsEnabled = context.dataStore.data.map { it[analyticsKey] ?: true }

    suspend fun setAnalyticsEnabled(enabled: Boolean) {
        context.dataStore.edit { it[analyticsKey] = enabled }
    }

    private val themeKey = stringPreferencesKey("theme")
    val theme = context.dataStore.data.map { it[themeKey] ?: "system" }

    suspend fun setTheme(value: String) {
        require(value in listOf("system", "light", "dark"))
        context.dataStore.edit { it[themeKey] = value }
    }

    private fun installationKey(origin: String, account: String) =
        stringPreferencesKey("installation:$origin:$account")

    suspend fun lastInstallation(origin: String, account: String): String? =
        context.dataStore.data.first()[installationKey(origin, account)]

    suspend fun selectInstallation(origin: String, account: String, id: String) {
        context.dataStore.edit { it[installationKey(origin, account)] = id }
    }

    private fun signInEmailKey(origin: String) = stringPreferencesKey("sign-in-email:$origin")

    private fun signInProviderKey(origin: String) = stringPreferencesKey("sign-in-provider:$origin")

    suspend fun lastSignIn(origin: String): LastSignIn? {
        val saved = context.dataStore.data.first()
        val email = saved[signInEmailKey(origin)] ?: return null
        val provider = saved[signInProviderKey(origin)]
        return LastSignIn(email, AccountProvider.entries.find { it.name == provider })
    }

    suspend fun setLastSignIn(origin: String, value: LastSignIn?) {
        context.dataStore.edit {
            if (value == null) it.remove(signInEmailKey(origin))
            else it[signInEmailKey(origin)] = value.email
            if (value?.provider == null) it.remove(signInProviderKey(origin))
            else it[signInProviderKey(origin)] = value.provider.name
        }
    }

    private fun passkeyKey(origin: String, account: String) =
        booleanPreferencesKey("passkey-declined:$origin:$account")

    suspend fun passkeyDeclined(origin: String, account: String): Boolean =
        context.dataStore.data.first()[passkeyKey(origin, account)] == true

    suspend fun declinePasskey(origin: String, account: String) {
        context.dataStore.edit { it[passkeyKey(origin, account)] = true }
    }
}

/** Only the session cookie is persisted, encrypted with a non-exportable device key. */
class KeystoreSessionVault(context: Context) : SessionVault {
    private val file = File(context.noBackupFilesDir, "cairn-session")
    private val alias = "cairn.session.v1"

    private fun key(): SecretKey {
        val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        return (store.getKey(alias, null) as? SecretKey)
            ?: KeyGenerator.getInstance(
                    KeyProperties.KEY_ALGORITHM_AES,
                    "AndroidKeyStore",
                )
                .apply {
                    init(
                        KeyGenParameterSpec.Builder(
                                alias,
                                KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
                            )
                            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                            .build()
                    )
                }
                .generateKey()
    }

    @Synchronized
    override fun read(origin: String): String? = runCatching {
        if (!file.exists()) return null
        val parts = file.readText().split('\n')
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(
            Cipher.DECRYPT_MODE,
            key(),
            GCMParameterSpec(128, Base64.decode(parts[0], Base64.NO_WRAP)),
        )
        cipher.updateAAD(origin.toByteArray())
        String(cipher.doFinal(Base64.decode(parts[1], Base64.NO_WRAP)), Charsets.UTF_8)
    }
        .getOrNull()

    @Synchronized
    override fun write(origin: String, cookie: String?) {
        if (cookie == null) {
            file.delete()
            return
        }
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.ENCRYPT_MODE, key())
        cipher.updateAAD(origin.toByteArray())
        val data =
            Base64.encodeToString(cipher.iv, Base64.NO_WRAP) +
                "\n" +
                Base64.encodeToString(cipher.doFinal(cookie.toByteArray()), Base64.NO_WRAP)
        val atomic = android.util.AtomicFile(file)
        val output = atomic.startWrite()
        try {
            output.write(data.toByteArray())
            atomic.finishWrite(output)
        } catch (e: Exception) {
            atomic.failWrite(output)
            throw e
        }
    }
}

/**
 * Work outside the app, such as a push or an answer from a notification, may be alone in its
 * process: every request it sends says whether the person refused measurement.
 */
internal suspend fun applyAnalyticsChoice(context: Context) {
    if (!Analytics.client.isConfigured)
        Analytics.setEnabled(Preferences(context).analyticsEnabled.first(), recordChange = false)
}
