package build.cairn.app.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import build.cairn.app.data.*

@Composable
fun ChatScreen(
    vm: CairnViewModel,
    state: Workspace,
    id: String?,
    initialAgent: String = MAIN_AGENT_ID,
    initialProject: String = "",
    proposeAgent: Boolean = false,
    composerFocusRequest: Int = 0,
    openChat: (String) -> Unit,
    back: () -> Unit = {},
    create: () -> Unit = back,
    leave: () -> Unit = back,
    openConnections: () -> Unit = {},
    openSettings: () -> Unit = {},
    openTab: (String) -> Unit = {},
    filProject: String? = null,
    chooseFilProject: (String?) -> Unit = {},
    initialDraft: String = "",
    openDraft: (String) -> Unit = {},
    openCandidate: (String) -> Unit = openChat,
) {
    val conversations = rememberFilConversations(vm, state)
    val (draftKey, page) =
        if (id != null) id to ""
        else rememberNewDraft(vm, initialDraft, ConversationTarget(initialAgent, initialProject))
    if (id == null) {
        DisposableEffect(draftKey) {
            vm.showDraft(draftKey)
            onDispose { vm.hideDraft(draftKey) }
        }
        // Sent by the page this one replaced, as when the phone was turned meanwhile.
        val sentTo = vm.sentDrafts[draftKey]
        LaunchedEffect(sentTo) { if (sentTo != null) openChat(sentTo) }
    }
    key(id, page) {
        Box(Modifier.fillMaxSize().testTag("chat-page:$id").semantics { selected = true }) {
            ChatPage(
                vm,
                state,
                id,
                conversations,
                initialAgent = initialAgent,
                initialProject = initialProject,
                proposeAgent = proposeAgent,
                composerFocusRequest = composerFocusRequest,
                openChat = openChat,
                back = back,
                create = create,
                leave = leave,
                openConnections = openConnections,
                openSettings = openSettings,
                openTab = openTab,
                filProject = filProject,
                chooseFilProject = chooseFilProject,
                draftKey = draftKey,
                page = page,
                openDraft = openDraft,
                openCandidate = openCandidate,
            )
        }
    }
}
