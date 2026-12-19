package build.cairn.app.ui

import android.app.Application
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.Deliverable
import io.noties.markwon.Markwon
import io.noties.markwon.core.spans.LinkSpan
import io.noties.markwon.ext.strikethrough.StrikethroughPlugin
import io.noties.markwon.ext.tables.TablePlugin
import okhttp3.HttpUrl.Companion.toHttpUrl
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36])
class MarkdownBlocksTest {
    private val context = ApplicationProvider.getApplicationContext<Application>()
    private val markwon =
        Markwon.builder(context)
            .usePlugin(TablePlugin.create(context))
            .usePlugin(MarkdownImages("https://cairn.test/".toHttpUrl(), "current"))
            .usePlugin(StrikethroughPlugin.create())
            .build()

    @Test
    fun `nested fences keep raw code while prose following inline code remains provisional`() {
        for (prefix in listOf("> ```js\n> ", "1. ```js\n   ")) {
            val text = prefix + "let a = [123"
            assertEquals(text, streamingText(text))
        }
        assertEquals("See `docs` and link", streamingText("See `docs` and [link](https://exam"))
        assertEquals("See `docs` and **bold**", streamingText("See `docs` and **bold"))
    }

    @Test
    fun `reply cards preserve code and only promote short standalone web links`() {
        val renderer = MarkdownBlocks(markwon, reply = true)
        val prefix = "[Référence](https://example.com/doc)\n\n"
        val open = prefix + "```kotlin\nval message = \"<ok>\""
        val growing = renderer.render(open)
        assertEquals("https://example.com/doc", growing.first().sourceLink)
        assertEquals("kotlin", growing.last().codeLanguage)
        val done = renderer.render(open + "\n  + \"!\"\n```")
        assertSame(growing.first(), done.first())
        assertEquals("val message = \"<ok>\"\n  + \"!\"", done.last().text.toString())

        for (text in
            listOf(
                "Voir [Documentation](https://example.com).",
                "[Fichier](/api/chats/chat/artifacts/file)",
                "[Lien](javascript:alert)",
                "[https://example.com](https://example.com)",
                "[**Gras**](https://example.com)",
            )) assertNull(renderer.render(text).single().sourceLink)

        assertNull(renderer.render("```mermaid\nflowchart LR\nA-->B").single().codeLanguage)
        assertNull(MarkdownBlocks(markwon).render(open).single().codeLanguage)
    }

    @Test
    fun `legacy image URLs stay in this installation and chat`() {
        val blocks =
            MarkdownBlocks(markwon)
                .render(
                    "![Local](/api/chats/here/artifacts/picture) " +
                        "![Other chat](https://cairn.test/api/chats/other/artifacts/picture) " +
                        "![Other installation](https://cairn.test/api/installations/elsewhere/api/chats/here/artifacts/picture)"
                )
        val spans = blocks.mapNotNull { it.artifact }
        assertEquals(3, spans.size)
        val file = Deliverable(chatId = "here", id = "picture", key = "test", kind = "image")
        assertEquals(listOf(file, null, null), spans.map { it.resolve("here", listOf(file)) })
        assertTrue(
            blocks.all { it.text.getSpans(0, it.text.length, LinkSpan::class.java).isEmpty() }
        )
    }

    @Test
    fun `media in comparison cells follows its table in reading order`() {
        val blocks =
            MarkdownBlocks(markwon)
                .render(
                    "| A | B |\n| --- | --- |\n| ![Avant](artifact:a) | ![Après](artifact:b) |\n\nFin"
                )
        assertEquals(2, blocks.first().tableColumns)
        assertEquals(listOf("Avant", "Après", "Fin"), blocks.drop(1).map { it.text.toString() })
        val files =
            listOf("a", "b").map { Deliverable(chatId = "chat", id = it, key = it, kind = "image") }
        assertEquals(files, blocks.mapNotNull { it.artifact?.resolve("chat", files) })
    }

    @Test
    fun `only image tokens resolve against media versions from the current chat`() {
        val blocks =
            MarkdownBlocks(markwon)
                .render(
                    "Avant ![Démo](artifact:clip) après `![Code](artifact:clip)` ![Site](https://example.com/image)"
                )
        assertEquals(3, blocks.size)
        val media = requireNotNull(blocks[1].artifact)
        assertEquals("Démo", blocks[1].text.toString())
        val clip = Deliverable(chatId = "here", id = "clip", key = "demo", kind = "video")
        assertEquals(clip, media.resolve("here", listOf(clip)))
        assertNull(media.resolve("other", listOf(clip)))
        assertNull(media.resolve("here", emptyList()))
        assertNull(media.resolve("here", listOf(clip.copy(kind = "file"))))
        assertNull(ArtifactSpan("artifact:other/clip").resolve("here", listOf(clip)))
        val tail = blocks.last().text
        assertTrue(tail.contains("![Code](artifact:clip)"))
        assertEquals(
            "https://example.com/image",
            tail.getSpans(0, tail.length, LinkSpan::class.java).single().link,
        )
    }

    @Test
    fun `append only rerenders the tail and does not rebind completed text views`() {
        val renderer = MarkdownBlocks(markwon)
        val prefix = (1..80).joinToString("\n\n") { "Paragraphe **$it**" }
        val first = renderer.render(prefix + "\n\nRéponse")
        val next = renderer.render(prefix + "\n\nRéponse terminée")
        assertEquals(11, first.size)
        first.dropLast(1).forEachIndexed { i, block -> assertSame(block, next[i]) }
        assertNotSame(first.last(), next.last())
        val view = MarkdownTextView(context)
        view.bind(markwon, first.first())
        val text = view.text
        view.bind(markwon, next.first())
        assertSame(text, view.text)
        assertEquals("Réponse terminée", next.last().text.toString())
    }

    @Test
    fun `late reference definitions invalidate earlier rendered links`() {
        val renderer = MarkdownBlocks(markwon)
        val source = "[Documentation][ref]\n\n" + (1..12).joinToString("\n\n") { "Texte $it" }
        val unresolved = renderer.render(source)
        val resolved = renderer.render(source + "\n\n[ref]: https://example.com/first")
        assertNotSame(unresolved.first(), resolved.first())
        assertTrue(resolved.first().signature.contains("https://example.com/first"))
        val changed = renderer.render(source + "\n\n[ref]: https://example.com/second")
        assertNotSame(resolved.first(), changed.first())
        assertTrue(changed.first().signature.contains("https://example.com/second"))
    }

    @Test
    fun `fences tables lists and corrections retain complete document semantics`() {
        val renderer = MarkdownBlocks(markwon)
        val cases =
            listOf(
                "# Titre\n\n```kotlin\nval a = 1\n\nval b = 2",
                "# Titre\n\n```kotlin\nval a = 1\n\nval b = 2\n```\n\nFin",
                "| Nom | Valeur |\n| :-- | --: |\n| **Un** | ~~Deux~~ |",
                "3. Trois\n4. Quatre\n   - Enfant\n\n> Citation\n> suite",
                "[Lien](https://example.com) avec **gras**, *italique* et `code`.",
                "Texte remplacé",
                "",
            )
        for (source in cases) {
            val blocks = renderer.render(source)
            assertEquals(
                markwon.toMarkdown(source).toString(),
                blocks.joinToString("\n\n") { it.text.toString() },
            )
        }
    }
}
