package build.cairn.app.system

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import androidx.compose.runtime.saveable.SaverScope
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import build.cairn.app.data.CachedHistory
import build.cairn.app.data.HistoryCache
import build.cairn.app.data.KeystoreSessionVault
import build.cairn.app.data.LiveState
import build.cairn.app.data.RuleDraftState
import build.cairn.app.data.RuleDraftStore
import java.io.File
import java.security.KeyStore
import java.util.UUID
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import kotlinx.coroutines.runBlocking
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class DeviceCipherDeviceTest {
    private val context = ApplicationProvider.getApplicationContext<Context>()

    /** The encryption earlier versions repeated for each kind of data, with its own key alias. */
    private class EarlierVersion(private val alias: String) {
        private fun key(): SecretKey {
            val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
            return (store.getKey(alias, null) as? SecretKey)
                ?: KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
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

        fun seal(bytes: ByteArray, context: String): ByteArray {
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.ENCRYPT_MODE, key())
            cipher.updateAAD(context.toByteArray())
            return cipher.iv + cipher.doFinal(bytes)
        }

        fun open(sealed: ByteArray, context: String): ByteArray {
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(
                Cipher.DECRYPT_MODE,
                key(),
                GCMParameterSpec(128, sealed.copyOfRange(0, 12)),
            )
            cipher.updateAAD(context.toByteArray())
            return cipher.doFinal(sealed.copyOfRange(12, sealed.size))
        }

        fun sealText(text: String, context: String): String {
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.ENCRYPT_MODE, key())
            cipher.updateAAD(context.toByteArray())
            return Base64.encodeToString(cipher.iv, Base64.NO_WRAP) +
                "\n" +
                Base64.encodeToString(cipher.doFinal(text.toByteArray()), Base64.NO_WRAP)
        }
    }

    @Test
    fun aReplySealedWithTheDeviceKeyOpensLaterForItsQuestionOnly() {
        val text = "Réponse privée 🗻 ".repeat(200)
        val cipher = DeviceCipher("cairn.replies.v1")
        val sealed = cipher.sealText(text, "question-a")
        assertFalse(sealed.contains("privée"))
        assertNotEquals(sealed, cipher.sealText(text, "question-a"))
        // Another process reads the same key back from the Keystore.
        val later = DeviceCipher("cairn.replies.v1")
        assertEquals(text, later.openText(sealed, "question-a"))
        assertThrows(Exception::class.java) { later.openText(sealed, "question-b") }

        val earlier = EarlierVersion("cairn.replies.v1").sealText(text, "question-a")
        assertEquals(text, later.openText(earlier, "question-a"))
    }

    @Test
    fun aSessionSavedByAnEarlierVersionStaysSignedIn() {
        val origin = "https://beacon.example.test"
        val file = File(context.noBackupFilesDir, "cairn-session")
        val previous = file.takeIf { it.exists() }?.readBytes()
        try {
            file.writeText(EarlierVersion("cairn.session.v1").sealText("session=earlier", origin))
            assertEquals("session=earlier", KeystoreSessionVault(context).read(origin))
            assertNull(KeystoreSessionVault(context).read("https://other.example.test"))
        } finally {
            if (previous == null) file.delete() else file.writeBytes(previous)
        }
    }

    @Test
    fun aRuleDraftSavedByAnEarlierVersionIsRestored() {
        val root = File(context.noBackupFilesDir, "earlier-draft-test-${UUID.randomUUID()}")
        val scope =
            object : SaverScope {
                override fun canBeSaved(value: Any) = true
            }
        try {
            fun saver() = RuleDraftStore.encrypted(context, root).saver("account/install", "editor")
            val token = with(saver()) { scope.save(RuleDraftState("draft", "original")) }!!
            sealAgainWithTheEarlierVersion("cairn.rule-drafts.v1", File(root, token))

            val restored = saver().restore(token)!!
            assertEquals("draft", restored.draft.value)
            assertEquals("original", restored.original.value)
        } finally {
            root.deleteRecursively()
        }
    }

    @Test
    fun aHistorySavedByAnEarlierVersionIsRead() = runBlocking {
        val cache = HistoryCache.encrypted(context)
        val key =
            cache.key("https://installation.example.test", "earlier", UUID.randomUUID().toString())
        try {
            cache.save(key, CachedHistory(7, "v2:r:1", LiveState(), emptyList()), true)
            val file = File(context.noBackupFilesDir, "history-v1/$key")
            sealAgainWithTheEarlierVersion("cairn.history.v1", file)

            assertEquals(7L, HistoryCache.encrypted(context).read(key)?.cursor)
        } finally {
            cache.remove(key)
        }
    }

    /** Both stores bind a file to its own name. */
    private fun sealAgainWithTheEarlierVersion(alias: String, file: File) {
        val earlier = EarlierVersion(alias)
        file.writeBytes(earlier.seal(earlier.open(file.readBytes(), file.name), file.name))
    }
}
