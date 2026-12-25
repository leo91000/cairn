package build.cairn.app.system

import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * Seals private data that has to wait on disk with a non-exportable key of this device.
 *
 * What was sealed opens only with the same key alias and context, in the same layout: changing any
 * of them loses sessions, drafts, histories and waiting replies already on people's devices.
 */
internal class DeviceCipher(private val key: () -> SecretKey) {
    constructor(alias: String) : this({ deviceKey(alias) })

    /** The IV followed by the sealed bytes. [context] names what they belong to. */
    fun seal(bytes: ByteArray, context: String): ByteArray {
        val cipher = Cipher.getInstance(TRANSFORMATION)
        cipher.init(Cipher.ENCRYPT_MODE, key())
        cipher.updateAAD(context.toByteArray())
        return cipher.iv + cipher.doFinal(bytes)
    }

    fun open(sealed: ByteArray, context: String): ByteArray {
        val cipher = Cipher.getInstance(TRANSFORMATION)
        cipher.init(
            Cipher.DECRYPT_MODE,
            key(),
            GCMParameterSpec(128, sealed.copyOfRange(0, IV_BYTES)),
        )
        cipher.updateAAD(context.toByteArray())
        return cipher.doFinal(sealed.copyOfRange(IV_BYTES, sealed.size))
    }

    /** Text as two Base64 lines: the IV, then the sealed bytes. */
    fun sealText(text: String, context: String): String {
        val sealed = seal(text.toByteArray(), context)
        return Base64.encodeToString(sealed.copyOfRange(0, IV_BYTES), Base64.NO_WRAP) +
            "\n" +
            Base64.encodeToString(sealed.copyOfRange(IV_BYTES, sealed.size), Base64.NO_WRAP)
    }

    fun openText(sealed: String, context: String): String {
        val (iv, content) = sealed.split('\n')
        return open(
                Base64.decode(iv, Base64.NO_WRAP) + Base64.decode(content, Base64.NO_WRAP),
                context,
            )
            .decodeToString()
    }
}

private const val IV_BYTES = 12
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
