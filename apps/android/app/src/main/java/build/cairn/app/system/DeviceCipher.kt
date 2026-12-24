package build.cairn.app.system

import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/** Seals short private text that has to wait on disk, such as a reply sent without a network. */
internal class DeviceCipher(private val key: () -> SecretKey = { deviceKey("cairn.replies.v1") }) {
    /** [context] names what the text belongs to: it opens for nothing else. */
    fun seal(text: String, context: String): String {
        val cipher = Cipher.getInstance(TRANSFORMATION)
        cipher.init(Cipher.ENCRYPT_MODE, key())
        cipher.updateAAD(context.toByteArray())
        val sealed = cipher.doFinal(text.toByteArray())
        return Base64.encodeToString(cipher.iv, Base64.NO_WRAP) +
            "\n" +
            Base64.encodeToString(sealed, Base64.NO_WRAP)
    }

    fun open(sealed: String, context: String): String {
        val (iv, content) = sealed.split('\n')
        val cipher = Cipher.getInstance(TRANSFORMATION)
        cipher.init(
            Cipher.DECRYPT_MODE,
            key(),
            GCMParameterSpec(128, Base64.decode(iv, Base64.NO_WRAP)),
        )
        cipher.updateAAD(context.toByteArray())
        return cipher.doFinal(Base64.decode(content, Base64.NO_WRAP)).decodeToString()
    }
}

private const val TRANSFORMATION = "AES/GCM/NoPadding"

private fun deviceKey(alias: String): SecretKey {
    val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
    (store.getKey(alias, null) as? SecretKey)?.let {
        return it
    }
    return KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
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
