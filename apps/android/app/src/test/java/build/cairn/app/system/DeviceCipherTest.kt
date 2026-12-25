package build.cairn.app.system

import java.util.Base64
import javax.crypto.spec.SecretKeySpec
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertThrows
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [32])
class DeviceCipherTest {
    private val cipher = DeviceCipher { SecretKeySpec(ByteArray(32) { 7 }, "AES") }
    private val text = "Réponse privée 🗻"

    // Written before the four device ciphers were merged into this one.
    private val savedIv = "rmcnr0mSzpRFVNVe"
    private val savedContent = "iSyxdAzAa2ljP8iH+4fdvXtDamAwTU4jwFA56mG7N7wjx7oWfA=="

    @Test
    fun opensTextAndBytesSavedByEarlierVersions() {
        assertEquals(text, cipher.openText("$savedIv\n$savedContent", "question-a"))

        val decoder = Base64.getDecoder()
        val savedBytes = decoder.decode(savedIv) + decoder.decode(savedContent)
        assertEquals(text, cipher.open(savedBytes, "question-a").decodeToString())
    }

    @Test
    fun sealsForOneContextOnly() {
        val bytes = byteArrayOf(0, 1, -1)
        val sealed = cipher.seal(bytes, "scope-a")
        assertArrayEquals(bytes, cipher.open(sealed, "scope-a"))
        assertThrows(Exception::class.java) { cipher.open(sealed, "scope-b") }

        val sealedText = cipher.sealText(text, "scope-a")
        assertEquals(text, cipher.openText(sealedText, "scope-a"))
        assertNotEquals(sealedText, cipher.sealText(text, "scope-a"))
        assertThrows(Exception::class.java) { cipher.openText(sealedText, "scope-b") }
    }
}
