package build.cairn.app.ui

import android.app.Application
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.Deliverable
import build.cairn.app.data.path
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
    fun `the stream caret follows prose but skips code embedded in its block`() {
        val renderer = MarkdownBlocks(markwon, reply = true)
        val fences = listOf("    let x = 1", "> ~~~js\n> let x = 1\n> ~~~", "~~~mermaid\ngraph LR")
        for (code in fences) {
            assertFalse(code, renderer.render("Intro\n\n$code", live = true).last().endsInProse())
        }
        assertTrue(renderer.render("    code\n\nMore prose", live = true).last().endsInProse())
    }

    @Test
    fun `a streamed table appears with its header, delimiter and first row`() {
        val table = "Intro\n\n| Trajet | Durée |\n| --- | --- |\n| A | 1 h |\n"
        for (end in 7 until table.length) assertEquals("Intro\n\n", streamingText(table.take(end)))
        assertEquals(table, streamingText(table))
        assertEquals(table, streamingText("$table| B | 2"))
        assertEquals("$table| B | 2 h |\n", streamingText("$table| B | 2 h |\n"))
        assertEquals("* item *it*", streamingText("* item *it"))
        assertEquals("See [^1]", streamingText("See [^1]"))
        assertEquals("See ", streamingText("See [1]"))
        assertEquals("See [1].", streamingText("See [1]."))
        assertEquals("Tasks:\n", streamingText("Tasks:\n- [ ]"))
        for (marker in listOf("-", "- ", "=", "#", ">", "1.", "``")) assertEquals(
            "Options:\n",
            streamingText("Options:\n$marker"),
        )
        assertEquals("Options:\n- F", streamingText("Options:\n- F"))
        assertEquals("```\n-", streamingText("```\n-"))
        for (text in listOf("a | b", "| a |\n| b |\n", "```\n| a |\n")) assertEquals(
            text,
            streamingText(text),
        )
    }

    @Test
    fun `links in emphasis, underscores, nested lists and list numbers stay provisional`() {
        val cases =
            mapOf(
                "1. **[Docs](https://exa" to "1. **Docs**",
                "([docs](https://ex" to "(docs",
                "Use _emph" to "Use _emph_",
                "Use __strong" to "Use __strong__",
                "Use ***bold ital" to "Use ***bold ital***",
                "Use my_var" to "Use my_var",
                "1. Item\n    - Sub with **bold" to "1. Item\n    - Sub with **bold**",
                "1. Item\n    - See [docs](https://ex" to "1. Item\n    - See docs",
                "Text\n\n    code **raw" to "Text\n\n    code **raw",
                "Path C:\\Users and **bold" to "Path C:\\Users and **bold**",
                "Keep \\**raw" to "Keep \\**raw",
                "1. First\n2" to "1. First\n",
                "1. First\n\n2" to "1. First\n\n",
                "1. First\n2. Sec" to "1. First\n2. Sec",
                "See [https://a.com](https://a.com) for more" to
                    "See [https://a.com](https://a.com) for more",
                "[www.a.com](https://a.com) docs" to "[www.a.com](https://a.com) docs",
                "See [https://a.com](https://a.co" to "See https://a.com",
                "**see https://example.com** and more" to "**see https://example.com** and more",
                "_see https://a.com_ then" to "_see https://a.com_ then",
                "Voir https://ex.com/a_(b)_c et **gras" to
                    "Voir https://ex.com/a_(b)_c et **gras**",
                "(a+b)*c + d" to "(a+b)*c + d",
                "- **[*Dune*](https://d.e) by Frank He" to
                    "- **[*Dune*](https://d.e) by Frank He**",
                "Use [*args](u" to "Use *args",
                "Use [*args](u) and" to "Use [*args](u) and",
                "See **[**b**](u)**" to "See **[**b**](u)**",
                "**[*Dune*](https://d" to "",
                "**Source:**[docs](https://a.b/c" to "**Source:**",
                "_Note_[docs](https://a.b/c" to "_Note_",
                "*(optional)*[docs](https://a.b" to "*(optional)*",
                "`a`[docs](u" to "`a`docs",
                "See ![a [" to "See ",
                "See ![a [b] c" to "See ",
                "Para\n\n_ " to "Para\n\n",
                "See ![a [b](u)" to "See ",
                "See ![a [b](u)](v" to "See ",
                "Para\n\n* * " to "Para\n\n",
                "Para\n\n- -" to "Para\n\n",
                "Para\n\n_ _" to "Para\n\n",
                "Use `a`[`b`](u" to "Use `a`",
                "Use **a**[**b**](u" to "Use **a**",
                "See `a` [`b`](u" to "See `a` `b`",
                "Intro\n\n[1]:" to "Intro\n\n",
                "Intro\n\n[1]: " to "Intro\n\n",
                "[[1](u)" to "[[1](u)",
                "Sources: [[1](https://a.b/c)][[2](https://d.e)]" to
                    "Sources: [[1](https://a.b/c)][[2](https://d.e)]",
                "[see [docs](u)" to "[see [docs](u)",
                "[0, 1) see [docs](u) ok" to "[0, 1) see [docs](u) ok",
                "[see https://a.b](u)[c](d" to "[see https://a.b](u)c",
                "[see https://a.b](u)![i](s" to "[see https://a.b](u)",
                "[doc](https://x.y)**bol" to "[doc](https://x.y)**bol**",
                "(1)**Note" to "(1)**Note",
                "`f()`**:**" to "`f()`**:**",
                "`f()`**:" to "`f()`**:**",
                "[RFC](u)**:**" to "[RFC](u)**:**",
                "See (!" to "See (",
                "Icon **!" to "Icon ",
                "Great!" to "Great!",
                "**[a](b)** et *c" to "**[a](b)** et *c*",
                "(a+b)**2 is the square" to "(a+b)**2 is the square",
                "arr[i]**2 times" to "arr[i]**2 times",
                "Price.**½ off" to "Price.**½ off",
                "**Input**/**Outp" to "**Input**/**Outp**",
                "~~old~~/~~ne" to "~~old~~/~~ne~~",
                "x=**5" to "x=**5**",
                ">**Not" to ">**Not**",
                "src/**/*.ts files" to "src/**/*.ts files",
                "glob src/*.ts files" to "glob src/*.ts files",
                "the regex a.*b matches" to "the regex a.*b matches",
                "Note:**bold*" to "Note:**bold**",
                "注意：**重" to "注意：**重**",
                "注意：**重要*" to "注意：**重要**",
                "这是**重要*" to "这是**重要**",
                "🚀**bold*" to "🚀**bold**",
                "（~~删除" to "（~~删除~~",
                "x**2" to "x**2",
                "详见[官方文档](https://docs.exa" to "详见官方文档",
                "参考：[文档](https://a" to "参考：文档",
                "see [docs](https://a.b/?q=[1" to "see docs",
                "see [a [b] c](https://x" to "see a [b] c",
                "Voir [la doc (en anglais)](https://ex" to "Voir la doc (en anglais)",
                "Voir ![Schéma (v2)](https://ex.fr/s" to "Voir ",
                "Voir [Foo](https://fr.wikipedia.org/wiki/Foo_(bar)" to "Voir Foo",
                "Voir [Foo](https://x.fr) et [b](https://y" to "Voir [Foo](https://x.fr) et b",
                "- [ ] **" to "",
                "Voici :\n\n- [ ] [Lire la doc" to "Voici :\n\n",
                "Texte\n\n> >" to "Texte\n\n",
                "Texte\n\n> > *" to "Texte\n\n",
                "Prix (~" to "Prix (",
                "- ```bash" to "- ```bash",
                "> ```py" to "> ```py",
                "1. a\n    ```bash" to "1. a\n    ```bash",
                "**Important : *vraiment***" to "**Important : *vraiment***",
                "- **Clé : *valeur*** puis la suite" to "- **Clé : *valeur*** puis la suite",
                "*Voir **ceci*** et plus" to "*Voir **ceci*** et plus",
                "Nested ***a* b** and" to "Nested ***a* b** and",
                "*italic with **nested bold*" to "*italic with **nested bold***",
                "Use ``foo`" to "Use ``foo``",
                "Edge: ``a `" to "Edge: ``a ``",
                "Note : l'**" to "Note : l'",
                "Text (**" to "Text (",
                "Voir __*" to "Voir ",
                "> Quote line\n> -" to "> Quote line\n",
                "> Quote line\n> =" to "> Quote line\n",
                "Text\n> 1" to "Text\n",
                "**Run `npm" to "**Run `npm`**",
                "- **`--force`" to "- **`--force`**",
                "Use the [`Vec`](https://doc.r" to "Use the `Vec`",
                "**Note: *v" to "**Note: *v***",
                "```js\nlet a = 1\n`" to "```js\nlet a = 1\n",
                "```js\nlet a = 1\n``" to "```js\nlet a = 1\n",
                "See ![arch](https://x.y/a.p" to "See ",
                "See !" to "See ",
                "Tasks:\n- [ ] " to "Tasks:\n",
                "~~strike~" to "~~strike~~",
                "Utilise `a*b` et **fin" to "Utilise `a*b` et **fin**",
                "Run ``a ` b`` then **go" to "Run ``a ` b`` then **go**",
            )
        for ((source, shown) in cases) assertEquals(source, shown, streamingText(source))
    }

    @Test
    fun `table columns end the first view on an edge and keep line breaks`() {
        assertEquals(listOf(195f, 195f), tableWidths(listOf(10, 10), 390f, 84f))
        val wide = tableWidths(listOf(10, 30), 420f, 84f)
        assertEquals(84f + (420f - 168f) / 4, wide[0], 0.5f)
        val widths = tableWidths(listOf(24, 9, 9, 9, 9), 300f, 84f)
        assertTrue(widths.runningReduce(Float::plus).any { kotlin.math.abs(it - 300f) <= 1f })
        assertTrue(widths.min() >= 72f)
        val blocks =
            MarkdownBlocks(markwon, reply = true)
                .render("| Steps |\n| --- |\n| 1. Do X<br>2. Do Y |")
        assertEquals("1. Do X\n2. Do Y", blocks.first().grid!![1][0].toString())
        assertEquals(
            "<table><tr><th>A</th></tr><tr><td>1. X<br>2. Y</td></tr></table>",
            tableHtml(listOf(listOf("A"), listOf("1. X\n2. Y"))),
        )
    }

    @Test
    fun `table export keeps signed numbers numeric and neutralises formulas`() {
        val rows = listOf(listOf("A", "B", "C", "D", "E"), listOf("-12", "+3,5", "-", "=1", "@cmd"))
        assertEquals(
            "\"A\",\"B\",\"C\",\"D\",\"E\"\r\n\"-12\",\"+3,5\",\"-\",\"'=1\",\"'@cmd\"",
            tableCsv(rows),
        )
        assertEquals(
            "<table><tr><th>&lt;b&gt;</th></tr><tr><td>&#39;-A1</td></tr></table>",
            tableHtml(listOf(listOf("<b>"), listOf("-A1"))),
        )
    }

    @Test
    fun `code highlighting follows the fence language`() {
        val syntax =
            RuleSyntax(
                keyword = androidx.compose.ui.text.SpanStyle(),
                string = androidx.compose.ui.text.SpanStyle(),
                number = androidx.compose.ui.text.SpanStyle(),
                comment = androidx.compose.ui.text.SpanStyle(),
                call = androidx.compose.ui.text.SpanStyle(),
            )
        fun ranges(code: String, language: String) =
            syntax
                .highlight(androidx.compose.ui.text.AnnotatedString(code), language)
                .spanStyles
                .map {
                    code.substring(it.start, it.end)
                }
        assertEquals(listOf("# don't stop"), ranges("# don't stop", "python"))
        assertEquals(listOf("-- it's fine"), ranges("-- it's fine", "sql"))
        assertEquals(listOf("fn"), ranges("fn f<'a>(x: &'a str)", "rust"))
        assertEquals(listOf("def", "\"a\""), ranges("def x = \"a\"", "python"))
    }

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

        // While streaming, the tail stays inline until its paragraph is followed by more.
        assertNull(renderer.render("[OpenAI](https://openai.com)", live = true).single().sourceLink)
        assertEquals(
            "https://openai.com",
            renderer
                .render("[OpenAI](https://openai.com)\n\nSuite", live = true)
                .first()
                .sourceLink,
        )
        assertEquals(
            "https://openai.com",
            renderer.render("[OpenAI](https://openai.com)").single().sourceLink,
        )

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
        val page = clip.copy(kind = "code", name = "demo.HTML")
        assertNull(media.resolve("here", listOf(page)))
        assertEquals(page, media.resolve("here", listOf(page), allowHtml = true))
        assertNull(media.resolve("other", listOf(page), allowHtml = true))
        assertNull(
            media.resolve("here", listOf(page.copy(name = "demo.html.txt")), allowHtml = true)
        )
        assertNull(
            ArtifactSpan("legacy", page.path()).resolve("here", listOf(page), allowHtml = true)
        )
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
