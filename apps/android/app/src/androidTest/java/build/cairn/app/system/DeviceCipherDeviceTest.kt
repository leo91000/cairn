package build.cairn.app.system

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class DeviceCipherDeviceTest {
    @Test
    fun aReplySealedWithTheDeviceKeyOpensLaterForItsQuestionOnly() {
        val text = "Réponse privée 🗻 ".repeat(200)
        val sealed = DeviceCipher().seal(text, "question-a")
        assertFalse(sealed.contains("privée"))
        assertNotEquals(sealed, DeviceCipher().seal(text, "question-a"))
        // Another process reads the same key back from the Keystore.
        assertEquals(text, DeviceCipher().open(sealed, "question-a"))
        assertThrows(Exception::class.java) { DeviceCipher().open(sealed, "question-b") }
    }
}
