package build.cairn.app.ui

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.*
import build.cairn.contracts.DeleteStaleDisksInput
import build.cairn.contracts.GetNodeRuntimeSettingsInput
import build.cairn.contracts.GetStaleDiskCleanupInput
import build.cairn.contracts.ReleaseExclusiveInput
import build.cairn.contracts.StaleDiskCleanup
import build.cairn.contracts.getNodeRuntimeSettings
import build.cairn.contracts.getStaleDiskCleanup
import build.cairn.contracts.releaseNodeReservation
import build.cairn.contracts.saveNodeRuntimeSettings
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.encodeToJsonElement
import kotlinx.serialization.json.put

// Both runtimes share the gateway to Cairn; the last one on the machine removes it.
private const val UNINSTALL_COMMAND =
    "sudo systemctl disable --now cairn-node; sudo docker rm -f cairn-execution-node; sudo rm -rf /etc/systemd/system/cairn-node.service /opt/cairn-node /var/lib/cairn-node; sudo sh -c 'if [ ! -e /var/lib/cairn-native ]; then systemctl disable --now cairn-node-gateway 2>/dev/null; rm -rf /etc/systemd/system/cairn-node-gateway.service /opt/cairn-gateway /var/lib/cairn-gateway; systemctl daemon-reload; fi'"

private const val NATIVE_UNINSTALL_COMMAND =
    "sudo sh -c 'if [ -e /etc/systemd/system/cairn-native-node.service ]; then systemctl disable --now cairn-native-node || exit; fi; pool_unit=\$(systemd-escape --path --suffix=mount /var/lib/cairn-native/state/native-data) || exit; pool_fragment=/etc/systemd/system/\$pool_unit; loop_fragment=/etc/systemd/system/cairn-native-data-loop.service; pool_persistence() { [ -e \"\$loop_fragment\" ] || [ -L \"\$loop_fragment\" ] || [ -L /etc/systemd/system/local-fs.target.wants/cairn-native-data-loop.service ] || { [ -f \"\$pool_fragment\" ] && { grep -Fqx \"Description=Cairn native data pool (XFS, reflink, project quotas)\" \"\$pool_fragment\"; [ \"\$?\" -ne 1 ]; }; }; }; if pool_persistence; then echo \"Retire the migrated pool units before uninstalling. See docs/NATIVE-NODES.md (Updates and removal).\" >&2; exit 1; fi; mounts=\$(findmnt -rno TARGET) || { echo \"findmnt could not list mounts.\" >&2; exit 1; }; printf \"%s\\n\" \"\$mounts\" | grep ^/var/lib/cairn-native/; match=\$?; if [ \"\$match\" -ne 1 ]; then echo \"Mount safety could not be confirmed. Run sudo systemctl start cairn-native-node to release owned conversation disks, then retry.\" >&2; exit 1; fi; cairn_policy() { grep -Fqx \"# Cairn native administrator; protected units retain NoNewPrivileges.\" \"\$1\" || return \$?; grep -Fqx \"cairn-workload ALL=(ALL:ALL) NOPASSWD: ALL\" \"\$1\"; }; for policy in /etc/sudoers.d/cairn-native-*; do [ -e \"\$policy\" ] || [ -L \"\$policy\" ] || continue; case \"\$policy\" in */cairn-native-*[!0-9]*|*/cairn-native-) continue ;; esac; if [ -L \"\$policy\" ] || [ ! -f \"\$policy\" ]; then echo \"Unrecognized native sudo policy: host-owner review required.\" >&2; exit 1; fi; if cairn_policy \"\$policy\"; then rm -f -- \"\$policy\" || exit; else policy_status=\$?; [ \"\$policy_status\" -eq 1 ] || exit \"\$policy_status\"; fi; done; rm -rf /opt/cairn-native /var/lib/cairn-native && { userdel cairn-workload || ! id cairn-workload >/dev/null 2>&1; } && rm -f /etc/systemd/system/cairn-native-node.service && systemctl daemon-reload && { if [ ! -e /var/lib/cairn-node ]; then systemctl disable --now cairn-node-gateway 2>/dev/null; rm -rf /etc/systemd/system/cairn-node-gateway.service /opt/cairn-gateway /var/lib/cairn-gateway; systemctl daemon-reload; fi; }'"

// `rd` accepts the long paths that conversations leave behind, unlike Windows PowerShell's
// Remove-Item.
private const val WINDOWS_UNINSTALL_COMMAND =
    "Stop-Service CairnNode -ErrorAction Stop; Remove-LocalGroupMember -SID S-1-5-32-544 -Member 'NT SERVICE\\CairnNode'; sc.exe delete CairnNode; cmd /c rd /s /q \"\\\\?\\\$env:ProgramData\\Cairn\""

private fun uninstallCommand(node: ExecutionNode) =
    if (node.windows) WINDOWS_UNINSTALL_COMMAND
    else if (node.capabilities.backend == NATIVE_BACKEND) NATIVE_UNINSTALL_COMMAND
    else UNINSTALL_COMMAND

@Composable
fun NodesScreen(
    vm: CairnViewModel,
    state: Workspace,
    openChat: (String) -> Unit = {},
    openAgents: () -> Unit = {},
    back: () -> Unit = {},
) {
    val chats = LocalFilSnapshot.current?.conversations?.state?.chats
    var nodes by remember { mutableStateOf<List<ExecutionNode>>(emptyList()) }
    var loaded by remember { mutableStateOf(false) }
    // When the built-in runner's contact last changed, as seen by this device: an unchanged
    // contact means it went stale.
    var runner by remember { mutableStateOf<RunnerObservation?>(null) }
    // How long each machine has stayed unready without a reported error, across listings.
    var unready by remember { mutableStateOf<Map<String, UnreadyObservation>>(emptyMap()) }
    var adding by remember { mutableStateOf(false) }
    var storage by remember { mutableStateOf<ExecutionNode?>(null) }
    var name by remember { mutableStateOf("") }
    var backend by remember { mutableStateOf("firecracker") }
    var os by remember { mutableStateOf(LINUX) }
    // Optional: without it, Beacon introduces the machine to the manager.
    var directAddress by remember { mutableStateOf<String?>(null) }
    var nativeCallers by remember { mutableStateOf<List<NativeCaller>>(emptyList()) }
    // Never persist enrollment secrets in saved instance state.
    var enrollment by remember { mutableStateOf<NodeEnrollment?>(null) }
    // Machines known when the code was created, to recognise the newly connected one.
    var recovery by remember { mutableStateOf<NodeRuntimeSettings?>(null) }
    var editing by remember { mutableStateOf<ExecutionNode?>(null) }
    var revoking by remember { mutableStateOf<ExecutionNode?>(null) }
    // The last step of adding a machine: who may use it. Opened once, right after enrollment.
    var granting by remember { mutableStateOf<ExecutionNode?>(null) }
    // A new native machine is configured first (native execution, trusted people), then asks
    // who may use it.
    var grantAfterConfigure by remember { mutableStateOf<String?>(null) }
    // The node a guided backend switch replaces, while the new runtime's enrollment is pending.
    var replacing by remember { mutableStateOf<ExecutionNode?>(null) }
    // A code still being created when its form was left belongs to no other form.
    var form by remember { mutableIntStateOf(0) }
    fun startOver() {
        form++
        enrollment = null
        replacing = null
        name = ""
        backend = VM_BACKEND
        os = LINUX
        directAddress = null
    }
    // Previous and new node ids: once the new node's setup ends, retiring the previous is offered.
    var replacement by remember { mutableStateOf<Pair<String, String>?>(null) }
    var retiring by remember { mutableStateOf<Pair<ExecutionNode, ExecutionNode>?>(null) }
    fun offerRetirement(node: String) {
        val (previousId, nextId) = replacement ?: return
        if (nextId != node) return
        replacement = null
        val previous = nodes.find { it.id == previousId && !it.revoked }
        val next = nodes.find { it.id == node }
        if (previous != null && next != null) retiring = previous to next
    }
    var cleaningId by rememberSaveable(state.installation?.id) { mutableStateOf<String?>(null) }
    val screen = rememberCoroutineScope()
    val cleaning = nodes.find { it.id == cleaningId }
    var showRevoked by remember { mutableStateOf(false) }
    // Polls and post-action refreshes can overlap: an answer older than one already applied is
    // dropped; slow answers still apply when nothing newer arrived first.
    val started = remember { java.util.concurrent.atomic.AtomicInteger() }
    val applied = remember { java.util.concurrent.atomic.AtomicInteger() }
    suspend fun load() {
        val request = started.incrementAndGet()
        val listed: List<ExecutionNode> = vm.api.get("/nodes")
        if (applied.accumulateAndGet(request) { last, next -> maxOf(last, next) } != request) return
        nodes = machineOrder(listed)
        loaded = true
        runner = observeRunner(nodes, runner)
        unready = observeUnready(nodes, unready, clock = fleetClock(nodes, runner), runner = runner)
        // Trusted people load separately: their failure is reported without blocking enrollment
        // detection, as on the web.
        if (nodes.any { it.capabilities.backend == "native" })
            try {
                nativeCallers = vm.api.get("/nodes/native-callers")
            } catch (e: kotlinx.coroutines.CancellationException) {
                throw e
            } catch (e: Exception) {
                vm.report(e)
            }
        val invitation = enrollment ?: return
        nodes
            .firstOrNull {
                !it.local &&
                    !it.revoked &&
                    it.capabilities.backend == invitation.backend &&
                    it.id == invitation.nodeId
            }
            ?.let {
                adding = false
                vm.notify("${it.name} est connectée")
                replacing?.let { previous -> replacement = previous.id to it.id }
                startOver()
                if (it.capabilities.backend == NATIVE_BACKEND) {
                    grantAfterConfigure = it.id
                    editing = it
                } else granting = it
            }
    }
    Poll("nodes", 10_000) {
        try {
            load()
        } catch (e: Exception) {
            vm.report(e)
        }
    }
    val clock = fleetClock(nodes, runner)
    fun health(node: ExecutionNode) =
        nodeHealth(node, clock = clock, runner = runner, unready = unready)
    fun live(node: ExecutionNode) =
        !node.revoked &&
            health(node).state != NodeHealthState.OFFLINE &&
            !runnerStale(node, clock, runner)
    var openedId by rememberSaveable(state.installation?.id) { mutableStateOf<String?>(null) }
    val opened = nodes.find { it.id == openedId && !it.revoked }
    val scroll = rememberScrollState()
    if (adding) {
        BackHandler { adding = false }
        AddMachinePage(
            state,
            replacing,
            name,
            { name = it },
            backend,
            { backend = it },
            os,
            {
                os = it
                if (it == WINDOWS) backend = NATIVE_BACKEND
            },
            directAddress,
            { directAddress = it },
            enrollment,
            create = {
                val asked = form
                val requested = name
                vm.perform {
                    val created: NodeEnrollment =
                        api.send(
                            "POST",
                            "/nodes/enrollments",
                            buildJsonObject {
                                put("name", requested)
                                put("backend", backend)
                                put("os", os)
                                directAddress
                                    ?.trim()
                                    ?.takeIf { it.isNotEmpty() }
                                    ?.let { put("managerUrl", it) }
                            },
                        )
                    Analytics.track(
                        "node_token_created",
                        mapOf("backend" to created.backend, "os" to created.os),
                    )
                    if (asked == form) {
                        // Shown beside the code, whatever was typed since.
                        name = requested
                        backend = created.backend
                        os = created.os
                        enrollment = created
                    }
                }
            },
            forget = { enrollment = null },
            back = { adding = false },
        )
    } else if (openedId != null && !loaded) {
        BackHandler { openedId = null }
        SignalPage("Machine", { openedId = null }) {
            LinearProgressIndicator(Modifier.fillMaxWidth())
        }
    } else if (opened != null) {
        BackHandler { openedId = null }
        MachinePage(
            vm,
            state,
            opened,
            health(opened),
            live(opened),
            clock,
            nodeDiagnostics(opened, clock = clock, runner = runner),
            machineConversations(opened, chats),
            MachineActions(
                configure = { editing = opened },
                accept = { accepting ->
                    vm.perform {
                        api.request(
                            "PUT",
                            "/nodes/${opened.id}",
                            wireJson.encodeToJsonElement(opened.accepting(accepting)),
                        )
                        load()
                    }
                },
                storage = { storage = opened },
                clean = { cleaningId = opened.id },
                reviewAgents = { granting = opened },
                switchBackend = {
                    // A new enrollment keeps the two runtimes’ grants and checkpoints separate.
                    startOver()
                    replacing = opened
                    backend =
                        if (opened.capabilities.backend == NATIVE_BACKEND) VM_BACKEND
                        else NATIVE_BACKEND
                    name = opened.name
                    adding = true
                },
                revoke = { revoking = opened },
                release = { reservation ->
                    vm.perform {
                        api.releaseNodeReservation(ReleaseExclusiveInput(reservation.id))
                        load()
                        notify("Libération de la réservation demandée")
                    }
                },
                openChat = openChat,
                openAgents = openAgents,
                changed = { load() },
            ),
            back = { openedId = null },
        )
    } else
        SignalPage(
            "Machines",
            back,
            Modifier.testTag("machines"),
            action = {
                RoundAction(
                    "Ajouter une machine",
                    CairnIcons.Plus,
                    container = signal.ink,
                    content = signal.onInk,
                    outlined = false,
                ) {
                    // A pending code stays readable for the machine it was created for. One that
                    // expired, or that belongs to a backend switch, never passes for another's.
                    val expired = enrollment?.let { it.expiresAt <= System.currentTimeMillis() }
                    if (replacing != null || expired == true) startOver()
                    adding = true
                }
            },
            scroll = scroll,
        ) {
            val active = nodes.filter { !it.revoked }
            val revoked = nodes.filter { it.revoked }
            if (!loaded) LinearProgressIndicator(Modifier.fillMaxWidth())
            else if (active.isEmpty())
                Empty("Aucune machine active", "Ajoutez une machine pour y exécuter vos agents.")
            Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                active.forEach { node ->
                    key(node.id) {
                        MachineCard(
                            node,
                            health(node),
                            live(node),
                            machineConversations(node, chats),
                        ) {
                            openedId = node.id
                        }
                    }
                }
            }
            if (loaded) {
                SignalSection("Capacité")
                if (active.isNotEmpty()) {
                    SignalRow(
                        fleetCapacity(nodes, ::health),
                        fleetSummary(nodes, clock = clock, runner = runner, unready = unready).let {
                            "${it.connected} sur ${it.machines} en contact"
                        },
                        Modifier.semantics(mergeDescendants = true) {},
                        leading = { RowMark(CairnIcons.Layers) },
                    )
                    RowDivider()
                }
                SignalRow(
                    "Délais des machines",
                    "Déconnexion et arrêt",
                    leading = { RowMark(CairnIcons.Hourglass) },
                ) {
                    vm.perform {
                        recovery = api.getNodeRuntimeSettings(GetNodeRuntimeSettingsInput())
                    }
                }
            }
            if (revoked.isNotEmpty()) {
                SignalSection(
                    "Révoquées",
                    revoked.size,
                    action = if (showRevoked) "Masquer" else "Afficher",
                    onAction = { showRevoked = !showRevoked },
                )
                if (showRevoked)
                    revoked.forEachIndexed { index, node ->
                        if (index > 0) RowDivider()
                        SignalRow(
                            node.name,
                            "N’a plus accès. Un nouveau code la reconnecte.",
                            leading = {
                                RowMark(
                                    CairnIcons.Server,
                                    MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                            },
                        )
                    }
            }
        }
    recovery?.let { settings ->
        RuntimeSettingsEditor(settings, state, { recovery = null }) { value ->
            vm.perform {
                api.saveNodeRuntimeSettings(value)
                Analytics.track("node_updated")
                recovery = null
            }
        }
    }
    storage?.let { node ->
        NodeStorageEditor(node, state, { storage = null }) { policy ->
            vm.perform {
                api.request(
                    "PUT",
                    "/nodes/${node.id}/storage",
                    wireJson.encodeToJsonElement(
                        build.cairn.contracts.UpdateNodeStorageInput(
                            nodeId = node.id,
                            revision = node.revision,
                            storage = policy,
                        )
                    ),
                )
                storage = null
                load()
            }
        }
    }
    editing?.let { node ->
        // Dismissing the configuration of a new native machine cancels the last step; only a
        // saved configuration continues to who may use it.
        fun dismiss() {
            editing = null
            if (grantAfterConfigure == node.id) {
                grantAfterConfigure = null
                offerRetirement(node.id)
            }
        }
        NodeEditor(node, state, nativeCallers, ::dismiss) { config ->
            vm.perform {
                api.request("PUT", "/nodes/${node.id}", wireJson.encodeToJsonElement(config))
                load()
                editing = null
                if (grantAfterConfigure == node.id) {
                    grantAfterConfigure = null
                    granting = nodes.find { it.id == node.id } ?: node
                }
            }
        }
    }
    granting?.let { opened ->
        // The page keeps polling: grants made meanwhile, as from an agent page in another window,
        // show up here and are kept.
        val node = nodes.find { it.id == opened.id } ?: opened
        fun later() {
            granting = null
            offerRetirement(node.id)
        }
        FirstAgents(node, state, ::later) { chosen ->
            vm.perform {
                // Only grants the chosen agents: finishing never revokes one, including an agent
                // allowed meanwhile from another window.
                grantNodeAgents(
                    chosen,
                    node.grantedAgents(state.agents),
                    confirmNativeAdministration = node.nativeModeRequest?.mode == "administrator",
                ) { body ->
                    api.request("PUT", "/nodes/${node.id}/agents", body)
                }
                granting = null
                notify("${node.name} est prête")
                load()
                refresh()
                offerRetirement(node.id)
            }
        }
    }
    cleaning?.let { node ->
        var operation by rememberSaveable(node.id) { mutableStateOf<String?>(null) }
        var start by remember(node.id) { mutableStateOf(false) }
        var progress by remember(node.id) { mutableStateOf<StaleDiskCleanup?>(null) }
        var reconnecting by remember(node.id) { mutableStateOf(false) }
        var problem by remember(node.id) { mutableStateOf<String?>(null) }
        val operationId = operation
        if (operationId == null) {
            Confirm(
                "Libérer les anciens disques de ${node.name} ?",
                "Ces disques appartiennent à des conversations supprimées ou qui tournent maintenant sur une autre machine. La suppression est définitive. Les disques des conversations en cours sont conservés.",
                state.busy,
                problem,
                { cleaningId = null },
            ) {
                start = true
                operation = java.util.UUID.randomUUID().toString()
            }
        } else {
            val result = progress
            val finished = result?.pending == 0L
            val canDismiss = result != null || reconnecting
            val summary = result?.let {
                buildString {
                    append(
                        "${formatMiB(it.freedMiB)} libérés · Suppressions : ${it.freed} · Refus : ${it.failed}"
                    )
                    if (it.retrying > 0) append(" · ${it.retrying} à réessayer automatiquement")
                }
            }
            AlertDialog(
                onDismissRequest = { if (canDismiss) cleaningId = null },
                title = {
                    Text(if (finished) "Nettoyage terminé" else "Nettoyage de ${node.name}")
                },
                text = {
                    Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                        if (result != null && result.total > 0) {
                            val processed = result.total - result.pending
                            Text("Disques traités : $processed sur ${result.total}")
                            LinearProgressIndicator(
                                progress = { processed.toFloat() / result.total },
                                modifier = Modifier.fillMaxWidth(),
                            )
                        } else if (!finished) LinearProgressIndicator(Modifier.fillMaxWidth())
                        if (summary != null) Text(summary)
                        if (reconnecting)
                            Text(
                                "Reconnexion pour vérifier la progression. Inutile de relancer le nettoyage."
                            )
                    }
                },
                confirmButton = {
                    TextButton(enabled = canDismiss, onClick = { cleaningId = null }) {
                        Text("Fermer")
                    }
                },
            )
            LaunchedEffect(operationId, state.installation?.id) {
                val api = vm.api
                var missing = 0
                while (true) {
                    val submit = start
                    start = false
                    try {
                        val update =
                            if (submit)
                                api.startDiskCleanup(
                                    DeleteStaleDisksInput(true, node.id, operationId)
                                ) { old ->
                                    vm.notify(
                                        "${formatMiB(old.freedMiB)} libérés · Sans confirmation : ${old.failed}"
                                    )
                                }
                            else
                                api.getStaleDiskCleanup(
                                    GetStaleDiskCleanupInput(node.id, operationId)
                                )
                        if (update == null) break
                        check(update.operationId == operationId) {
                            "Réponse de nettoyage inattendue."
                        }
                        progress = update
                        reconnecting = false
                        if (update.pending == 0L) {
                            Analytics.track(
                                "node_disks_cleaned",
                                mapOf(
                                    "freed" to update.freed,
                                    "refused" to update.failed,
                                    "retrying" to update.retrying,
                                ),
                            )
                            break
                        }
                    } catch (e: kotlinx.coroutines.CancellationException) {
                        throw e
                    } catch (e: Exception) {
                        val awaitingCommit =
                            e is ApiException &&
                                e.status == 404 &&
                                !submit &&
                                progress == null &&
                                ++missing <= 3
                        if (
                            !isConnectionFailure(e) &&
                                !awaitingCommit &&
                                !(e is ApiException && e.status == 429)
                        ) {
                            problem =
                                e.message?.takeIf { it.isNotBlank() }
                                    ?: "Impossible de vérifier le nettoyage."
                            operation = null
                            progress = null
                            reconnecting = false
                            return@LaunchedEffect
                        }
                        reconnecting = true
                    }
                    delay(if (reconnecting) 2000L else 800L)
                }
                if (progress != null) delay(1800)
                cleaningId = null
                screen.launch {
                    try {
                        load()
                    } catch (e: kotlinx.coroutines.CancellationException) {
                        throw e
                    } catch (e: Exception) {
                        vm.report(e)
                    }
                }
            }
        }
    }
    revoking?.let { node ->
        val mounts = node.capabilities.backend == NATIVE_BACKEND && !node.windows
        val command = uninstallCommand(node)
        Confirm(
            "Révoquer ${node.name} ?",
            buildString {
                append(
                    "Cette machine perd immédiatement son accès au master et les agents ne peuvent plus l’utiliser."
                )
                append(
                    " Les fichiers de travail de cette conversation seront perdus. L’historique, les pièces jointes et les artefacts sont conservés. Cela concerne toutes les conversations de cette machine. Leurs environnements expirent. Le prochain message crée un environnement vide sur une machine autorisée. Les conversations fixées à cette machine attendent un changement de placement."
                )
                append(
                    "\n\nLes fichiers restent sur la machine. Pour la désinstaller, lancez dessus${if (node.windows) ", dans PowerShell ouvert en administrateur" else ""} :"
                )
            },
            state.busy,
            state.error,
            { revoking = null },
            details = {
                Code(command)
                CopyButton("Copier la commande", command)
                Explained(
                    "Désinstallation",
                    "Si un disque de conversation est encore monté, la commande l’affiche et s’arrête avant de supprimer quoi que ce soit : démarrez cairn-native-node pour que sa reprise libère les disques dont il est propriétaire, puis relancez la commande."
                        .takeIf { mounts },
                ) {
                    Text(
                        "Supprimer ces répertoires efface aussi les disques de conversation conservés sur la machine.",
                        Modifier.weight(1f, fill = false),
                        style = MaterialTheme.typography.bodySmall,
                    )
                }
            },
        ) {
            vm.perform {
                api.request(
                    "POST",
                    "/nodes/${node.id}/revoke",
                    buildJsonObject { put("discardWorkingFiles", true) },
                )
                Analytics.track("node_deleted")
                revoking = null
                load()
            }
        }
    }
    retiring?.let { (previous, next) ->
        RetireNode(previous, next, state, { retiring = null }) {
            vm.perform {
                val result: NodeRevocation =
                    api.send(
                        "POST",
                        "/nodes/${previous.id}/revoke",
                        buildJsonObject {
                            put("releasePlacements", true)
                            put("discardWorkingFiles", true)
                        },
                    )
                Analytics.track("node_deleted")
                retiring = null
                notify(
                    when (result.releasedPlacements) {
                        0L -> "${previous.name} révoquée"
                        1L ->
                            "${previous.name} révoquée ; 1 conversation revient au placement automatique"
                        else ->
                            "${previous.name} révoquée ; ${result.releasedPlacements} conversations reviennent au placement automatique"
                    }
                )
                load()
            }
        }
    }
}

/** The configuration with only new work switched; people and native execution stay as they are. */
internal fun ExecutionNode.accepting(accepting: Boolean) =
    NodeConfiguration(
        revision = revision,
        name = name,
        accepting = accepting,
        tags = tags,
        limits = limits,
        slots = null,
        nativeAccounts = null,
    )

/** The last step of a guided backend switch: revoke the previous node, or keep both for now. */
@Composable
internal fun RetireNode(
    previous: ExecutionNode,
    next: ExecutionNode,
    state: Workspace,
    keep: () -> Unit,
    revoke: () -> Unit,
) {
    val nextNative = next.capabilities.backend == NATIVE_BACKEND
    val previousNative = previous.capabilities.backend == NATIVE_BACKEND
    val agents = previous.agents.filter { !it.allNodes }.map { it.name }
    DetailSheet("Retirer l’ancien runtime ${if (previousNative) "natif" else "VM"} ?", keep) {
        Text(
            "${next.name} utilise maintenant le runtime ${if (nextNative) "natif" else "VM"}. Révoquez l’ancien runtime ${if (previousNative) "natif" else "VM"}, ${previous.name}, pour terminer la bascule : il perd son accès au master et les agents ne peuvent plus l’utiliser."
        )
        if (agents.isNotEmpty())
            Text(
                "Agents autorisés sur l’ancien runtime : ${agents.joinToString(", ")}. Pour les faire tourner sur le nouveau, passez-les en ${if (nextNative) "exécution native" else "VM Firecracker"} sur leur fiche et autorisez-le."
            )
        Explained(
            "Conversations de l’ancien runtime",
            "Les conversations fixées sur l’ancien runtime ou qui le préfèrent reviennent au placement automatique. Les conversations gardent leur backend d’exécution : leurs prochains environnements démarrent sur d’autres machines ${if (previousNative) "natives" else "VM"}.",
        ) {
            Text(
                "Ses conversations reviennent au placement automatique.",
                Modifier.weight(1f, fill = false),
            )
        }
        Text(
            "Les fichiers de travail de cette conversation seront perdus. L’historique, les pièces jointes et les artefacts sont conservés. Cela concerne toutes les conversations de l’ancien runtime. Leurs environnements expirent. Le prochain message crée un environnement vide."
        )
        Text("Puis désinstallez l’ancien runtime sur la machine :")
        Code(uninstallCommand(previous))
        CopyButton("Copier la commande", uninstallCommand(previous))
        Explained(
            "Désinstallation",
            "Si un disque de conversation est encore monté, la commande l’affiche et s’arrête avant de supprimer quoi que ce soit : démarrez cairn-native-node pour que sa reprise libère les disques dont il est propriétaire, puis relancez-la."
                .takeIf { previousNative },
        ) {
            Text(
                "Supprimer ces répertoires efface aussi les disques de conversation conservés pour l’ancien runtime.",
                Modifier.weight(1f, fill = false),
                style = MaterialTheme.typography.bodySmall,
            )
        }
        state.error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            TextButton(onClick = keep, enabled = !state.busy) {
                Text("Garder les deux pour l’instant")
            }
            Button(
                onClick = revoke,
                enabled = !state.busy,
                colors =
                    ButtonDefaults.buttonColors(
                        containerColor = MaterialTheme.colorScheme.error,
                        contentColor = MaterialTheme.colorScheme.onError,
                    ),
            ) {
                Text("Révoquer l’ancien runtime")
            }
        }
    }
}

/**
 * The last step of adding a machine: nothing is chosen for the owner, except agents already allowed
 * on it or on every node. Those stay allowed.
 */
@Composable
private fun FirstAgents(
    node: ExecutionNode,
    state: Workspace,
    later: () -> Unit,
    finish: (List<String>) -> Unit,
) {
    var selected by remember(node.id) { mutableStateOf(emptySet<String>()) }
    DetailSheet("Qui peut utiliser « ${node.name} » ?", later) {
        Explained(
            "Agents autorisés",
            "Les agents choisis pourront exécuter leurs conversations sur cette machine. Un tag ou une capacité ne donne jamais d’accès à lui seul.\n\nVous pourrez modifier cela plus tard sur la fiche de chaque agent.",
        ) {
            Text(
                "Agents autorisés",
                Modifier.weight(1f, fill = false),
                style = MaterialTheme.typography.titleSmall,
            )
        }
        if (node.nativeModeRequest?.mode == "administrator") Text(adminWarning(node))
        val granted = node.grantedAgents(state.agents)
        state.agents.forEach { agent ->
            // The server refuses an agent on a node of another execution backend.
            val mismatch = !node.accepts(agent)
            val everywhere =
                !mismatch &&
                    agent.access.nodes == null &&
                    (node.nativeModeRequest?.mode != "administrator" ||
                        agent.id in node.nativeReviewedAgents)
            val already = !mismatch && !everywhere && agent.id in granted
            val locked = everywhere || already
            val checked = locked || (!mismatch && agent.id in selected)
            Row(
                Modifier.fillMaxWidth().heightIn(min = 48.dp).toggleable(
                    value = checked,
                    enabled = !locked && !mismatch && !state.busy,
                    role = androidx.compose.ui.semantics.Role.Checkbox,
                ) {
                    selected = if (it) selected + agent.id else selected - agent.id
                },
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Checkbox(checked, null, enabled = !locked && !mismatch)
                Spacer(Modifier.width(8.dp))
                Column(Modifier.weight(1f)) {
                    Text(agent.name)
                    val reason =
                        when {
                            mismatch ->
                                if (agent.access.backend == NATIVE_BACKEND)
                                    "Agent en exécution native : réservé aux machines natives"
                                else "Agent en VM : réservé aux machines VM"
                            everywhere -> "Autorisé sur toutes les machines"
                            already -> "Déjà autorisé sur cette machine"
                            else -> null
                        }
                    reason?.let {
                        Text(
                            it,
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
            }
        }
        state.error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
        Row(
            Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End),
        ) {
            TextButton(onClick = later, enabled = !state.busy) { Text("Plus tard") }
            Button(
                onClick = {
                    finish(
                        state.agents.filter { it.id in selected && node.accepts(it) }.map { it.id }
                    )
                },
                enabled = !state.busy,
            ) {
                Text("Terminer")
            }
        }
    }
}

@Composable
internal fun NodeEditor(
    node: ExecutionNode,
    state: Workspace,
    nativeCallers: List<NativeCaller>,
    dismiss: () -> Unit,
    save: (NodeConfiguration) -> Unit,
) {
    var name by remember(node.id) { mutableStateOf(node.name) }
    var tags by remember(node.id) { mutableStateOf(node.tags.joinToString(", ")) }
    var accepting by remember(node.id) { mutableStateOf(node.accepting) }
    var nativeEnabled by remember(node.id) { mutableStateOf(node.nativeEnabled) }
    var browserGpu by remember(node.id) { mutableStateOf(!node.browserGpuDisabled) }
    var nativeAccounts by remember(node.id) { mutableStateOf(node.nativeAccounts.toSet()) }
    var slots by remember(node.id) { mutableStateOf((node.slots ?: 4).toString()) }
    var cpu by remember(node.id) { mutableStateOf(node.limits.cpu.toString()) }
    // Ceilings are edited in Gio and stored in Mio.
    var memory by remember(node.id) { mutableStateOf(gib(node.limits.memoryMiB.toLong())) }
    var disk by remember(node.id) { mutableStateOf(gib(node.limits.diskMiB)) }
    val memoryMiB = mib(memory)
    val diskMiB = mib(disk)
    Editor(
        "Configurer la machine",
        state.busy,
        state.error,
        close = dismiss,
        valid =
            name.isNotBlank() &&
                (cpu.toIntOrNull() ?: 0) in 1..4096 &&
                (slots.toIntOrNull() ?: 0) in 1..4096 &&
                (memoryMiB ?: 0) in 129L..1073741824L &&
                (diskMiB ?: 0) in 128L..1099511627776L,
        save = {
            save(
                NodeConfiguration(
                    revision = node.revision,
                    name = name,
                    accepting = accepting,
                    tags = tags.split(',').map(String::trim).filter(String::isNotEmpty),
                    limits =
                        NodeResources(
                            cpu = cpu.toInt(),
                            memoryMiB = memoryMiB!!.toInt(),
                            diskMiB = diskMiB!!,
                        ),
                    slots = slots.toInt(),
                    confirmNativeAdministration = node.nativeModeRequest?.mode == "administrator",
                    nativeEnabled =
                        if (node.capabilities.backend == NATIVE_BACKEND) nativeEnabled else null,
                    nativeAccounts =
                        if (node.capabilities.backend == NATIVE_BACKEND) nativeAccounts.toList()
                        else null,
                    browserGpuDisabled =
                        if (node.capabilities.backend == NATIVE_BACKEND) !browserGpu else null,
                )
            )
        },
    ) {
        Heading(node.name, "Identité et capacité de cette machine")
        Panel {
            Text("Identité", style = MaterialTheme.typography.titleSmall)
            Field("Nom", name, { name = it }, enabled = !state.busy)
            Field("Tags séparés par des virgules", tags, { tags = it }, enabled = !state.busy)
        }
        Panel {
            Explained(
                "Slots et budgets partagés",
                "Tous les slots partagent ces budgets. Les ressources sont utilisées à la demande.",
            ) {
                Text(
                    "Slots et budgets partagés",
                    Modifier.weight(1f, fill = false),
                    style = MaterialTheme.typography.titleSmall,
                )
            }
            Field(
                "Slots d’exécution",
                slots,
                { slots = it },
                enabled = !state.busy,
            )
            Field("Budget CPU partagé", cpu, { cpu = it }, enabled = !state.busy)
            Field("Budget RAM partagé (Gio)", memory, { memory = it }, enabled = !state.busy)
            Field("Budget disque partagé (Gio)", disk, { disk = it }, enabled = !state.busy)
            Text(
                "Détecté : ${node.capabilities.cpu} CPU · ${formatMiB(node.capabilities.memoryMiB)} RAM · ${formatMiB(node.capabilities.diskMiB)} disque.",
                style = MaterialTheme.typography.bodySmall,
            )
        }
        if (node.capabilities.backend == "native")
            Panel {
                Explained(
                    "Exécution native",
                    "Seuls les agents natifs et les personnes sélectionnées peuvent travailler ici. Retirer une autorisation arrête les travaux concernés à l’expiration de leur bail.",
                ) {
                    Text(
                        "Exécution native",
                        Modifier.weight(1f, fill = false),
                        style = MaterialTheme.typography.titleSmall,
                    )
                }
                Note("Désactiver l’exécution ou retirer un accès arrête les travaux concernés.")
                if (node.nativeModeRequest?.mode == "administrator")
                    Text(
                        "Chaque personne sélectionnée pourra diriger l’administration complète de cet hôte via les agents admis. Enregistrer confirme cet accès."
                    )
                Toggle("Activer l’exécution native", nativeEnabled) { nativeEnabled = it }
                if (nativeCallers.isNotEmpty())
                    Text("Personnes de confiance", style = MaterialTheme.typography.labelLarge)
                if (nativeCallers.isEmpty())
                    Text(
                        "Aucune personne disponible. Actualisez la connexion de l’installation avant d’accorder l’accès.",
                        style = MaterialTheme.typography.bodySmall,
                    )
                nativeCallers.forEach { person ->
                    Toggle(person.email, person.id in nativeAccounts) { selected ->
                        nativeAccounts =
                            if (selected) nativeAccounts + person.id else nativeAccounts - person.id
                    }
                }
                Toggle(
                    "GPU pour les navigateurs",
                    browserGpu,
                    help =
                        "Utiliser la carte graphique pour les navigateurs. Allège nettement les pages 3D pour le processeur. Sans carte utilisable, les navigateurs gardent le rendu logiciel. Désactivez cette option si une page s’affiche mal.",
                ) {
                    browserGpu = it
                }
            }
        Toggle("Accepter de nouveaux travaux", accepting) { if (!state.busy) accepting = it }
    }
}

internal fun gib(mib: Long) =
    if (mib % 1024 == 0L) (mib / 1024).toString()
    else "%.2f".format(java.util.Locale.ROOT, mib / 1024.0)

internal fun mib(gib: String) =
    gib.replace(',', '.').toDoubleOrNull()?.let { Math.round(it * 1024) }

@Composable
private fun RuntimeSettingsEditor(
    settings: NodeRuntimeSettings,
    state: Workspace,
    dismiss: () -> Unit,
    save: (NodeRuntimeSettings) -> Unit,
) {
    var disconnect by remember { mutableStateOf(settings.disconnectTimeoutSeconds.toString()) }
    var shutdown by remember { mutableStateOf(settings.shutdownTimeoutSeconds.toString()) }
    Editor(
        "Délais des machines",
        state.busy,
        state.error,
        close = dismiss,
        valid = disconnect.toLongOrNull() in 10L..300L && shutdown.toLongOrNull() in 30L..300L,
        save = {
            save(NodeRuntimeSettings(disconnect.toInt(), shutdown.toInt()))
        },
    ) {
        Panel {
            Explained(
                "Délais",
                "Les fichiers de travail restent sur leur machine. Ces délais encadrent la déconnexion et l’arrêt de l’exécution.",
            ) {
                Text(
                    "Délais",
                    Modifier.weight(1f, fill = false),
                    style = MaterialTheme.typography.titleSmall,
                )
            }
            Field(
                "Suspension après déconnexion (secondes)",
                disconnect,
                { disconnect = it },
                enabled = !state.busy,
            )
            Field(
                "Préparation de l’arrêt (secondes)",
                shutdown,
                { shutdown = it },
                enabled = !state.busy,
            )
        }
    }
}

@Composable
private fun NodeStorageEditor(
    node: ExecutionNode,
    state: Workspace,
    dismiss: () -> Unit,
    save: (NodeStoragePolicy) -> Unit,
) {
    val policy = node.storage
    var reserve by remember { mutableStateOf(policy.reserveMiB.toString()) }
    var percent by remember { mutableStateOf(policy.reservePercent.toString()) }
    Editor(
        "Stockage · ${node.name}",
        state.busy,
        state.error,
        close = dismiss,
        valid = reserve.toLongOrNull() in 64L..16777216L && percent.toIntOrNull() in 1..50,
        save = {
            save(
                NodeStoragePolicy(
                    reserveMiB = reserve.toLong(),
                    reservePercent = percent.toLong(),
                )
            )
        },
    ) {
        Panel {
            Explained(
                "Disque local",
                "Les fichiers de travail restent sur cette machine.\n\nLa plus grande réserve s’applique aux transferts du contrôleur et aux machines à VM. Un volume de travail natif réserve de la place pour les exécutions actives et peut libérer les environnements inactifs.",
            ) {
                Text(
                    "Disque local",
                    Modifier.weight(1f, fill = false),
                    style = MaterialTheme.typography.titleSmall,
                )
            }
            Note(
                "Un volume de travail natif peut supprimer les environnements inactifs pour faire de la place."
            )
            Field(
                "Espace libre minimum (Mio)",
                reserve,
                { reserve = it },
                enabled = !state.busy,
                keyboardOptions = InputKeyboards.Number,
            )
            Field(
                "Espace libre minimum (%)",
                percent,
                { percent = it },
                enabled = !state.busy,
                keyboardOptions = InputKeyboards.Number,
            )
        }
    }
}
