package build.cairn.app.ui

import androidx.activity.ComponentActivity
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import build.cairn.app.data.*
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicReference
import kotlinx.serialization.json.*
import okhttp3.mockwebserver.*
import org.junit.*
import org.junit.Assert.*

abstract class SecretHandoffCases {
    @get:Rule val compose = createAndroidComposeRule<ComponentActivity>()
    private val reference = "op://fixture/item/field"
    private val requests = CopyOnWriteArrayList<JsonObject>()
    private val status = AtomicReference("pending")

    private fun fixture(failFirstList: Boolean = false, test: (CairnApi) -> Unit) {
        MockWebServer().use { server ->
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        if (
                            request.method != "POST" ||
                                request.getHeader("X-CSRF-Token") != "fixture"
                        )
                            return MockResponse().setResponseCode(403)
                        val input = wireJson.parseToJsonElement(request.body.readUtf8()).jsonObject
                        requests += input
                        val action = input.getValue("action").jsonPrimitive.content
                        if (failFirstList && action == "list" && requests.size == 1)
                            return MockResponse().setResponseCode(503)
                        val response =
                            when (request.path) {
                                "/api/secret-requests" ->
                                    when (action) {
                                        "list" ->
                                            """{"agentId":"agent","requests":[{"requestId":"req","status":"${status.get()}","origin":"https://example.test","selector":"#password","expiresAt":2000000000000}]}"""
                                        "approve",
                                        "deny",
                                        "revoke" -> {
                                            status.set(
                                                if (action == "approve") "approved" else "revoked"
                                            )
                                            "{}"
                                        }
                                        else -> return MockResponse().setResponseCode(400)
                                    }
                                "/api/secret-references" ->
                                    when (action) {
                                        "list" ->
                                            """{"profiles":[{"profileId":"profile","revision":"v1","name":"Demo","accountId":"account","reference":"$reference","dependencies":[{"chatId":"chatA","requestId":"req"},{"chatId":"chatB","requestId":"req"}]}],"accounts":[{"id":"account","name":"Test account"}]}"""
                                        "validate" ->
                                            """{"valid":true,"verification":"fixture-version"}"""
                                        "browse" ->
                                            when {
                                                "item" in input ->
                                                    """{"items":[{"id":"field","name":"Test field","reference":"$reference"}]}"""
                                                "vault" in input ->
                                                    """{"items":[{"id":"item","name":"Test item"}]}"""
                                                else ->
                                                    """{"items":[{"id":"fixture","name":"Test vault"}]}"""
                                            }
                                        "save",
                                        "delete" -> "{}"
                                        else -> return MockResponse().setResponseCode(400)
                                    }
                                else -> return MockResponse().setResponseCode(404)
                            }
                        return MockResponse().setBody(response)
                    }
                }
            server.start()
            test(CairnApi(server.url("/"), MemoryVault()).apply { csrf = "fixture" })
        }
    }

    private fun waitFor(label: String) {
        compose.waitUntil(15000) {
            compose.onAllNodesWithText(label).fetchSemanticsNodes().isNotEmpty()
        }
    }

    private fun click(label: String) {
        waitFor(label)
        compose.onNodeWithText(label).performScrollTo().performClick()
    }

    private fun choose(label: String) {
        click("Choisir…")
        waitFor(label)
        compose.onNodeWithText(label).performClick()
    }

    private fun action(name: String): JsonObject {
        compose.waitUntil(15000) { requests.any { it["action"] == JsonPrimitive(name) } }
        return requests.first { it["action"] == JsonPrimitive(name) }
    }

    @Test
    fun idleChatRetriesAnUnavailableListAndRecoversTheRevokeAction() =
        fixture(failFirstList = true) { api ->
            status.set("approved")
            compose.setContent { CairnTheme { SecretRequestsBanner(api, "chat", false) } }
            waitFor("1Password · Demandes privées (1)")
            assertTrue(requests.count { it["action"] == JsonPrimitive("list") } >= 2)
            compose.onNodeWithTag("secret-requests").performClick()
            click("Révoquer")
            assertEquals(JsonPrimitive("req"), action("revoke")["requestId"])
        }

    @Test
    fun approvalUsesOneVersionOfASavedReferenceAndCanBeRevoked() = fixture { api ->
        compose.setContent { CairnTheme { SecretRequestsBanner(api, "chat", false) } }
        waitFor("1Password · Demandes privées (1)")
        compose.onNodeWithTag("secret-requests").performClick()
        waitFor("https://example.test")
        compose.onNodeWithText("#password").assertExists()
        click("Choisir un champ")
        compose.onNodeWithText("Demo").performClick()
        compose.onNodeWithText("Autoriser une fois").assertIsNotEnabled()
        click("Vérifier la référence")
        waitFor("Référence vérifiée")
        click("Autoriser une fois")
        val approval = action("approve")
        assertEquals(JsonPrimitive("fixture-version"), approval["verification"])
        assertEquals(JsonPrimitive("profile"), approval["profileId"])
        assertEquals(JsonPrimitive("v1"), approval["revision"])
        assertFalse("reference" in approval)
        assertFalse("accountId" in approval)
        assertEquals(JsonPrimitive(reference), action("validate")["reference"])
        compose.waitUntil(15000) {
            compose.onAllNodesWithText("Autoriser une fois").fetchSemanticsNodes().isEmpty()
        }
        waitFor("1Password · Demandes privées (1)")
        compose.onNodeWithTag("secret-requests").performClick()
        click("Révoquer")
        assertEquals(JsonPrimitive("req"), action("revoke")["requestId"])
    }

    @Test
    fun directReferenceNeedsNoMetadataAndChangingItRequiresAnotherCheck() = fixture { api ->
        compose.setContent { CairnTheme { SecretRequestsBanner(api, "chat", false) } }
        waitFor("1Password · Demandes privées (1)")
        compose.onNodeWithTag("secret-requests").performClick()
        choose("Test account")
        val field = compose.onNode(hasSetTextAction())
        field.performTextReplacement(reference)
        click("Vérifier la référence")
        waitFor("Référence vérifiée")
        field.performTextReplacement("$reference-new")
        compose.onNodeWithText("Autoriser une fois").assertIsNotEnabled()
        click("Vérifier la référence")
        waitFor("Référence vérifiée")
        click("Autoriser une fois")
        val approval = action("approve")
        assertEquals(JsonPrimitive("fixture-version"), approval["verification"])
        assertEquals(JsonPrimitive("account"), approval["accountId"])
        assertEquals(JsonPrimitive("$reference-new"), approval["reference"])
        assertFalse("profileId" in approval)
        assertTrue(requests.none { it["action"] == JsonPrimitive("browse") })
    }

    @Test
    fun decliningRequiresNoSecretSelection() = fixture { api ->
        compose.setContent { CairnTheme { SecretRequestsBanner(api, "chat", false) } }
        waitFor("1Password · Demandes privées (1)")
        compose.onNodeWithTag("secret-requests").performClick()
        click("Refuser")
        assertEquals(JsonPrimitive("req"), action("deny")["requestId"])
        assertTrue(requests.none { it["action"] == JsonPrimitive("validate") })
    }

    @Test
    fun duplicateRequiresNewSelectionAndCanBrowseAndValidate() = fixture { api ->
        val title = "Références 1Password du navigateur"
        compose.setContent { CairnTheme { AgentSecretReferences(api, "agent", true) } }
        compose.onNodeWithText(title).performClick()
        click("Dupliquer")
        compose.onNodeWithText("Enregistrer la référence").assertIsNotEnabled()
        click("Parcourir les coffres")
        choose("Test vault")
        choose("Test item")
        choose("Test field")
        click("Vérifier la référence")
        waitFor("Référence vérifiée")
        click("Enregistrer la référence")
        val save = action("save")
        assertEquals(JsonPrimitive("fixture-version"), save["verification"])
        assertFalse("profileId" in save)
        assertEquals(JsonPrimitive(reference), save["reference"])
        click("Modifier")
        waitFor("Conversation chatA · Demande req")
        waitFor("Conversation chatB · Demande req")
        click("Retirer la référence")
        click("Confirmer le retrait")
        val delete = action("delete")
        assertEquals(JsonPrimitive("profile"), delete["profileId"])
        assertEquals(JsonPrimitive("v1"), delete["revision"])
        assertFalse("reference" in delete)
    }
}
