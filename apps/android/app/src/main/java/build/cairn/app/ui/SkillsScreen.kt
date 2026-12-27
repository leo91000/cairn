@file:OptIn(androidx.compose.material3.ExperimentalMaterial3Api::class)

package build.cairn.app.ui

import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import androidx.lifecycle.viewmodel.compose.viewModel
import build.cairn.app.data.*
import kotlinx.coroutines.CancellationException

/** Skills library: one row per skill, then a full-screen page for the opened one. */
@Composable
fun SkillsScreen(
    vm: CairnViewModel,
    state: Workspace,
    back: () -> Unit = {},
    openAgent: (String) -> Unit = {},
) {
    var query by rememberSaveable { mutableStateOf("") }
    var scope by rememberSaveable { mutableStateOf("all") }
    var opened by rememberSaveable { mutableStateOf<String?>(null) }
    var searching by rememberSaveable { mutableStateOf(false) }
    var adding by rememberSaveable { mutableStateOf(false) }
    var creating by rememberSaveable { mutableStateOf(false) }
    var importing by rememberSaveable { mutableStateOf(false) }
    val workbench = viewModel<SkillWorkbenchModel>(key = "skill-workbench")
    val target = opened?.let(SkillTarget::parse)
    val scroll = rememberScrollState()
    var failed by remember { mutableStateOf(false) }
    // Also while a skill is open: its page tells whether agents can use it.
    Poll("skills", 30_000) {
        failed =
            try {
                vm.refreshSkills()
                false
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                // A signed-out session must still return to the login screen.
                if (e is ApiException && e.status == 401) vm.report(e)
                true
            }
    }
    if (target != null) {
        LaunchedEffect(target) { workbench.open(vm, target) }
        SkillWorkbench(
            vm,
            state,
            workbench,
            opened = { opened = it.key },
            close = {
                opened = null
                workbench.reset()
            },
            openAgent = openAgent,
        )
        return
    }
    val skills =
        state.skills.filter {
            (scope == "all" || it.scope == scope) &&
                "${it.name} ${it.description} ${it.source?.label.orEmpty()}"
                    .contains(query.trim(), true)
        }
    val known = state.skillsLoaded || state.skills.isNotEmpty()
    SignalPage(
        "Skills",
        back,
        Modifier.testTag("skills"),
        action = {
            Row(horizontalArrangement = Arrangement.spacedBy(2.dp)) {
                RoundAction(
                    if (searching) "Fermer la recherche" else "Rechercher",
                    if (searching) CairnIcons.Close else CairnIcons.Search,
                ) {
                    searching = !searching
                    if (!searching) query = ""
                }
                if (state.isOwner)
                    RoundAction(
                        "Ajouter un skill",
                        CairnIcons.Plus,
                        Modifier.testTag("skill-add"),
                        container = signal.ink,
                        content = signal.onInk,
                        outlined = false,
                    ) {
                        vm.clearMessage()
                        adding = true
                    }
            }
        },
        scroll = scroll,
        pinned = {
            if (searching || query.isNotEmpty())
                PinnedSearch("Rechercher un skill", query) { query = it }
            Row(
                Modifier.horizontalScroll(rememberScrollState())
                    .padding(horizontal = 20.dp, vertical = 6.dp),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                SignalChip("Tous", scope == "all", state.skills.size.takeIf { known }) {
                    scope = "all"
                }
                SignalChip(
                    "Globaux",
                    scope == "global",
                    state.skills.count { it.scope == "global" }.takeIf { known },
                ) {
                    scope = "global"
                }
                state.projects
                    .filter { project -> state.skills.any { it.scope == project.id } }
                    .forEach { project ->
                        SignalChip(
                            project.name,
                            scope == project.id,
                            state.skills.count { it.scope == project.id },
                            identityColor(project.id),
                        ) {
                            scope = project.id
                        }
                    }
            }
        },
    ) {
        val (broken, sound) = skills.partition { !it.valid }
        @Composable
        fun rows(listed: List<Skill>) = listed.forEachIndexed { index, skill ->
            if (index > 0) RowDivider()
            SkillRow(skill, scopeLabel(state, skill.scope)) {
                vm.clearMessage()
                opened = SkillTarget(skill.scope, skill.name).key
            }
        }
        if (broken.isNotEmpty()) {
            SignalSection("À corriger", broken.size)
            rows(broken)
        }
        if (sound.isNotEmpty()) {
            if (broken.isNotEmpty()) SignalSection("Prêts", sound.size)
            rows(sound)
        }
        if (!known) Unlisted("Skills indisponibles.", failed)
        else if (skills.isEmpty())
            Empty(
                if (state.skills.isEmpty()) "Aucun skill" else "Aucun résultat",
                when {
                    state.skills.isNotEmpty() -> "Aucun skill ne correspond à ce filtre."
                    state.isOwner ->
                        "Créez un skill ou importez-en un depuis une archive ou un plugin."
                    else -> "Les skills partagés dans cette installation apparaîtront ici."
                },
            )
    }
    if (adding)
        ModalBottomSheet(onDismissRequest = { adding = false }) {
            Column(Modifier.padding(horizontal = 20.dp).padding(bottom = 24.dp)) {
                Text("Ajouter un skill", style = MaterialTheme.typography.titleLarge)
                SignalRow(
                    "Nouveau skill",
                    "Écrire ses instructions et ses fichiers ici",
                    Modifier.testTag("skill-new"),
                    leading = { RowMark(CairnIcons.Pencil) },
                ) {
                    adding = false
                    creating = true
                }
                RowDivider()
                SignalRow(
                    "Importer",
                    "Depuis une archive, un dossier ou un plugin",
                    Modifier.testTag("skill-import"),
                    leading = { RowMark(CairnIcons.Download) },
                ) {
                    adding = false
                    importing = true
                }
            }
        }
    if (creating)
        NewSkillSheet(state, scope, close = { creating = false }) { skillScope, name ->
            creating = false
            opened = SkillTarget(skillScope, name, create = true).key
        }
    if (importing)
        SkillImportSheet(vm, state, scope, close = { importing = false }) {
            opened = it.key
        }
}

internal fun scopeLabel(state: Workspace, scope: String) =
    if (scope == "global") "Global" else state.projects.find { it.id == scope }?.name ?: "Projet"

@Composable
private fun SkillRow(skill: Skill, scopeName: String, open: () -> Unit) {
    SignalRow(
        skill.name,
        skill.error
            ?: listOfNotNull(
                    "Modifié depuis sa source".takeIf { skill.source?.modified == true },
                    skill.description.takeIf { it.isNotBlank() },
                )
                .joinToString(" · "),
        Modifier.testTag("skill-card-${skill.scope}-${skill.name}"),
        leading = {
            if (skill.valid) RowMark(CairnIcons.Spark)
            else RowMark(CairnIcons.Alert, signal.warning, signal.warningSoft)
        },
        subtitleColor =
            if (skill.valid) MaterialTheme.colorScheme.onSurfaceVariant else signal.warning,
        // A long project name never takes the place of the skill's own.
        trailing = { SkillPill(scopeName, modifier = Modifier.widthIn(max = 112.dp)) },
        onClick = open,
    )
}

@Composable
private fun NewSkillSheet(
    state: Workspace,
    initialScope: String,
    close: () -> Unit,
    create: (scope: String, name: String) -> Unit,
) {
    var name by rememberSaveable { mutableStateOf("") }
    var scope by rememberSaveable {
        mutableStateOf(initialScope.takeIf { it != "all" } ?: "global")
    }
    val taken = state.skills.any { it.scope == scope && it.name == name }
    val problem =
        when {
            name.isEmpty() -> null
            !skillNamePattern.matches(name) ->
                "64 caractères maximum (minuscules, chiffres et tirets). Commencez par une lettre ou un chiffre."
            taken -> "Un skill porte déjà ce nom dans cette portée."
            else -> null
        }
    FormSheet(
        "Nouveau skill",
        close,
        "Créer",
        confirmEnabled = name.isNotEmpty() && problem == null,
        confirmTag = "skill-new-confirm",
        confirm = { create(scope, name) },
    ) {
        OutlinedTextField(
            name,
            { name = it.trim() },
            Modifier.fillMaxWidth().testTag("skill-new-name"),
            label = { Text("Nom du dossier") },
            placeholder = { Text("revue-de-code") },
            singleLine = true,
            textStyle = LocalTextStyle.current.copy(fontFamily = FontFamily.Monospace),
            keyboardOptions = InputKeyboards.Literal,
            isError = problem != null,
            trailingIcon = {
                HelpTip("Nom du dossier", "Ce nom sera aussi celui déclaré dans SKILL.md.")
            },
            supportingText = problem?.let { { Text(it) } },
        )
        Eyebrow("Portée")
        SkillScopeChips(state.projects, scope) { scope = it }
    }
}

@Composable
internal fun SkillScopeChips(projects: List<Project>, scope: String, select: (String) -> Unit) {
    Row(
        Modifier.horizontalScroll(rememberScrollState()),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        SignalChip("Global", scope == "global") { select("global") }
        projects.forEach { project ->
            SignalChip(project.name, scope == project.id, leading = identityColor(project.id)) {
                select(project.id)
            }
        }
    }
}
