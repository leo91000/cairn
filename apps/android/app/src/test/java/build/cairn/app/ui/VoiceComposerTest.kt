package build.cairn.app.ui

import android.Manifest
import android.app.Application
import androidx.compose.ui.text.input.TextFieldValue
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.*
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.*
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

@OptIn(ExperimentalCoroutinesApi::class)
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36])
class VoiceComposerTest {
    private val app = ApplicationProvider.getApplicationContext<Application>()
    private val lexicon = "a cé pé=ACP\nkerne=Cairn\nCairn=wrong\nl'agent=l’agent"

    @Test
    fun frenchTermsUseWholeWordsAndDoNotCascade() {
        assertEquals(
            "N’envoie pas l’agent ACP à Cairn, ni au kerneau.",
            correctFrench("N’envoie pas L'agent A CÉ PÉ à kerne, ni au kerneau.", lexicon),
        )
        assertEquals("AB A bc", correctFrench("a b a bc", "a=A\na b=AB"))
        assertFalse(validLexicon("Cairn=Cairn\ncairn=autre"))
        assertFalse(validLexicon("a=b=c"))
        assertFalse(validLexicon((1..65).joinToString("\n") { "$it=$it" }))
        assertEquals("ACP", correctFrench("a ce\u0301 pe\u0301", lexicon))
        assertEquals("ACP + C++", correctFrench("a cé pé + c++", "$lexicon\nc++=C++"))
    }

    @Test
    fun localReviewKeepsItsOwnConversationAndMovesWithInterveningEdits() = runTest {
        shadowOf(app).grantPermissions(Manifest.permission.RECORD_AUDIO)
        val delayed = CompletableDeferred<String>()
        val dictations = Dictations(app, this, local = { _, _ -> delayed.await() })
        val composerA = ComposerState(ChatDraft(text = "vers |"))
        val composerB = ComposerState(ChatDraft(text = "B"))
        val voice = VoiceDraft("project", null, null, composerA.text, 5)
        dictations.start("a", voice, lexicon, { true }) { _, _ -> error("Local only") }
        runCurrent()
        composerA.field.edit { replace(0, 0, "\$skill ") }
        voice.follow(composerA.text)
        composerA.field.edit { replace(length, length, "collé") }
        voice.stop()
        delayed.complete("kerne")
        advanceUntilIdle()
        assertNull(dictations["b"])
        assertEquals(VoicePhase.Review, dictations["a"]?.phase)
        assertEquals("kerne", voice.original)
        assertEquals("Cairn", voice.reviewed)
        assertEquals("\$skill vers |collé", composerA.text)
        composerA.insertTranscript(voice)
        assertEquals("\$skill vers Cairn |collé", composerA.text)
        assertEquals("B", composerB.text)
    }

    @Test
    fun aReopenedReviewUsesItsOwnLexiconBeforeConversationDetailsArrive() {
        val vocabularies = mapOf("" to "kerne=Outside", "project" to "kerne=Cairn")
        val voice = VoiceDraft("project", null, null, "", 0)
        voice.receive("kerne")
        // A fresh chooser must wait. A retained review already knows its destination.
        assertNull(dictationProject("a", null, "", null))
        val pending = checkNotNull(dictationProject("a", null, "", voice))
        voice.vocabulary = vocabularies.getValue(pending)
        voice.reapply()
        val loaded = Chat(id = "a", projectId = "project")
        assertEquals(pending, dictationProject("a", loaded, "", voice))
        assertEquals("Cairn", voice.reviewed)
        assertEquals("", dictationProject("a", loaded.copy(projectId = null), "", voice))
        assertEquals("project", dictationProject(null, null, "project", null))
    }

    @Test
    fun aRecreatedReviewKeepsItsOwnTemporaryVocabularyAndEdits() = runTest {
        shadowOf(app).grantPermissions(Manifest.permission.RECORD_AUDIO)
        val dictations = Dictations(app, this, local = { _, _ -> "kerne" })
        fun begin(key: String, terms: String) {
            val voice = VoiceDraft("project", null, null, "", 0)
            dictations.start(key, voice, terms, { true }) { _, _ -> error("Local only") }
            advanceUntilIdle()
        }
        begin("a", "kerne=Cairn")
        fun reopen(): VoiceDraft = checkNotNull(dictations["a"])
        reopen().apply {
            reviewed = original
            reapply()
            assertEquals("Cairn", reviewed)
            vocabulary = "kerne=Cairn Mobile"
        }
        begin("b", "kerne=Other")
        val saved = checkNotNull(dictations["b"]).vocabulary
        begin("c", saved)
        assertEquals("Other", checkNotNull(dictations["c"]).reviewed)
        reopen().apply {
            reviewed = original
            reapply()
            assertEquals("Cairn Mobile", reviewed)
            assertEquals("kerne", original)
        }
    }

    @Test
    fun vocabularyRejectsSecretsBeforeOpeningThePreferenceStore() = runTest {
        val token = "ghp_0123456789abcdefghij"
        val store = ProjectLexicon(app, "account", "project")
        for (entry in listOf("$token=alias", "alias=$token", "API_KEY=synthetic-fixture")) {
            assertFalse(validLexicon(entry))
            val failure = runCatching { store.save(entry) }.exceptionOrNull()
            assertTrue(failure is IllegalArgumentException)
        }
    }

    @Test
    fun transcriptAndCorrectionsCannotRetainCredentialPatterns() {
        val token = "ghp_0123456789abcdefghij"
        val voice = VoiceDraft("project", null, null, "", 0)
        voice.vocabulary = lexicon
        voice.receive("kerne $token")
        assertEquals("kerne [secret retiré]", voice.original)
        assertEquals("Cairn [secret retiré]", voice.reviewed)
        voice.vocabulary = "porteur=Bearer"
        voice.receive("porteur SyntheticFixture000")
        assertEquals("[secret retiré]", voice.reviewed)
        assertEquals("porteur SyntheticFixture000", voice.original)
    }

    @Test
    fun insertionMasksAContextualCredentialAndRevokesEarlierConsent() {
        val composer = ComposerState(ChatDraft())
        composer.review.hide(composer.field, "previous synthetic text")
        val previous = composer.text
        composer.insertReviewedText(previous.length, " Bearer ")
        composer.review.include(previous, composer.text)
        assertTrue(composer.review.needsConfirmation(composer.text))
        val voice = VoiceDraft("project", null, null, composer.text, composer.text.length)
        voice.receive("SyntheticFixture000")
        composer.insertTranscript(voice)
        assertEquals("$previous ⟦masqué 2⟧", composer.text)
        assertFalse(composer.review.needsConfirmation(composer.text))
        assertEquals(composer.text, composer.review.forDelivery(composer.text, composer.text))
        assertFalse(composer.draft(null).toString().contains("SyntheticFixture000"))
    }

    @Test
    fun queuedMessageEditsHaveNoDictationAndInvalidateAnOpenMenu() {
        val composer = ComposerState(ChatDraft())
        var openings = 0
        val before = checkNotNull(composer.dictationAction { openings++ })
        composer.editing = "queued"
        assertNull(composer.dictationAction { openings++ })
        before()
        assertEquals(0, openings)
        composer.editing = null
        checkNotNull(composer.dictationAction { openings++ }).invoke()
        assertEquals(1, openings)
    }

    @Test
    fun completedSkillRemainsASeparateWord() {
        for (text in listOf("Use \$fo here", "Use \$for here", "Use \$fmt here")) {
            val composer = ComposerState(ChatDraft(text = text))
            val voice = VoiceDraft("project", null, null, composer.text, 7)
            val mention = checkNotNull(mentionAt(text, 7))
            val completion = insertSkill(TextFieldValue(text), mention, "format")
            composer.field.edit { replace(0, length, completion.text) }
            voice.reviewed = "Cairn"
            composer.insertTranscript(voice)
            assertEquals("Use \$format Cairn here", composer.text)
        }
    }

    @Test
    fun cancellationBeforeConsentNeverTransmitsAudio() = runTest {
        shadowOf(app).grantPermissions(Manifest.permission.RECORD_AUDIO)
        val pcm = byteArrayOf(1, 2, 3, 4)
        val dictations = Dictations(app, this, record = { _, _ -> pcm })
        val voice = VoiceDraft("", null, DictationNode("id", "Choisi"), "", 0)
        var requests = 0
        dictations.start("a", voice, "", { true }) { _, _ ->
            requests++
            "late"
        }
        runCurrent()
        assertEquals(VoicePhase.AwaitingConsent, voice.phase)
        dictations.cancel("a")
        voice.approved.complete(Unit)
        advanceUntilIdle()
        assertEquals(0, requests)
        assertNull(dictations["a"])
        assertArrayEquals(ByteArray(4), pcm)
    }

    @Test
    fun requestUsesOnlyTheChosenNodeAndRevocationCancelsAnInFlightResult() = runTest {
        shadowOf(app).grantPermissions(Manifest.permission.RECORD_AUDIO)
        val node = DictationNode("node", "Choisi")
        val audio = byteArrayOf(1, 2, 3, 4)
        val dictations =
            Dictations(
                app,
                this,
                record = { _, _ -> audio },
                local = { _, _ -> error("No fallback") },
            )
        val delayed = CompletableDeferred<String>()
        val voice = VoiceDraft("project", null, node, "", 0)
        var cancelled = false
        dictations.start("a", voice, lexicon, { true }) { target, pcm ->
            assertSame(node, target)
            assertArrayEquals(byteArrayOf(1, 2, 3, 4), pcm)
            try {
                delayed.await()
            } finally {
                cancelled = true
            }
        }
        runCurrent()
        assertEquals(VoicePhase.AwaitingConsent, voice.phase)
        voice.approved.complete(Unit)
        runCurrent()
        assertEquals(VoicePhase.Transcribing, voice.phase)
        shadowOf(app).denyPermissions(Manifest.permission.RECORD_AUDIO)
        advanceTimeBy(200)
        delayed.complete("trop tard")
        advanceUntilIdle()
        assertTrue(cancelled)
        assertArrayEquals(ByteArray(4), audio)
        assertEquals(VoicePhase.Failed, voice.phase)
        assertEquals("", voice.original)
    }
}
