package build.cairn.app.ui

import org.junit.Assert.assertEquals
import org.junit.Test

/** Bubble avatars follow the web's `avatar` in `reply-look.ts`: same initials, same series. */
class ReplyAvatarTest {
    @Test
    fun `initials and series colour match the web`() {
        assertEquals(4, replyAuthorIndex("account:Léa Martin"))
        assertEquals("LÉ", replyInitials("account:Léa Martin"))
        assertEquals(0, replyAuthorIndex("e8c39f78-1b2c-4d5e-9f00-123456789abc"))
        assertEquals("E8", replyInitials("e8c39f78-1b2c-4d5e-9f00-123456789abc"))
        assertEquals(4, replyAuthorIndex("agent:42"))
        assertEquals("🤖", replyInitials("agent:42"))
        assertEquals("🤖", replyInitials("AGENT:x"))
        assertEquals(0, replyAuthorIndex("Zoë 😀x"))
        assertEquals("ZO", replyInitials("Zoë 😀x"))
    }
}
