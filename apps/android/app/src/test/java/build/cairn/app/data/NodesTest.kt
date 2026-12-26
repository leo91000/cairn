package build.cairn.app.data

import build.cairn.app.ui.accepting
import build.cairn.app.ui.fleetCapacity
import build.cairn.app.ui.lastContact
import build.cairn.app.ui.machineConversations
import build.cairn.app.ui.machineOrder
import build.cairn.app.ui.slotState
import build.cairn.app.ui.wakeupFixture
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.encodeToJsonElement
import kotlinx.serialization.json.jsonObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class NodesTest {
    private val reservation =
        ExclusiveReservation(
            id = "reservation",
            nodeId = "b40903f9-0487-53d0-a309-c589f0cae405",
            ownerChatId = "owner",
            reason = "Compilation",
            state = "acquired",
            createdAt = 100,
            expiresAt = 1000,
            renewalPending = true,
            pausedChatIds = listOf("neighbor"),
            minimumAvailableMemoryMiB = 4096,
        )

    @Test
    fun theLastContactFollowsTheServerClock() {
        val seen = 1_700_000_000_000L
        val remote = node.copy(lastSeen = seen)
        // Whatever this device's clock says, the machine reported a moment ago.
        assertEquals(
            "Dernier contact il y a moins d’une minute",
            lastContact(remote, live = true, clock = seen + 5_000),
        )
        assertEquals(
            "Dernier contact il y a 2 min",
            lastContact(remote, live = true, clock = seen + 120_000),
        )
        assertNull(lastContact(remote, live = false, clock = seen))
        assertNull(lastContact(remote.copy(local = true), live = true, clock = seen))
    }

    @Test
    fun machinesKeepTheirPlaceWhicheverReportedLast() {
        val names = listOf("Attic", "Élan 1", "Elan 2", "Host 1", "host 2", "host 10", "Studio")
        val listed = names.mapIndexed { index, name ->
            node.copy(id = "00000000-0000-4000-8000-00000000000$index", name = name)
        }
        assertEquals(names, machineOrder(listed.reversed()).map { it.name })
        // Two machines of the same name keep their place too.
        val twins = listOf(listed[1].copy(name = "Attic"), listed[0])
        assertEquals(listOf(listed[0].id, listed[1].id), machineOrder(twins).map { it.id })
    }

    @Test
    fun aMachineNamesTheConversationsOnItsSlots() {
        val chats =
            listOf(
                Chat(id = "asks", status = "waiting", lastActivityAt = 10),
                Chat(id = "elsewhere", status = "running", lastActivityAt = 30),
                Chat(id = "runs", status = "running", lastActivityAt = 20),
            )
        val busy = node.copy(occupiedSlots = 3, occupiedBy = listOf("asks", "gone", "runs"))
        assertEquals(listOf("runs", "asks"), machineConversations(busy, chats).map { it.id })
        assertNull(slotState(chats[2]))
        assertEquals("Une question vous attend", slotState(chats[0].copy(pendingQuestions = 1)))
        assertEquals("En pause", slotState(chats[2].copy(status = "queued", paused = true)))
        // Pausing the queue leaves the turn working, and a failure says more than the pause it
        // caused.
        assertNull(slotState(chats[2].copy(paused = true)))
        assertEquals("Échec", slotState(chats[2].copy(status = "failed", paused = true)))
        assertEquals("En attente", slotState(chats[2].copy(status = "queued")))
        // A late reservation snapshot never hides a turn that waits to start.
        val suspended = chats[2].copy(suspendedByExclusive = reservation)
        assertEquals("Suspendue", slotState(suspended))
        assertEquals("En attente", slotState(suspended.copy(status = "queued")))
        assertEquals(
            "Compte Claude Code requis pour continuer",
            slotState(chats[2].copy(accountRequired = "claude")),
        )
        val blocked =
            chats[2].copy(
                status = "succeeded",
                outcome = TaskOutcome(status = "blocked", reason = "En attente de la CI"),
            )
        assertEquals("Bloquée · En attente de la CI", slotState(blocked))
        assertEquals("Bloquée · En attente de la CI", slotState(blocked.copy(paused = true)))
        // Once read, what it waits for matters more than why it stopped.
        assertEquals(
            "Reprise prévue",
            slotState(
                chats[2].copy(
                    status = "succeeded",
                    outcome = TaskOutcome("blocked"),
                    wakeup = wakeupFixture("wait", "message", "Attendre la CI", 60, 1, 60_001),
                )
            ),
        )
        assertEquals(
            "Poursuite de l’objectif",
            slotState(
                chats[2].copy(
                    status = "succeeded",
                    wakeup = wakeupFixture("goal:next", "message", "", 0, 1, 1),
                )
            ),
        )
        // Neither an older installation nor a list not read yet names any.
        assertTrue(machineConversations(busy.copy(occupiedBy = null), chats).isEmpty())
        assertTrue(machineConversations(busy, null).isEmpty())
    }

    @Test
    fun switchingNewWorkLeavesPeopleSlotsAndNativeExecutionAlone() {
        val sent = wireJson.encodeToJsonElement(node.accepting(false)).jsonObject
        assertEquals(JsonPrimitive(false), sent["accepting"])
        assertEquals(JsonPrimitive(node.name), sent["name"])
        // The server keeps what is absent or null.
        for (kept in
            listOf("slots", "nativeAccounts", "nativeEnabled", "browserGpuDisabled")) assertTrue(
            kept,
            sent[kept].let { it == null || it == JsonNull },
        )
    }

    @Test
    fun legacyDiskCleanupAlreadyFinished() {
        var summary: LegacyCleanup? = null
        assertNull(decodeDiskCleanup("""{"freedMiB":1024,"failed":2}""") { summary = it })
        assertEquals(LegacyCleanup(1024, 2), summary)
    }

    private val node =
        ExecutionNode(
            id = "67096815-500d-5d8e-94fc-396f75f5aedf",
            name = "Desktop",
            accepting = true,
            status = "online",
            executionReady = true,
            lastSeen = 0,
            capabilities =
                NodeCapabilities(
                    cpu = 8,
                    memoryMiB = 16384,
                    diskMiB = 65536,
                    os = "linux",
                    arch = "x86_64",
                    kvm = true,
                    backend = "firecracker",
                    diskTotalMiB = 65536,
                ),
            agents =
                listOf(
                    NodeAgent(
                        id = "a",
                        name = "Main",
                        allNodes = false,
                    )
                ),
            createdAt = 0,
            revision = "fixture",
            limits = NodeResources(cpu = 1, memoryMiB = 256, diskMiB = 128),
            storage = NodeStoragePolicy(),
            staleDisks = StaleDisks(count = 0, diskMiB = 0),
        )

    @Test
    fun healthNamesTheFirstBlocker() {
        val ready = node.copy(slots = 4, availableSlots = 3, occupiedSlots = 1)
        assertEquals(
            NodeHealth(NodeHealthState.READY, "Prête", "1 occupé · 3 slots libres sur 4"),
            nodeHealth(ready),
        )
        assertEquals(
            NodeHealthState.FULL,
            nodeHealth(ready.copy(availableSlots = 0, occupiedSlots = 4)).state,
        )
        assertEquals(
            NodeHealth(NodeHealthState.FULL, "Pleine", "Aucun slot disponible"),
            nodeHealth(ready.copy(availableSlots = 0, occupiedSlots = 1)),
        )
        assertEquals(NodeHealthState.REVOKED, nodeHealth(ready.copy(revoked = true)).state)
        assertEquals(
            NodeHealth(NodeHealthState.OFFLINE, "Hors ligne", "Dernier contact il y a 3 h"),
            nodeHealth(ready.copy(status = "offline", agents = emptyList()), 3 * 3_600_000),
        )
        assertEquals(
            "Jamais connectée",
            nodeHealth(ready.copy(status = "offline", lastSeen = null)).detail,
        )
        assertEquals(
            NodeHealthState.ATTENTION,
            nodeHealth(ready.copy(capabilities = ready.capabilities.copy(kvm = false))).state,
        )
        assertEquals(
            NodeHealthState.UPDATING,
            nodeHealth(ready.copy(maintenance = "draining", executionReady = false)).state,
        )
        // A saved budget turns readiness off until the next heartbeat applies it: not a fault.
        assertEquals(
            NodeHealth(
                NodeHealthState.UPDATING,
                "Pas prête",
                "Le runtime n’est pas encore prêt",
            ),
            nodeHealth(ready.copy(executionReady = false)),
        )
        assertEquals(
            NodeHealth(NodeHealthState.ATTENTION, "À vérifier", "La mise à jour a échoué"),
            nodeHealth(ready.copy(executionReady = false, updateError = "image")),
        )
        assertEquals(
            "Aucun agent ne peut encore utiliser cette machine",
            nodeHealth(ready.copy(agents = emptyList(), accepting = false)).detail,
        )
        assertEquals(
            NodeHealthState.PAUSED,
            nodeHealth(ready.copy(accepting = false, pressure = "memory")).state,
        )
        assertEquals(
            NodeHealth(NodeHealthState.BUSY, "Chargée", "RAM partagée sous pression"),
            nodeHealth(ready.copy(pressure = "memory")),
        )
        assertEquals(
            NodeHealth(NodeHealthState.RESERVED, "Réservée", "Benchmark GPU"),
            nodeHealth(
                ready.copy(
                    pressure = "memory",
                    exclusiveReservation =
                        build.cairn.contracts.ExclusiveReservation(
                            id = "reservation",
                            nodeId = ready.id,
                            ownerChatId = "chat",
                            reason = "Benchmark GPU",
                            state = "acquired",
                            createdAt = 0,
                            waitUntil = 0,
                        ),
                )
            ),
        )
        assertEquals(
            "Espace disque partagé insuffisant",
            nodeHealth(ready.copy(pressure = "disk")).detail,
        )
        // The built-in runner is judged against server time, never against the device clock offset.
        val runner = ready.copy(local = true, status = "local", lastSeen = 0)
        val remote = ready.copy(id = "0d7c9a6e-3b8f-5b1e-9f3a-2c4d5e6f7a8b", lastSeen = 120_000)
        assertEquals(120_000L, fleetClock(listOf(runner, remote)))
        assertNull(fleetClock(listOf(runner)))
        assertEquals(
            NodeHealth(
                NodeHealthState.ATTENTION,
                "À vérifier",
                "Dernier rapport exploitable il y a 2 min",
            ),
            nodeHealth(runner, 0, 120_000),
        )
        assertTrue(runnerStale(runner, 120_000))
        assertTrue(nodeDiagnostics(runner, 0, 120_000).first().contains("depuis 2 min"))
        assertEquals(NodeHealthState.READY, nodeHealth(runner, 0, 30_000).state)
        assertEquals(
            "Dernier contact il y a 2 min",
            nodeHealth(ready.copy(status = "offline", lastSeen = 0), 3_600_000, 120_000).detail,
        )
        assertEquals(
            "Dernier contact il y a 1 min",
            nodeHealth(ready.copy(status = "offline", lastSeen = 0), 0, 50_000).detail,
        )
        // A device clock far ahead of the server does not make a refreshed runner look stale.
        assertEquals(
            NodeHealthState.READY,
            nodeHealth(runner.copy(lastSeen = 120_000), 900_000, 125_000).state,
        )
        assertEquals(NodeHealthState.READY, nodeHealth(runner, 900_000).state)
        // A lone runner goes stale when its contact stays unchanged for a minute of successful
        // listings; failed listings do not count.
        val alone = runner.copy(lastSeen = 1_000)
        val seen = observeRunner(listOf(alone), null, 3_600_000)!!
        assertEquals(RunnerObservation(1_000, 3_600_000, 3_600_000), seen)
        assertEquals(
            RunnerObservation(11_000, 3_610_000, 3_610_000, refreshed = true),
            observeRunner(listOf(runner.copy(lastSeen = 11_000)), seen, 3_610_000),
        )
        val later = observeRunner(listOf(alone), seen, 3_659_000)!!
        assertEquals(seen.copy(checkedAt = 3_659_000), later)
        assertEquals(NodeHealthState.READY, nodeHealth(alone, 3_659_000, null, later).state)
        assertEquals(NodeHealthState.READY, nodeHealth(alone, 9_999_999, null, later).state)
        assertEquals(
            NodeHealth(
                NodeHealthState.ATTENTION,
                "À vérifier",
                "Aucun rapport exploitable depuis plus d’une minute",
            ),
            nodeHealth(alone, 3_660_000, null, observeRunner(listOf(alone), later, 3_660_000)),
        )
        // A contact that changed while watched is server time: it dates other machines.
        val refreshedRunner = listOf(runner.copy(lastSeen = 11_000))
        val watched = observeRunner(refreshedRunner, seen, 3_610_000)
        assertEquals(
            71_000L,
            fleetClock(refreshedRunner, observeRunner(refreshedRunner, watched, 3_670_000)),
        )
        // Free slots follow the runtime pool, as placement does.
        assertEquals(
            1L,
            freeSlots(
                ready.copy(slots = 4, runtimeSlots = 2, occupiedSlots = 1, availableSlots = 3)
            ),
        )
        assertEquals(
            NodeHealth(NodeHealthState.FULL, "Pleine", "Les 2 slots sont occupés"),
            nodeHealth(
                ready.copy(slots = 4, runtimeSlots = 2, occupiedSlots = 2, availableSlots = 2)
            ),
        )
        // A runner already stale when the screen opened does not shorten other ages.
        val stale = observeRunner(listOf(runner), null, 7_200_000)
        assertEquals(
            "Dernier contact il y a 2 h",
            nodeHealth(ready.copy(status = "offline", lastSeen = 0), 7_200_000, null, stale).detail,
        )
        val native = ready.copy(capabilities = ready.capabilities.copy(backend = NATIVE_BACKEND))
        assertEquals(NodeHealthState.SETUP, nodeHealth(native).state)
        val enabled = native.copy(nativeEnabled = true, nativeAccounts = listOf("person"))

        assertEquals(
            "Un agent demande Natif administrateur",
            nodeHealth(
                    enabled.copy(
                        nativeModeProposal =
                            build.cairn.contracts.NativeModeProposal(
                                mode = "administrator",
                                previewId = "preview",
                                status = "pending",
                            )
                    )
                )
                .detail,
        )
        assertEquals(
            NodeHealthState.UPDATING,
            nodeHealth(enabled.copy(nativeModeStatus = "pending", executionReady = false)).state,
        )
        assertEquals(
            "Le changement de privilèges a échoué",
            nodeHealth(enabled.copy(nativeModeStatus = "failed", executionReady = false)).detail,
        )
        assertEquals(
            NodeHealth(
                NodeHealthState.ATTENTION,
                "À vérifier",
                "La préparation de la mise à jour a échoué",
            ),
            nodeHealth(ready.copy(maintenance = "draining", maintenanceError = "disque plein")),
        )
        assertEquals(
            NodeHealthState.READY,
            nodeHealth(native.copy(nativeEnabled = true, nativeAccounts = listOf("person"))).state,
        )
    }

    @Test
    fun aPendingPrivilegeRequestKeepsTheSlotsOfItsMachine() {
        val asked =
            node.copy(
                slots = 4,
                availableSlots = 3,
                occupiedSlots = 1,
                capabilities = node.capabilities.copy(backend = NATIVE_BACKEND),
                nativeEnabled = true,
                nativeAccounts = listOf("trusted"),
                nativeModeProposal =
                    build.cairn.contracts.NativeModeProposal(
                        mode = "administrator",
                        previewId = "preview",
                        status = "pending",
                    ),
            )
        val health = { it: ExecutionNode -> nodeHealth(it, 0) }
        assertEquals(NodeHealthState.ATTENTION, health(asked).state)
        assertEquals("3 slots libres maintenant", fleetCapacity(listOf(asked), health))
        assertEquals(
            "Aucune machine ne prend de nouveaux travaux",
            fleetCapacity(listOf(asked.copy(accepting = false)), health),
        )
    }

    @Test
    fun lastingUnreadyAndFleetSummaryMatchTheWeb() {
        val ready = node.copy(slots = 4, availableSlots = 3, occupiedSlots = 1)
        val waiting = ready.copy(executionReady = false)
        val first = observeUnready(listOf(waiting), emptyMap(), 1_000)
        assertEquals(mapOf(waiting.id to UnreadyObservation(1_000, 1_000)), first)
        assertEquals(NodeHealthState.UPDATING, nodeHealth(waiting, 0, null, null, first).state)
        val later = observeUnready(listOf(waiting), first, 1_000 + LASTING_UNREADY_MS)
        assertEquals(
            NodeHealth(
                NodeHealthState.ATTENTION,
                "À vérifier",
                "Pas prête depuis plus de 5 minutes",
            ),
            nodeHealth(waiting, 0, null, null, later),
        )
        assertTrue(observeUnready(listOf(ready), later, 400_000).isEmpty())
        assertTrue(
            observeUnready(listOf(waiting.copy(budgetError = "cgroup")), later, 400_000).isEmpty()
        )
        // Time spent offline does not count: the grace period starts at "Pas prête".
        val disconnected = waiting.copy(status = "offline")
        val away =
            observeUnready(
                listOf(disconnected),
                observeUnready(listOf(disconnected), emptyMap(), 0),
                600_000,
            )
        assertTrue(away.isEmpty())
        assertEquals(
            NodeHealthState.UPDATING,
            nodeHealth(
                    waiting,
                    0,
                    null,
                    null,
                    observeUnready(listOf(waiting), away, 610_000),
                )
                .state,
        )
        assertEquals(
            NodeHealth(NodeHealthState.FULL, "Pleine", "Le runtime n’offre aucun slot"),
            nodeHealth(
                ready.copy(slots = 2, runtimeSlots = 0, occupiedSlots = 0, availableSlots = 2)
            ),
        )
        // Time changing privileges does not count either.
        val changing =
            waiting.copy(
                capabilities = waiting.capabilities.copy(backend = NATIVE_BACKEND),
                nativeEnabled = true,
                nativeAccounts = listOf("person"),
                nativeModeStatus = "pending",
            )
        assertTrue(observeUnready(listOf(changing), emptyMap(), 0).isEmpty())
        // Deliberate choices: native execution switched off, an unused built-in runner.
        val switchedOff =
            changing.copy(nativeEnabled = false, nativeModeStatus = null, executionReady = true)
        assertEquals(
            NodeHealth(NodeHealthState.PAUSED, "En pause", "Exécution native désactivée"),
            nodeHealth(switchedOff),
        )
        val unused =
            ready.copy(local = true, status = "local", lastSeen = null, agents = emptyList())
        assertEquals(NodeHealthState.SETUP, nodeHealth(unused).state)
        // Revoked machines leave the summary.
        assertEquals(0, fleetSummary(listOf(ready.copy(revoked = true))).machines)
        assertEquals(3L, slotCapacity(ready.copy(slots = null, runtimeSlots = 3)))
        assertEquals(4L, slotCapacity(ready.copy(slots = null, runtimeSlots = null)))

        val runner =
            ready.copy(
                id = "8d0f1c3e-2a4b-5c6d-8e7f-9a0b1c2d3e4f",
                local = true,
                status = "local",
                lastSeen = 0,
                runtimeSlots = 2,
                occupiedSlots = 3,
                availableSlots = 1,
            )
        val online = ready.copy(lastSeen = 120_000)
        val setup =
            ready.copy(
                id = "1a2b3c4d-5e6f-5a7b-8c9d-0e1f2a3b4c5d",
                lastSeen = 120_000,
                agents = emptyList(),
            )
        val offline =
            ready.copy(
                id = "2b3c4d5e-6f7a-5b8c-9d0e-1f2a3b4c5d6e",
                status = "offline",
                lastSeen = 0,
            )
        assertEquals(
            FleetSummary(machines = 4, connected = 2),
            fleetSummary(listOf(runner, online, setup, offline), 0, 120_000),
        )
        assertEquals(
            FleetSummary(machines = 2, connected = 2),
            fleetSummary(listOf(runner.copy(lastSeen = 120_000), online), 0, 120_000),
        )
    }

    @Test
    fun sizesAndAgesAreReadable() {
        assertEquals("512 Mio", formatMiB(512))
        assertEquals("32 Gio", formatMiB(32768))
        assertEquals("15,5 Gio", formatMiB(15872))
        assertEquals("0 o", formatBytes(0))
        assertEquals("1 o", formatBytes(1))
        assertEquals("1,5 Kio", formatBytes(1536))
        assertEquals("182,5 Mio", formatBytes(191392768))
        assertEquals("il y a moins d’une minute", relativeAge(0, 30_000))
        assertEquals("il y a 3 min", relativeAge(0, 180_000))
        assertEquals("il y a 5 h", relativeAge(0, 5 * 3_600_000))
    }

    @Test
    fun diskAccountingIsOptionalInTheCurrentInventory() {
        val decoded =
            wireJson.decodeFromString<ExecutionNode>(
                nodeWireFixture(
                    """{"id":"67096815-500d-5d8e-94fc-396f75f5aedf","name":"Desktop","status":"online","diskAccounting":{"capturedAt":10,"localBytes":4096,"unusedGrantedBytes":8192,"hostFreeBytes":16384}}"""
                )
            )
        assertEquals(16384L, decoded.diskAccounting?.hostFreeBytes)
        assertNull(node.diskAccounting)
    }

    @Test
    fun diagnosticsExplainWhyANodeTakesNoWork() {
        assertEquals(emptyList<String>(), nodeDiagnostics(node))
        assertTrue(
            nodeDiagnostics(node.copy(executionReady = false, budgetError = "RAM trop basse"))
                .first()
                .contains("RAM trop basse")
        )
        assertEquals(
            listOf("Aucun agent ne peut encore utiliser cette machine."),
            nodeDiagnostics(node.copy(agents = emptyList())),
        )
        assertTrue(
            nodeDiagnostics(node.copy(status = "offline"), 600_000)
                .first()
                .startsWith("Aucun contact depuis 10 min")
        )

        // Native nodes use their own service.
        val native =
            node.copy(
                nativeEnabled = true,
                nativeAccounts = listOf("p"),
                capabilities = node.capabilities.copy(backend = NATIVE_BACKEND, kvm = false),
            )
        assertEquals(emptyList<String>(), nodeDiagnostics(native))
        assertTrue(
            nodeDiagnostics(native.copy(status = "offline"), 600_000)
                .first()
                .contains("le service cairn-native-node tourne")
        )
    }

    @Test
    fun supervisorRecoveryAppearsOnTheNodeEvenDuringAPrivilegeChange() {
        val native =
            node.copy(
                capabilities = node.capabilities.copy(backend = NATIVE_BACKEND, kvm = false),
                nativeModeStatus = "pending",
                executionReady = false,
                updateError =
                    "The native supervisor on this node cannot install this Cairn release. Rerun the installation command shown by the manager, then restart cairn-native-node when the node is idle.",
            )
        val health = nodeHealth(native)
        assertEquals(NodeHealthState.ATTENTION, health.state)
        assertTrue(health.detail.contains("superviseur natif"))
        assertTrue(health.detail.contains("commande d’installation affichée par le manager"))
        assertTrue(health.detail.contains("redémarrez cairn-native-node"))
        assertTrue(health.detail.contains("machine est inactive"))

        // The Windows installer restarts the service itself.
        val windows = native.copy(capabilities = native.capabilities.copy(os = "windows"))
        assertTrue(nodeHealth(windows).detail.endsWith("affichée par le manager."))
        assertTrue(
            nodeDiagnostics(windows.copy(status = "offline"), 600_000)
                .first()
                .contains("le service CairnNode tourne")
        )
    }

    @Test
    fun supervisorRecoveryInstructionSurvivesOlderReadinessWarnings() {
        val updateError = "Rerun the install command, then restart cairn-native-node."
        val updating =
            node.copy(
                executionReady = false,
                capabilities = node.capabilities.copy(backend = NATIVE_BACKEND, kvm = false),
                nativeEnabled = true,
                nativeAccounts = listOf("p"),
                updateError = updateError,
            )
        for (warning in
            listOf(
                updating.copy(nativeModeStatus = "pending"),
                updating.copy(budgetError = "cgroup"),
            )) {
            val reasons = nodeDiagnostics(warning)
            assertFalse(reasons[0].contains(updateError))
            assertTrue(reasons[1].contains(updateError))
        }
    }

    @Test
    fun exclusiveGrantsAreNeverSentFromTheNode() {
        val oldNode =
            wireJson.decodeFromString<ExecutionNode>(
                nodeWireFixture(
                    """{"id":"67096815-500d-5d8e-94fc-396f75f5aedf","name":"Desktop","status":"online"}"""
                )
            )
        assertTrue(oldNode.exclusiveAgents.isEmpty())
        assertNull(oldNode.exclusiveReservation)

        // Omitted, the server keeps the grants saved on each agent.
        val configuration =
            NodeConfiguration(
                name = "Desktop",
                accepting = true,
                tags = emptyList(),
                limits =
                    NodeResources(
                        cpu = 1,
                        memoryMiB = 128,
                        diskMiB = 128,
                    ),
                revision = "fixture",
                nativeAccounts = null,
                slots = 4,
            )
        assertFalse("exclusiveAgents" in wireJson.encodeToJsonElement(configuration).jsonObject)
    }

    @Test
    fun exclusiveReservationSurvivesNodeAndRunSerialization() {
        val encodedNode =
            wireJson.encodeToString(
                ExecutionNode.serializer(),
                node.copy(exclusiveReservation = reservation),
            )
        assertEquals(
            reservation,
            wireJson.decodeFromString<ExecutionNode>(encodedNode).exclusiveReservation,
        )
        val execution =
            ConversationExecution(
                chatId = "neighbor",
                status = "running",
                suspendedByExclusive = reservation,
            )
        assertEquals(
            reservation,
            wireJson
                .decodeFromString<ConversationExecution>(
                    wireJson.encodeToString(ConversationExecution.serializer(), execution)
                )
                .suspendedByExclusive,
        )
        val chat = Chat(id = "chat", status = "running", suspendedByExclusive = reservation)
        val decodedChat =
            wireJson.decodeFromString<Chat>(wireJson.encodeToString(Chat.serializer(), chat))
        assertEquals(reservation, decodedChat.suspendedByExclusive)
        assertTrue(decodedChat.exclusiveSuspended)
        assertFalse(decodedChat.copy(status = "failed").exclusiveSuspended)
        assertEquals("Exclusivité acquise", exclusiveReservationState(reservation.state))
        assertEquals("future-state", exclusiveReservationState("future-state"))
    }
}
