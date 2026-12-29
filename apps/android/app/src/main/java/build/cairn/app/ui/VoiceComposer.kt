package build.cairn.app.ui

import android.Manifest
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.SecureFlagPolicy
import build.cairn.app.data.*
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch

/** A menu or permission dialog can outlive a transition into editing a queued message. */
internal fun ComposerState.dictationAction(open: () -> Unit): (() -> Unit)? =
    if (editing != null) null else ({ if (editing == null) open() })

/** An unresolved conversation is distinct from a conversation outside any project. */
internal fun dictationProject(
    chatId: String?,
    chat: Chat?,
    selected: String,
    retained: VoiceDraft?,
): String? =
    when {
        chatId == null -> selected
        chat != null -> chat.projectId.orEmpty()
        else -> retained?.project
    }

/** The private answer field can appear while this composer stays mounted. */
@Composable
internal fun StopVoiceWhenCovered(voice: VoiceDraft, questions: List<String>, covered: Boolean) {
    val existing = remember(voice) { questions.toSet() }
    val newQuestion = questions.any { it !in existing }
    LaunchedEffect(voice, covered, newQuestion) {
        if (covered || newQuestion) voice.stop()
    }
}

@Composable
internal fun VoiceComposer(
    vm: CairnViewModel,
    draftKey: String,
    draftScope: String,
    composer: ComposerState,
    chatId: String?,
    project: String,
    projectName: String?,
    enabled: Boolean,
    open: Boolean,
    show: (Boolean) -> Unit,
) {
    val voice = vm.dictations[draftKey]
    val context = LocalContext.current.applicationContext
    val jobScope = rememberCoroutineScope()
    val lexicon = remember(project, draftScope) { ProjectLexicon(context, draftScope, project) }
    var chooserVocabulary by remember(lexicon, voice) { mutableStateOf("") }
    val vocabulary = voice?.vocabulary ?: chooserVocabulary
    fun updateVocabulary(value: String) {
        if (voice == null) chooserVocabulary = value else voice.vocabulary = value
    }
    var notice by remember(lexicon, voice) { mutableStateOf("") }
    var loaded by remember(lexicon, voice) { mutableStateOf(voice != null) }
    val valid = validLexicon(vocabulary)
    var nodes by remember(chatId) { mutableStateOf<List<DictationNode>?>(null) }
    var loading by remember { mutableStateOf(false) }
    val permission =
        rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { allowed ->
            notice =
                if (allowed) "Micro autorisé. Choisissez où dicter."
                else "Micro refusé. Autorisez-le dans les paramètres Android."
        }

    if (voice != null) {
        val currentText = composer.text
        SideEffect { voice.follow(currentText) }
        val window = LocalWindowInfo.current
        LaunchedEffect(voice) {
            // The chooser releases focus as it closes. Stop at the next modal or app switch.
            snapshotFlow { window.isWindowFocused }.first { it }
            snapshotFlow { window.isWindowFocused }.first { !it }
            voice.stop()
        }
        DisposableEffect(voice) {
            // Leaving the page ends capture. Review still belongs to the original draft.
            onDispose { voice.stop() }
        }
        androidx.lifecycle.compose.LifecycleEventEffect(
            androidx.lifecycle.Lifecycle.Event.ON_STOP
        ) {
            voice.stop()
        }
        Row(
            Modifier.fillMaxWidth().padding(horizontal = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            TextButton(
                onClick = {
                    if (voice.phase == VoicePhase.Listening) voice.stop()
                    show(true)
                },
                modifier = Modifier.weight(1f).testTag("voice-status"),
            ) {
                Text(
                    when (voice.phase) {
                        VoicePhase.Listening -> "Micro actif · arrêter"
                        VoicePhase.AwaitingConsent -> "Confirmer la destination"
                        VoicePhase.Transcribing -> "Transcription…"
                        VoicePhase.Review -> "Relire la dictée"
                        VoicePhase.Failed -> "Dictée impossible · détails"
                    }
                )
            }
            TextButton({ vm.dictations.cancel(draftKey) }) { Text("Annuler") }
        }
    }
    if (!open) return
    LaunchedEffect(lexicon, voice) {
        if (voice != null || loaded) return@LaunchedEffect
        try {
            chooserVocabulary = lexicon.read()
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            notice = "Impossible de lire le lexique local."
        }
        loaded = true
    }

    fun begin(node: DictationNode?) {
        if (composer.editing != null) return
        if (!context.hasMicrophoneAccess()) {
            permission.launch(Manifest.permission.RECORD_AUDIO)
            return
        }
        if (vm.state.value.busy || draftKey in vm.sendingDrafts) return
        if (!enabled || !loaded || !valid || !vm.canSaveChatDraft(draftKey, draftScope)) return
        val api = if (node == null) null else vm.api
        val draft =
            VoiceDraft(project, composer.editing, node, composer.text, composer.field.selection.max)
        vm.dictations.start(
            draftKey,
            draft,
            vocabulary,
            permitted = {
                vm.canSaveChatDraft(draftKey, draftScope) &&
                    (api == null || vm.state.value.isOwner && vm.api === api)
            },
        ) { target, bytes ->
            checkNotNull(api).transcribe(checkNotNull(chatId), target, bytes) {
                vm.canSaveChatDraft(draftKey, draftScope) &&
                    vm.state.value.isOwner &&
                    vm.api === api
            }
        }
        notice = ""
        show(false)
    }

    AlertDialog(
        properties = DialogProperties(securePolicy = SecureFlagPolicy.SecureOn),
        onDismissRequest = { show(false) },
        title = { Text("Dictée en français") },
        text = {
            Column(
                Modifier.verticalScroll(rememberScrollState()),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                when (voice?.phase) {
                    VoicePhase.Listening -> Button({ voice.stop() }) { Text("Arrêter") }
                    VoicePhase.AwaitingConsent -> {
                        val destination = checkNotNull(voice.node)
                        Text(
                            "Envoyer le son via cette installation à ${destination.name} (${destination.id}) pour transcription en français ?"
                        )
                        Button(
                            { voice.approved.complete(Unit) },
                            enabled = enabled && chatId != null,
                        ) {
                            Text("Envoyer le son pour transcription")
                        }
                    }
                    VoicePhase.Transcribing -> {
                        Text("Transcription en cours…")
                        LinearProgressIndicator()
                    }
                    VoicePhase.Failed ->
                        Text(voice.failure, color = MaterialTheme.colorScheme.error)
                    VoicePhase.Review -> {
                        Text("Original", style = MaterialTheme.typography.labelLarge)
                        Text(voice.original)
                        val (reviewed, edit) =
                            protectedEditor(voice.reviewed) {
                                if (it.length <= 50000) voice.reviewed = it
                            }
                        OutlinedTextField(
                            reviewed,
                            edit,
                            label = { Text("Texte à insérer") },
                            modifier = Modifier.testTag("voice-review"),
                        )
                        TextButton({ voice.reviewed = voice.original }) {
                            Text("Rétablir l’original")
                        }
                        TextButton(
                            { voice.reapply() },
                            enabled = loaded && valid,
                        ) {
                            Text("Réappliquer le lexique à l’original")
                        }
                        if (composer.text.length + composer.speechText(voice).length > 50000)
                            Text(
                                "Raccourcissez la dictée pour garder la place des espaces.",
                                color = MaterialTheme.colorScheme.error,
                            )
                    }
                    null -> {
                        Text(
                            "30 s maximum. Relisez le texte avant de l’insérer. Aucun envoi de message automatique."
                        )
                        if (context.localSpeechAvailable()) {
                            Button({ begin(null) }, enabled = enabled && loaded && valid) {
                                Text("Dicter hors ligne sur cet appareil")
                            }
                            Text("Modèle français Android requis. Le son reste sur cet appareil.")
                        } else {
                            Text(
                                "Reconnaissance hors ligne indisponible. Android 12 et un modèle français local sont nécessaires."
                            )
                        }
                        if (chatId != null) {
                            HorizontalDivider()
                            Text(
                                "Sur un nœud, le son transite par l’installation. Confirmez l’envoi au nœud choisi après la dictée."
                            )
                            TextButton(
                                {
                                    loading = true
                                    jobScope.launch {
                                        try {
                                            nodes = vm.api.dictationNodes(chatId)
                                        } catch (e: CancellationException) {
                                            throw e
                                        } catch (_: Exception) {
                                            nodes = emptyList()
                                        } finally {
                                            loading = false
                                        }
                                    }
                                },
                                enabled = !loading,
                            ) {
                                Text("Rechercher les nœuds")
                            }
                            if (loading) LinearProgressIndicator()
                            else if (nodes?.isEmpty() == true)
                                Text(
                                    "Aucun nœud disponible. Réessayez ou choisissez la dictée locale."
                                )
                            else
                                nodes?.forEach { node ->
                                    OutlinedButton(
                                        { begin(node) },
                                        enabled = enabled && loaded && valid,
                                    ) {
                                        Text("Dicter pour ${node.name} (${node.id})")
                                    }
                                }
                        }
                    }
                }
                if (voice == null || voice.phase == VoicePhase.Review) {
                    HorizontalDivider()
                    val (terms, editTerms) =
                        protectedEditor(vocabulary) {
                            if (it.length <= 10400) {
                                if ("[secret retiré]" in it || sensitiveLexicon(it))
                                    notice =
                                        "Secret possible. Ce texte ne peut pas être ajouté au lexique."
                                else {
                                    updateVocabulary(it)
                                    notice = ""
                                }
                            }
                        }
                    OutlinedTextField(
                        terms,
                        editTerms,
                        enabled = loaded,
                        label = {
                            Text(
                                if (project.isEmpty()) "Lexique hors projet"
                                else "Lexique du projet"
                            )
                        },
                        isError = !valid,
                        placeholder = { Text("a cé pé=ACP\nkerne=Cairn") },
                        supportingText = {
                            Text(
                                "64 lignes distinctes expression=terme, 1 à 80 caractères par côté. Conservé sur cet appareil."
                            )
                        },
                        modifier = Modifier.testTag("voice-lexicon"),
                    )
                    val suggestions =
                        (listOfNotNull(projectName) + LocalSkillNames.current)
                            .distinct()
                            .filter {
                                it.length in 1..80 &&
                                    !sensitiveText.containsMatchIn(it) &&
                                    !it.contains('=') &&
                                    !it.contains('\n') &&
                                    !it.contains('\r')
                            }
                            .take(12)
                    var suggest by remember(lexicon) { mutableStateOf(false) }
                    if (suggestions.isNotEmpty()) {
                        TextButton({ suggest = !suggest }) { Text("Suggérer des termes du projet") }
                        if (suggest)
                            suggestions.forEach { term ->
                                val proposed =
                                    listOf(vocabulary, "${term.lowercase()}=$term")
                                        .filter { it.isNotBlank() }
                                        .joinToString("\n")
                                TextButton(
                                    { updateVocabulary(proposed) },
                                    enabled = loaded && validLexicon(proposed),
                                ) {
                                    Text(term)
                                }
                            }
                    }
                    TextButton(
                        {
                            jobScope.launch {
                                try {
                                    lexicon.save(vocabulary)
                                    notice = "Lexique enregistré."
                                } catch (e: CancellationException) {
                                    throw e
                                } catch (_: Exception) {
                                    notice = "Impossible d’enregistrer le lexique."
                                }
                            }
                        },
                        enabled = loaded && valid,
                    ) {
                        Text("Enregistrer le lexique")
                    }
                }
                if (notice.isNotBlank()) Text(notice)
            }
        },
        confirmButton = {
            if (voice?.phase == VoicePhase.Review) {
                TextButton(
                    {
                        if (
                            vm.dictations[draftKey] !== voice ||
                                !vm.canSaveChatDraft(draftKey, draftScope)
                        )
                            return@TextButton
                        composer.insertTranscript(voice)
                        vm.dictations.cancel(draftKey)
                        show(false)
                    },
                    enabled =
                        enabled &&
                            voice.reviewed.isNotBlank() &&
                            composer.speechText(voice).length + composer.text.length <= 50000,
                ) {
                    Text("Insérer dans le brouillon")
                }
            } else if (voice != null) {
                TextButton({ vm.dictations.cancel(draftKey) }) { Text("Abandonner la dictée") }
            }
        },
        dismissButton = { TextButton({ show(false) }) { Text("Fermer") } },
    )
}

/** Completing a mention can keep the original prefix and suffix around the rebased cursor. */
private fun ComposerState.speechPosition(voice: VoiceDraft) =
    mentionAt(text, voice.position)?.end ?: voice.position

private fun ComposerState.speechText(
    voice: VoiceDraft,
    position: Int = speechPosition(voice),
): String {
    val speech = voice.reviewed.trim()
    if (speech.isEmpty()) return ""
    val before = text.getOrNull(position - 1)
    val after = text.getOrNull(position)
    val start =
        before != null && !before.isWhitespace() && before !in "'’([{" && speech.first() !in ".,…)]"
    val end = after != null && !after.isWhitespace() && after !in ".,…)]}" && speech.last() !in "'’"
    return (if (start) " " else "") + speech + (if (end) " " else "")
}

internal fun ComposerState.insertTranscript(voice: VoiceDraft) {
    voice.follow(text)
    val position = speechPosition(voice)
    val inserted = speechText(voice, position)
    if (text.length + inserted.length > 50000) return
    insertReviewedText(position, inserted)
}
