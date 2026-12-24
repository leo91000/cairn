package build.cairn.app.system

import android.content.Intent
import android.net.Uri
import build.cairn.app.data.isAuthorizationLink
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36])
class SharedContentTest {
    private fun read(intent: Intent) = sharedContent(intent, "build.cairn.app")

    @Test
    fun `several files keep their order and lose their duplicates`() {
        val files = listOf("content://a/1", "content://b/2", "content://a/1").map(Uri::parse)
        val shared =
            read(
                Intent(Intent.ACTION_SEND_MULTIPLE)
                    .setType("image/*")
                    .putParcelableArrayListExtra(Intent.EXTRA_STREAM, ArrayList(files))
            )
        assertEquals(SharedContent("", files.take(2), null), shared)
    }

    @Test
    fun `another app cannot have Cairn send Cairn's own files`() {
        for (uri in
            listOf(
                "file:///data/user/0/build.cairn.app/no_backup/cairn-session",
                "content://build.cairn.app.files/exports/secret",
                "content://0@build.cairn.app.files/exports/secret",
                "content:opaque",
            )) {
            val share = Intent(Intent.ACTION_SEND).putExtra(Intent.EXTRA_STREAM, Uri.parse(uri))
            assertNull(uri, read(share))
            assertEquals(
                uri,
                SharedContent("Bonjour"),
                read(share.putExtra(Intent.EXTRA_TEXT, "Bonjour")),
            )
        }
    }

    @Test
    fun `an empty share and other intents say nothing`() {
        assertNull(read(Intent(Intent.ACTION_SEND).putExtra(Intent.EXTRA_TEXT, "  ")))
        assertNull(read(Intent(Intent.ACTION_VIEW).putExtra(Intent.EXTRA_TEXT, "Bonjour")))
    }

    @Test
    fun `a title already in the text is not repeated`() {
        val share =
            Intent(Intent.ACTION_SEND)
                .putExtra(Intent.EXTRA_SUBJECT, "Article")
                .putExtra(Intent.EXTRA_TEXT, "Article https://example.test")
        assertEquals("Article https://example.test", read(share)?.text)
    }

    @Test
    fun `only a request for access is an authorization link`() {
        assertTrue(isAuthorizationLink(" https://cairn.example/authorize?client_id=one "))
        assertTrue(isAuthorizationLink("https://cairn.example/oauth/authorize?client_id=one"))
        for (text in
            listOf(
                "https://cairn.example/authorize",
                "https://example.test/login/oauth/authorize?client_id=one",
                "Regarde https://cairn.example/authorize?client_id=one",
                "Bonjour",
                "",
            )) assertFalse(text, isAuthorizationLink(text))
    }
}
