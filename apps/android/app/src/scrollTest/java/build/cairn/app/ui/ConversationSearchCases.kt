package build.cairn.app.ui

import android.app.Application
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.*
import build.cairn.contracts.SnoozeTrigger
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import kotlinx.coroutines.flow.first
import okhttp3.mockwebserver.*
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test

abstract class ConversationSearchCases {
    protected open fun captureReader() {}

    @get:Rule val compose = createComposeRule()

    private val first =
        Chat(
            id = "46d045dd-9bce-51e3-8a99-65aa9384efc9",
            title = "Préparer le déploiement",
            status = "succeeded",
            unread = true,
            updatedAt = 120,
            readAt = 110,
        )
    private val second =
        first.copy(
            id = "46d045dd-9bce-51e3-8a99-65aa9384efca",
            title = "Second",
            updatedAt = 100,
            readAt = 90,
        )
    private var chats by mutableStateOf(listOf(first, second))
    private var account by mutableStateOf("owner")
    @Volatile private var revision = "1"
    @Volatile private var groupIds = listOf(first.id)
    @Volatile private var groupTwoIds = emptyList<String>()
    @Volatile private var groupWriteGate: CountDownLatch? = null
    @Volatile private var replyChanged = false
    @Volatile private var groupDeleted = false
    @Volatile private var groupCount = 1
    @Volatile private var installation = "fixture"
    private lateinit var restoration: StateRestorationTester
    private val failNextOrganization = AtomicBoolean(false)
    private val calls = CopyOnWriteArrayList<Pair<String, String>>()
    private val opened = mutableListOf<String>()
    private val joined = mutableListOf<String>()

    private fun results(body: String): String {
        if (replyChanged)
            return """{"hits":[],"nextCursor":null,"stale":${body.contains("open")}}"""
        if (!body.contains("cursor") && !body.contains("open"))
            return """{"hits":[],"nextCursor":"page2","stale":false}"""
        fun hit(index: Int) =
            """{"anchor":{"chatId":"${first.id}","source":"agent","entryId":"old","revision":"1","occurrence":$index},"title":"Préparer le déploiement","matched":"migration","before":"Étape $index · Préparation\n\nLa nouvelle structure est prête. Le service reste accessible pendant la ","after":" sans interruption.\n\nLes écritures sont vérifiées sur les deux versions avant la bascule. On peut revenir en arrière tant que l’ancien schéma est conservé.\n\nLes contrôles ont réussi sur les trois environnements de test." ,"updatedAt":10}"""
        val hits =
            when {
                !body.contains("open") -> listOf(hit(0), hit(1))
                body.contains("\"occurrence\":1") -> listOf(hit(1))
                else -> listOf(hit(0))
            }
        return """{"hits":[${hits.joinToString(",")}],"nextCursor":null,"latestRevision":"$revision","stale":false}"""
    }

    private fun groups(): String {
        if (groupDeleted) return """{"groups":[]}"""
        val main =
            """{"id":"launch","name":"Launch","chatIds":${wireJson.encodeToString(groupIds)}}"""
        val others =
            (2..groupCount).map {
                val ids = if (it == 2) groupTwoIds else emptyList()
                """{"id":"g$it","name":"Group $it","chatIds":${wireJson.encodeToString(ids)}}"""
            }
        return """{"groups":[${(listOf(main) + others).joinToString(",")}]}"""
    }

    private fun journey(restore: Boolean = false, initialGroups: Int = 1, check: () -> Unit) {
        groupCount = initialGroups
        MockWebServer().use { server ->
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path = request.requestUrl!!.encodedPath
                        val payload = request.body.readUtf8()
                        calls += path to payload
                        if (path.endsWith("/snoozes") && payload.contains("\"restore\""))
                            return MockResponse()
                                .setResponseCode(409)
                                .setBody("""{"error":"Changed"}""")
                        if (path.endsWith("/chats/organize")) {
                            if (!payload.contains("\"kind\":\"list\""))
                                groupWriteGate?.let { check(it.await(30, TimeUnit.SECONDS)) }
                            if (failNextOrganization.getAndSet(false))
                                return MockResponse().setResponseCode(503)
                            if (payload.contains("\"kind\":\"delete\"")) {
                                if (payload.contains("\"groupId\":\"launch\"")) groupDeleted = true
                                else if (payload.contains("\"groupId\":\"g2\"")) groupCount = 1
                            }
                        }
                        val body =
                            when {
                                path.endsWith("/account/session") ->
                                    """{"authenticated":true,"csrf":"fixture","account":{"id":"owner","email":"owner@example.test"},"installations":[{"id":"$installation","name":"Fixture","role":"owner","online":true}]}"""
                                path.endsWith("/hook-rules") -> """{"rules":[]}"""
                                path.endsWith("/chats/search") -> results(payload)
                                path.endsWith("/chats/organize") -> groups()
                                path.endsWith("/reads") -> """{"read":1,"readAt":121}"""
                                path.endsWith("/snoozes") ->
                                    """{"chatId":"${first.id}","snoozedUntil":1800000000000}"""
                                else -> emptyCollectionBody(path)
                            }
                        return MockResponse()
                            .setHeader("Content-Type", "application/json")
                            .setBody(body)
                    }
                }
            val vault =
                object : SessionVault {
                    override fun read(origin: String): String? = null

                    override fun write(origin: String, cookie: String?) = Unit
                }
            val vm =
                CairnViewModel(
                    ApplicationProvider.getApplicationContext<Application>(),
                    vault,
                    beaconOrigin = "",
                )
            val origin = server.url("/").toString()
            FixtureUi(compose).use { fixture ->
                val tester =
                    if (restore) StateRestorationTester(compose).also { restoration = it } else null
                fixture.setContent(vm, tester) {
                    var connected by remember { mutableStateOf(false) }
                    LaunchedEffect(Unit) {
                        vm.state.first { it.ready }
                        vm.connect(origin)
                        connected = true
                    }
                    if (connected) {
                        val state by vm.state.collectAsState()
                        val snapshot = LiveSnapshot(state = LiveState(chats = chats))
                        CompositionLocalProvider(LocalFilSnapshot provides snapshot) {
                            CairnTheme {
                                Box(Modifier.systemBarsPadding()) {
                                    SearchScreen(
                                        vm,
                                        state.copy(
                                            session =
                                                state.session.copy(
                                                    account = CairnAccount(account, "")
                                                )
                                        ),
                                        {},
                                        { opened += it },
                                        {},
                                        {},
                                        {},
                                        joinLatest = { joined += it },
                                    )
                                }
                            }
                        }
                    }
                }
                waitFor(hasTestTag("search-field"))
                check()
            }
        }
    }

    private fun waitFor(matcher: SemanticsMatcher) {
        compose.waitUntil(30_000) { compose.onAllNodes(matcher).fetchSemanticsNodes().isNotEmpty() }
    }

    @Test
    fun openingAnOldOccurrenceKeepsNewActivityUnreadAndRemovesDeletedPassages() = journey {
        compose.runOnIdle { chats = listOf(first.copy(status = "running"), second) }
        compose.onNodeWithTag("search-field").performTextInput("migration")
        waitFor(hasTestTag("passage-0"))
        compose.onNodeWithTag("search-results").performScrollToNode(hasTestTag("passage-1"))
        compose.onNodeWithTag("passage-1").performScrollTo().performClick()
        waitFor(hasTestTag("passage-reader"))
        compose.onNodeWithTag("passage-reader").assertTextContains("Étape 1", substring = true)
        compose.onNodeWithText("Précédent").performClick()
        waitFor(hasTestTag("passage-reader") and hasText("Étape 0", substring = true))
        revision = "2"
        compose.mainClock.advanceTimeBy(6100)
        waitFor(hasText("Nouvelle activité", substring = true))
        captureReader()
        compose.runOnIdle { chats = listOf(second) }
        waitFor(hasText("Ce passage a changé ou n’est plus disponible."))
        compose.onNodeWithText("Retour aux résultats").performClick()
        compose.onNodeWithTag("passage-0").assertDoesNotExist()
        assertTrue(opened.isEmpty())
        assertTrue(joined.isEmpty())
        assertFalse(calls.any { it.first.endsWith("/reads") || it.first.endsWith("/stream") })
        compose.runOnIdle { account = "other" }
        compose.onNodeWithTag("search-field").assert(!hasText("migration", substring = true))
    }

    private fun openFirstGroupMatch(changeBeforeOpen: Boolean = false) {
        compose.onNodeWithText("Tous les groupes").performScrollTo().performClick()
        waitFor(hasText("Launch"))
        compose.onNodeWithText("Launch").performClick()
        compose.onNodeWithTag("search-field").performTextInput("migration")
        waitFor(hasTestTag("passage-0"))
        replyChanged = changeBeforeOpen
        compose.onNodeWithTag("passage-0").performScrollTo().performClick()
    }

    @Test
    fun restorationKeepsTheFilterAndNeverSearchesAnotherInstallationOrAccount() =
        journey(restore = true) {
            openFirstGroupMatch()
            waitFor(hasTestTag("passage-reader"))
            compose.onNodeWithText("Retour aux résultats").performClick()
            calls.clear()
            restoration.emulateSavedInstanceStateRestore()
            waitFor(hasTestTag("passage-0"))
            val searches = calls.filter { it.first.endsWith("/chats/search") }
            assertTrue(searches.isNotEmpty())
            assertTrue(searches.all { it.second.contains("\"groupId\":\"launch\"") })
            compose.onNodeWithTag("search-field").assertTextContains("migration", substring = true)

            calls.clear()
            installation = "another"
            restoration.emulateSavedInstanceStateRestore()
            waitFor(hasTestTag("search-field"))
            compose.mainClock.advanceTimeBy(600)
            compose.onNodeWithTag("search-field").assert(!hasText("migration", substring = true))
            assertFalse(calls.any { it.first.endsWith("/chats/search") })

            compose.onNodeWithTag("search-field").performTextInput("migration")
            waitFor(hasTestTag("passage-0"))
            compose.runOnIdle { account = "other" }
            compose.onNodeWithTag("search-field").assert(!hasText("migration", substring = true))
            compose.onNodeWithTag("passage-0").assertDoesNotExist()
        }

    @Test
    fun deletingAnotherGroupPreservesTheQueueAndSearchScope() =
        journey(initialGroups = 2) {
            fun delete(index: Int, name: String) {
                compose.onNodeWithText("Mes groupes").performScrollTo().performClick()
                waitFor(hasText(name, substring = true))
                compose.onAllNodesWithText("Supprimer")[index].performScrollTo().performClick()
                waitFor(hasText("Supprimer le groupe ?"))
                compose.onNodeWithTag("group-edit-confirm").performClick()
                compose.waitUntil(30_000) {
                    compose.onAllNodes(isDialog()).fetchSemanticsNodes().isEmpty()
                }
            }

            compose.onNodeWithText("Tous les groupes").performScrollTo().performClick()
            waitFor(hasText("Launch"))
            compose.onNodeWithText("Launch").performClick()
            delete(1, "Group 2 (0)")
            assertEquals(1, groupCount)
            compose.onNodeWithText("Launch").performScrollTo().assertIsDisplayed()
            compose.onNodeWithText("Tout sélectionner").performScrollTo().performClick()
            compose.onNodeWithText("Désélectionner (1)").performScrollTo().performClick()
            compose.onNodeWithTag("search-field").performTextInput("migration")
            waitFor(hasTestTag("passage-0"))
            assertTrue(
                calls
                    .last { it.first.endsWith("/chats/search") }
                    .second
                    .contains("\"groupId\":\"launch\"")
            )

            compose.onNodeWithTag("search-field").performTextClearance()
            delete(0, "Launch (1)")
            assertTrue(groupDeleted)
            compose.onNodeWithText("Tous les groupes").performScrollTo().assertIsDisplayed()
        }

    @Test
    open fun creatingAndRenamingGroupsCountWholeUnicodeCodePoints() = journey {
        compose.onNodeWithText("Mes groupes").performScrollTo().performClick()
        val editor = compose.onNodeWithTag("group-name")
        val save = compose.onNodeWithTag("group-edit-confirm")
        for ((label, kind) in listOf("Créer un groupe" to "create", "Renommer" to "rename")) {
            waitFor(hasText(label))
            compose.onNodeWithText(label).assertIsDisplayed().performClick()
            waitFor(hasTestTag("group-name"))
            val name = kind.first().toString().repeat(79) + "🚀"
            editor.performTextReplacement(name + "X")
            editor.assertTextContains(name + "X")
            save.assertIsNotEnabled()
            editor.performTextReplacement(name)
            save.assertIsEnabled().performClick()
            compose.waitUntil(10_000) {
                compose.onAllNodesWithTag("group-name").fetchSemanticsNodes().isEmpty()
            }
            assertTrue(
                calls.any { it.second.contains("\"kind\":\"$kind\"") && it.second.contains(name) }
            )
        }
    }

    @Test
    open fun savingAGroupLocksTheEditorAndAFailureKeepsTheDraftForRetry() = journey {
        compose.onNodeWithText("Mes groupes").performScrollTo().performClick()
        waitFor(hasText("Renommer"))
        compose.onNodeWithText("Renommer").performScrollTo().performClick()
        val name = compose.onNodeWithTag("group-name")
        val save = compose.onNodeWithTag("group-edit-confirm")
        val cancel = compose.onNode(hasText("Annuler") and hasAnyAncestor(isDialog()))
        name.performTextReplacement("Launch draft")
        val rename = CountDownLatch(1)
        groupWriteGate = rename
        try {
            save.performClick()
            compose.waitUntil(10_000) { calls.any { it.second.contains("\"kind\":\"rename\"") } }
            name.assertIsNotEnabled()
            cancel.assertIsNotEnabled()
            save.assertIsNotEnabled()
            failNextOrganization.set(true)
        } finally {
            rename.countDown()
        }

        waitFor(hasText("Modification impossible. Réessayez."))
        name.assertIsEnabled().assertTextContains("Launch draft")
        cancel.assertIsEnabled()
        name.performTextReplacement("Launch final")
        save.assertIsEnabled().performClick()
        compose.waitUntil(10_000) {
            compose.onAllNodesWithTag("group-name").fetchSemanticsNodes().isEmpty()
        }
        assertTrue(
            calls.last { it.first.endsWith("/chats/organize") }.second.contains("Launch final")
        )
    }

    @Test
    fun groupFilterCanStillBeClearedWhenTheListShrinks() =
        journey(initialGroups = 7) {
            compose.onNodeWithText("Mes groupes").performScrollTo().performClick()
            waitFor(hasTestTag("group-filter"))
            compose.onNodeWithTag("group-filter").performTextInput("Group 7")
            waitFor(hasText("Group 7 (0)"))
            groupCount = 6
            compose.mainClock.advanceTimeBy(30_100)
            compose.waitUntil(30_000) {
                compose.onAllNodesWithText("Group 7 (0)").fetchSemanticsNodes().isEmpty()
            }
            compose.onNodeWithTag("group-filter").performTextClearance()
            waitFor(hasText("Launch (1)"))
        }

    @Test
    fun joiningLatestUsesTheDedicatedCallbackInsteadOfResumingPausedHistory() = journey {
        openFirstGroupMatch()
        waitFor(hasTestTag("passage-reader"))
        compose.onNodeWithText("Rejoindre la fin").performClick()
        compose.runOnIdle {
            assertEquals(listOf(first.id), joined)
            assertTrue(opened.isEmpty())
        }
    }

    @Test
    fun aDeletedGroupKeepsTheSearchScopedUntilItsFilterIsExplicitlyCleared() = journey {
        openFirstGroupMatch()
        waitFor(hasTestTag("passage-reader"))
        compose.onNodeWithText("Retour aux résultats").performClick()
        val searches = calls.count { it.first.endsWith("/chats/search") }
        groupDeleted = true
        compose.mainClock.advanceTimeBy(30_100)
        val clear = "Groupe indisponible · Retirer le filtre"
        waitFor(hasText(clear))
        compose.mainClock.advanceTimeBy(600)
        compose.onNodeWithText("Tous les groupes").assertDoesNotExist()
        compose.onNodeWithTag("passage-0").assertDoesNotExist()
        assertEquals(searches, calls.count { it.first.endsWith("/chats/search") })
        compose.onNodeWithText(clear).performClick()
        waitFor(hasTestTag("passage-0"))
        assertFalse(calls.last { it.first.endsWith("/chats/search") }.second.contains("groupId"))
    }

    @Test
    fun changingGroupMembershipKeepsAnUnrelatedPassageOpenAndRecoversAfterAnError() = journey {
        openFirstGroupMatch()
        waitFor(hasTestTag("passage-reader"))
        val count = calls.count { it.first.endsWith("/chats/search") }
        groupIds = listOf(first.id, second.id)
        compose.mainClock.advanceTimeBy(30_100)
        compose.waitUntil(30_000) { calls.count { it.first.endsWith("/chats/search") } > count }
        compose.onNodeWithTag("passage-reader").assertTextContains("Étape 0", substring = true)
        assertEquals(
            1,
            calls.count { it.first.endsWith("/chats/search") && it.second.contains("open") },
        )
        failNextOrganization.set(true)
        compose.mainClock.advanceTimeBy(30_100)
        compose.waitUntil(30_000) { !failNextOrganization.get() }
        compose.onNodeWithTag("passage-reader").assertTextContains("Étape 0", substring = true)
        groupIds = listOf(second.id)
        compose.mainClock.advanceTimeBy(60_100)
        waitFor(hasText("Ce passage a changé ou n’est plus disponible."))
    }

    private fun returnToFreshGroupResults() {
        compose.onNodeWithText("Retour aux résultats").performClick()
        waitFor(hasText("Aucun passage correspondant."))
        compose.onNodeWithTag("passage-0").assertDoesNotExist()
        val payload = calls.last { it.first.endsWith("/chats/search") }.second
        assertTrue(payload.contains("\"groupId\":\"launch\""))
        assertTrue(payload.contains("\"query\":\"migration\""))
        assertFalse(payload.contains("open") || payload.contains("cursor"))
    }

    @Test
    fun returningFromAStaleHitRestartsTheScopedSearchWithoutItsCursor() = journey {
        openFirstGroupMatch(changeBeforeOpen = true)
        waitFor(hasText("Ce passage a changé ou n’est plus disponible."))
        returnToFreshGroupResults()
    }

    @Test
    fun nextMatchKeepsThePreviousMatchInvalidationUntilReturningToResults() = journey {
        compose.runOnIdle { chats = listOf(first.copy(status = "running"), second) }
        openFirstGroupMatch()
        waitFor(hasTestTag("passage-reader"))
        revision = "2"
        compose.mainClock.advanceTimeBy(6100)
        waitFor(hasText("Nouvelle activité", substring = true))
        compose.onNodeWithText("Suivant").performClick()
        waitFor(hasTestTag("passage-reader") and hasText("Étape 1", substring = true))
        compose.onNodeWithText("Rejoindre la fin").assertExists()
        replyChanged = true
        returnToFreshGroupResults()
    }

    @Test
    fun completionBeforeTheNextPollAlsoRefreshesResults() = journey {
        compose.runOnIdle { chats = listOf(first.copy(status = "running"), second) }
        openFirstGroupMatch()
        waitFor(hasTestTag("passage-reader"))
        replyChanged = true
        compose.runOnIdle { chats = listOf(first, second) }
        waitFor(hasText("Nouvelle activité", substring = true))
        returnToFreshGroupResults()
        assertEquals(
            1,
            calls.count { it.first.endsWith("/chats/search") && it.second.contains("open") },
        )
    }

    @Test
    fun queueConfirmsObservedReadAdvancesAndAddsToAPersonalGroup() = journey {
        compose.onNodeWithText("Sélectionner la première").performScrollTo().performClick()
        compose.onNodeWithText("Marquer comme lues").performScrollTo().performClick()
        assertFalse(calls.any { it.first.endsWith("/reads") })
        compose.runOnIdle { chats = listOf(first.copy(readAt = 210), second) }
        waitFor(hasText("L’activité a changé.", substring = true))
        compose.onNodeWithText("Confirmer").assertDoesNotExist()
        assertFalse(calls.any { it.first.endsWith("/reads") })
        compose.onNodeWithText("Sélectionner la première").performScrollTo().performClick()
        compose.onNodeWithText("Marquer comme lues").performScrollTo().performClick()
        compose.onNodeWithText("Confirmer").performClick()
        waitFor(hasContentDescription("Sélectionner Second") and isOn())
        assertTrue(
            calls.single { it.first.endsWith("/reads") }.second.contains("\"finishedAt\":210")
        )
        waitFor(hasText("Ajouter au groupe"))
        compose.onNodeWithText("Ajouter au groupe").performScrollTo().performClick()
        compose.onNodeWithText("Launch").performClick()
        compose.waitUntil(10_000) {
            calls.any { it.first.endsWith("/chats/organize") && it.second.contains(second.id) }
        }
        waitFor(hasText("Tout sélectionner"))
        compose.onNodeWithText("Tous les groupes").performScrollTo().assertIsDisplayed()
        compose.onNodeWithContentDescription("Sélectionner Second").assertIsOff()
    }

    @Test
    fun lateMembershipEditsKeepANewerSearchReaderAndQueueSelection() =
        journey(initialGroups = 2) {
            val add = CountDownLatch(1)
            groupWriteGate = add
            try {
                compose.onNodeWithText("Sélectionner la première").performScrollTo().performClick()
                waitFor(hasText("Ajouter au groupe"))
                compose.onNodeWithText("Ajouter au groupe").performScrollTo().performClick()
                compose.onNodeWithText("Group 2").performClick()
                compose.waitUntil(10_000) { calls.any { it.second.contains("\"kind\":\"add\"") } }
                openFirstGroupMatch()
                waitFor(hasTestTag("passage-reader"))

                // The response also includes a concurrent addition to Launch. Its fresh scan
                // tells us the client has applied the response while the reader is open.
                calls.clear()
                groupTwoIds = listOf(first.id)
                groupIds = listOf(first.id, second.id)
            } finally {
                add.countDown()
            }
            compose.waitUntil(30_000) {
                calls.any { it.first.endsWith("/chats/search") && !it.second.contains("open") }
            }
            compose.onNodeWithTag("passage-reader").assertTextContains("Étape 0", substring = true)
            compose.onNodeWithText("Retour aux résultats").performClick()
            compose.onNodeWithTag("search-field").performTextClearance()
            compose.onNodeWithText("Launch").performScrollTo().assertIsDisplayed()

            val remove = CountDownLatch(1)
            groupWriteGate = remove
            try {
                compose.onNodeWithText("Sélectionner la première").performScrollTo().performClick()
                compose.onNodeWithText("Retirer du groupe").performScrollTo().performClick()
                compose.waitUntil(10_000) {
                    calls.any { it.second.contains("\"kind\":\"remove\"") }
                }
                compose.onNodeWithText("Suivante").performScrollTo().performClick()
                groupIds = listOf(second.id)
            } finally {
                remove.countDown()
            }
            waitFor(hasText("Retirer du groupe") and isEnabled())
            compose.onNodeWithContentDescription("Sélectionner ${first.title}").assertDoesNotExist()
            compose.onNodeWithContentDescription("Sélectionner Second").assertIsOn()
        }

    @Test
    fun restoringARescheduledReminderKeepsItsSelectionOnConflict() = journey {
        val deadline = System.currentTimeMillis() + 60_000
        compose.runOnIdle {
            chats =
                listOf(
                    first.copy(
                        lastActivityAt = 115,
                        snoozedUntil = deadline,
                        snoozeTrigger = SnoozeTrigger.attention,
                    ),
                    second.copy(snoozedUntil = deadline + 60_000),
                )
        }
        compose.onNodeWithText("Reportées").performScrollTo().performClick()
        compose.onNodeWithText("Sélectionner la première").performScrollTo().performClick()
        compose.onNodeWithText("Lever le report").performScrollTo().performClick()
        compose.onNodeWithText("Confirmer").performClick()
        waitFor(hasText("L’activité a changé.", substring = true))
        val payload = calls.single { it.first.endsWith("/snoozes") }.second
        assertTrue(payload.contains("\"finishedAt\":115"))
        assertTrue(payload.contains("\"until\":$deadline"))
        assertTrue(payload.contains("\"trigger\":\"attention\""))
        compose.onNodeWithContentDescription("Sélectionner ${first.title}").assertIsOn()
        compose.onNodeWithContentDescription("Sélectionner Second").assertIsOff()
    }

    @Test
    fun readingASnoozedConversationSendsItsExactTriggerAndDeadline() = journey {
        val deadline = System.currentTimeMillis() + 60_000
        compose.runOnIdle {
            chats =
                listOf(first.copy(snoozedUntil = deadline, snoozeTrigger = SnoozeTrigger.attention))
        }
        compose.onNodeWithText("Reportées").performScrollTo().performClick()
        compose.onNodeWithText("Sélectionner la première").performScrollTo().performClick()
        compose.onNodeWithText("Marquer comme lues").performScrollTo().performClick()
        compose.onNodeWithText("Confirmer").performClick()
        compose.waitUntil(20_000) { calls.any { it.first.endsWith("/reads") } }
        val payload = calls.single { it.first.endsWith("/reads") }.second
        assertTrue(payload.contains("\"snoozedUntil\":$deadline"))
        assertTrue(payload.contains("\"snoozeTrigger\":\"attention\""))
    }

    @Test
    fun snoozeUntilAttentionIncludesTheObservedActivityAndDeadline() = journey {
        compose.onNodeWithText("Sélectionner la première").performScrollTo().performClick()
        compose.onNodeWithText("Reporter").performScrollTo().performClick()
        compose.onNodeWithText("Nouvelle activité").performScrollTo().performClick()
        compose.onNodeWithText("Prochaine intervention").performClick()
        compose.onNode(hasText("Reporter") and hasAnyAncestor(isDialog())).performClick()
        compose.waitUntil(10_000) { calls.any { it.first.endsWith("/snoozes") } }
        val payload = calls.single { it.first.endsWith("/snoozes") }.second
        assertTrue(payload.contains("\"finishedAt\":110"))
        assertTrue(payload.contains("\"trigger\":\"attention\""))
        assertTrue(payload.contains("\"until\":"))
        // The server returned a different deadline. Do not select the next conversation.
        waitFor(hasText("L’activité a changé.", substring = true))
        compose.onNodeWithContentDescription("Sélectionner Second").assertIsOff()
    }
}
