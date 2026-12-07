package build.cairn.app.ui

import build.cairn.app.data.*
import java.time.LocalDateTime
import java.time.ZoneId
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class SignalPresentationTest {
    @Test
    fun `exclusive suspension keeps active work visible without working animation and preserves attention`() {
        val reservation =
            ExclusiveReservation(
                id = "reservation",
                nodeId = "node",
                ownerRunId = "owner",
                reason = "Build",
                state = "acquired",
            )
        val chat =
            Chat(
                id = "suspended",
                status = "running",
                agentName = "Cairn",
                suspendedByExclusive = reservation,
            )
        val feed =
            buildFeed(
                listOf(
                    chat,
                    chat.copy(id = "question", pendingQuestions = 1),
                    chat.copy(id = "failed", status = "failed", error = "Erreur prioritaire"),
                )
            )
        assertEquals(1, feed.running.size)
        assertTrue(
            feed.running.all { !it.working && it.subtitle.startsWith("Suspendue (exclusivité)") }
        )
        assertEquals(listOf(FeedKind.QUESTION, FeedKind.FAILED_CHAT), feed.forYou.map { it.kind })
        assertEquals("Erreur prioritaire", feed.forYou.last().subtitle)
    }

    @Test
    fun `questions a member cannot answer wait for someone with access`() {
        val question = Chat(id = "question", agentId = MAIN_AGENT_ID, pendingQuestions = 1)
        val member = buildFeed(listOf(question), usable = emptyList())
        assertTrue(member.forYou.isEmpty())
        assertEquals(
            listOf("En attente d’une personne ayant accès à l’agent"),
            member.waiting.map { it.subtitle },
        )
        val allowed = buildFeed(listOf(question), usable = listOf(MAIN_AGENT_ID))
        assertEquals(listOf(FeedKind.QUESTION), allowed.forYou.map { it.kind })
    }

    @Test
    fun `automatic quota waits follow dated resumptions and preserve attention and suspension`() {
        val quota =
            Chat(
                id = "quota",
                status = "running",
                accountWaitReason =
                    "Usage exhausted. Waiting for an available Codex account to resume.",
            )
        val feed =
            buildFeed(
                listOf(
                    quota,
                    quota.copy(
                        id = "admission",
                        status = "queued",
                        accountWaitReason =
                            "Waiting for a Claude Code account with available usage.",
                    ),
                    quota.copy(id = "question", pendingQuestions = 1),
                    quota.copy(id = "paused", paused = true),
                    quota.copy(id = "failed", status = "failed"),
                    quota.copy(id = "reconnect", accountRequired = "codex"),
                    quota.copy(
                        id = "suspended",
                        suspendedByExclusive =
                            ExclusiveReservation(
                                id = "reservation",
                                nodeId = "node",
                                ownerRunId = "owner",
                                reason = "Build",
                                state = "acquired",
                            ),
                    ),
                    Chat(
                        id = "dated",
                        status = "succeeded",
                        wakeup =
                            wakeupFixture(
                                id = "wake",
                                reason = "",
                                seconds = 60,
                                createdAt = 1,
                                wakeAt = 300,
                            ),
                    ),
                )
            )
        assertEquals(
            listOf("chat:dated", "chat:quota", "chat:admission"),
            feed.waiting.map { it.key },
        )
        assertTrue(
            feed.waiting.drop(1).all {
                it.subtitle == "En attente de quota" && it.wakeAt == null && !it.working
            }
        )
        assertEquals(
            listOf("chat:question", "chat:failed", "chat:reconnect"),
            feed.forYou.map { it.key },
        )
        assertEquals(FeedKind.RECONNECT, feed.forYou.last().kind)
        assertEquals("Compte Codex requis pour continuer", feed.forYou.last().subtitle)
        assertEquals(listOf("chat:paused"), feed.recent.map { it.key })
        assertEquals(listOf("chat:suspended"), feed.running.map { it.key })
        assertEquals(
            FeedKind.RUNNING_CHAT,
            buildFeed(listOf(quota.copy(accountWaitReason = null))).running.single().kind,
        )
        // The live conversation list projects accountRequired on the chat without embedding run.
        val listProjected =
            buildFeed(
                listOf(
                    Chat(
                        id = "claude-missing",
                        status = "queued",
                        accountRequired = "claude",
                        accountWaitReason =
                            "Connect a Claude Code account in Connections before running this agent.",
                    ),
                    Chat(
                        id = "paused-missing",
                        status = "queued",
                        paused = true,
                        accountRequired = "claude",
                    ),
                    Chat(
                        id = "paused-running",
                        status = "running",
                        paused = true,
                        accountRequired = "claude",
                    ),
                )
            )
        assertEquals(
            setOf("chat:claude-missing", "chat:paused-missing", "chat:paused-running"),
            listProjected.forYou.map { it.key }.toSet(),
        )
        assertTrue(listProjected.forYou.all { it.kind == FeedKind.RECONNECT })
        assertEquals(
            setOf("Compte Claude Code requis pour continuer"),
            listProjected.forYou.map { it.subtitle }.toSet(),
        )
        assertTrue(listProjected.running.isEmpty())
        assertTrue(listProjected.recent.isEmpty())
        // An expired snooze on a reconnect-blocked chat returns to Besoin de vous while staying
        // unread.
        val expiredReconnect =
            buildFeed(
                listOf(
                    Chat(
                        id = "claude-reminder",
                        status = "queued",
                        accountRequired = "claude",
                        snoozedUntil = 50,
                        unread = true,
                        readAt = 100,
                    )
                ),
                now = 100,
            )
        assertEquals(listOf(FeedSectionKind.NEEDS_YOU), expiredReconnect.sections.map { it.kind })
        assertEquals(FeedKind.RECONNECT, expiredReconnect.forYou.single().kind)
        assertTrue(expiredReconnect.forYou.single().unread)
    }

    private val zone = ZoneId.of("Europe/Paris")

    private fun at(year: Int, month: Int, day: Int, hour: Int, minute: Int = 0) =
        LocalDateTime.of(year, month, day, hour, minute).atZone(zone).toInstant().toEpochMilli()

    @Test
    fun `feed puts questions, failures and reconnections first, then live work, then the rest`() {
        val chats =
            listOf(
                Chat(
                    id = "question",
                    title = "Choisir la pagination",
                    agentName = "Designer",
                    pendingQuestions = 2,
                    updatedAt = 5,
                ),
                Chat(
                    id = "running",
                    title = "Refonte Android",
                    agentName = "Cairn",
                    projectName = "Manager",
                    status = "running",
                    run =
                        Run(
                            id = "r1",
                            status = "running",
                            startedAt = 100,
                            chatId = "",
                        ),
                    updatedAt = 4,
                ),
                Chat(
                    id = "queued",
                    title = "En file",
                    agentName = "Cairn",
                    status = "queued",
                    updatedAt = 3,
                ),
                Chat(
                    id = "paused",
                    title = "Mise en pause",
                    agentName = "Cairn",
                    status = "running",
                    paused = true,
                    updatedAt = 2,
                ),
                Chat(
                    id = "failed",
                    title = "Échec du build",
                    agentName = "Ops",
                    status = "failed",
                    error = "Tests rouges\ndétail",
                    updatedAt = 1,
                ),
                Chat(
                    id = "reconnect",
                    title = "Attente Claude",
                    agentName = "Claude",
                    status = "queued",
                    updatedAt = 6,
                    run =
                        Run(
                            id = "r2",
                            status = "queued",
                            accountWaitReason =
                                "Connect a Claude Code account in Connections before running this agent.",
                            accountRequired = "claude",
                            chatId = "",
                        ),
                ),
                Chat(
                    id = "idle",
                    title = "Ancienne conversation",
                    agentName = "Cairn",
                    updatedAt = 0,
                ),
            )
        val feed = buildFeed(chats)
        assertEquals(
            listOf(
                FeedKind.RECONNECT,
                FeedKind.QUESTION,
                FeedKind.FAILED_CHAT,
            ),
            feed.forYou.map { it.kind },
        )
        assertEquals("2 questions vous attendent", feed.forYou[1].subtitle)
        assertEquals("Tests rouges", feed.forYou[2].subtitle)
        assertEquals(listOf("chat:running", "chat:queued"), feed.running.map { it.key })
        assertEquals("Cairn · Manager", feed.running.first().subtitle)
        assertEquals("En attente · Cairn", feed.running.last().subtitle)
        // Only work that is running animates; queued work keeps its static badge.
        assertEquals(listOf(true, false), feed.running.map { it.working })
        assertEquals(listOf("chat:paused", "chat:idle"), feed.recent.map { it.key })
        assertTrue(feed.recent.first().subtitle.startsWith("En pause"))
    }

    @Test
    fun `each row carries the coding agent of its latest turn`() {
        val feed =
            buildFeed(
                listOf(
                    Chat(
                        id = "switched",
                        status = "running",
                        provider = "claude",
                        requester = ChatRequester(chatId = "parent", title = "Review request"),
                    ),
                    Chat(id = "new"),
                )
            )
        assertEquals(
            listOf("chat:switched" to "claude"),
            feed.running.map { it.key to it.harness },
        )
        assertNull(feed.recent.single().harness)
        assertEquals(
            FeedRequester("Review request", "parent"),
            feed.running.single { it.chatId == "switched" }.requester,
        )
    }

    @Test
    fun `acknowledging a blocked result keeps its scheduled wait visible`() {
        val chat =
            Chat(
                id = "scheduled",
                status = "succeeded",
                finishedAt = 20,
                unread = true,
                outcome = TaskOutcome(status = "blocked", reason = "Vérifier la CI"),
                wakeup =
                    ChatWakeup(
                        id = "wake",
                        messageId = null,
                        reason = "Vérifier la CI",
                        createdAt = 20,
                        seconds = 60,
                        wakeAt = 60_020,
                    ),
            )
        assertEquals(FeedKind.REVIEW, buildFeed(listOf(chat)).forYou.single().kind)
        val acknowledged = buildFeed(listOf(chat), read = mapOf("chat:scheduled" to 20))
        assertEquals(FeedKind.WAITING_CHAT, acknowledged.waiting.single().kind)
        assertTrue(acknowledged.recent.isEmpty())
    }

    @Test
    fun `a due snooze reminds the account about paused or delegated conversations`() {
        val chats =
            listOf(
                Chat(id = "paused", paused = true, unread = true, readAt = 40, snoozedUntil = 40),
                Chat(
                    id = "delegated",
                    requestedBy =
                        build.cairn.contracts.ConversationRequester(
                            chatId = "parent",
                            runId = "run",
                        ),
                    status = "succeeded",
                    unread = true,
                    finishedAt = 20,
                    readAt = 40,
                    snoozedUntil = 40,
                ),
            )
        val feed = buildFeed(chats, read = mapOf("chat:delegated" to 20), now = 39)
        assertEquals(listOf("chat:paused", "chat:delegated"), feed.unread.map { it.key })
        assertTrue(
            buildFeed(
                    chats,
                    read = mapOf("chat:paused" to 40, "chat:delegated" to 40),
                    now = 40,
                )
                .unread
                .isEmpty()
        )
    }

    @Test
    fun `a snoozed conversation asks again tomorrow at nine, local time`() {
        val zone = ZoneId.of("Europe/Paris")
        val evening = LocalDateTime.of(2026, 10, 20, 22, 30).atZone(zone).toInstant().toEpochMilli()
        assertEquals(
            LocalDateTime.of(2026, 10, 21, 9, 0).atZone(zone).toInstant().toEpochMilli(),
            tomorrowMorning(evening, zone),
        )
    }

    @Test
    fun `read acknowledgement keeps the open conversation before the next unread page`() {
        val chats =
            listOf(
                Chat(
                    id = "a",
                    title = "First result",
                    unread = true,
                    finishedAt = 30,
                    updatedAt = 30,
                ),
                Chat(
                    id = "b",
                    title = "Second result",
                    unread = true,
                    finishedAt = 20,
                    updatedAt = 20,
                ),
                Chat(id = "c", title = "Recent", updatedAt = 10),
            )
        val before = buildFeed(chats).keys()
        val after =
            buildFeed(chats.map { if (it.id == "a") it.copy(unread = false) else it }).keys()
        assertEquals(listOf("chat:b", "chat:a", "chat:c"), after)
        val held = pagerKeys(after, before, 0)
        assertEquals(listOf("chat:a", "chat:b", "chat:c"), held)
        assertEquals("chat:b", held[1])
    }

    @Test
    fun `consecutive forward swipes keep the initial order as results are read`() {
        val initial = listOf("chat:a", "chat:b", "chat:c")
        val afterOpeningA = pagerKeys(listOf("chat:b", "chat:c", "chat:a"), initial, page = 0)
        assertEquals(initial, afterOpeningA)
        assertEquals("chat:b", afterOpeningA[1])

        val afterOpeningB = pagerKeys(listOf("chat:c", "chat:b", "chat:a"), afterOpeningA, page = 1)
        assertEquals(initial, afterOpeningB)
        assertEquals("chat:c", afterOpeningB[2])
    }

    @Test
    fun `navigation badge counts unread questions and results independently of actions`() {
        val chats =
            listOf(
                Chat(id = "a", title = "Result", unread = true, finishedAt = 30),
                Chat(
                    id = "b",
                    title = "Question",
                    pendingQuestions = 1,
                    unread = true,
                    readAt = 40,
                ),
            )
        assertEquals(
            FilAttention(toRead = 2),
            filAttention(buildFeed(chats)),
        )
        assertEquals(
            FilAttention(toRead = 1),
            filAttention(buildFeed(chats, read = mapOf("chat:a" to 30L))),
        )
        val read = buildFeed(chats, read = mapOf("chat:a" to 30L, "chat:b" to 40L))
        assertEquals(FilAttention(), filAttention(read))
        assertEquals(
            listOf("b"),
            read.sections.single { it.kind == FeedSectionKind.NEEDS_YOU }.items.map { it.chatId },
        )
    }

    @Test
    fun `summary and greeting describe the feed`() {
        assertEquals("Tout est calme.", feedSummary(Feed(emptyList(), emptyList(), emptyList())))
        val item = FeedItem("k", FeedKind.CHAT, "t", "s", "a", "a")
        assertEquals(
            "1 agent au travail · 2 éléments pour vous",
            feedSummary(Feed(listOf(item, item), listOf(item), emptyList())),
        )
        assertEquals("Bonjour.", greeting(9))
        assertEquals("Bonsoir.", greeting(21))
        assertEquals("Bonsoir.", greeting(3))
    }

    @Test
    fun `cron expressions are described in words or kept verbatim`() {
        assertEquals("Tous les jours · 09:00", describeCron("0 9 * * *"))
        assertEquals("Chaque lundi · 09:00", describeCron("0 9 * * 1"))
        assertEquals("Chaque dimanche · 18:30", describeCron("30 18 * * 0"))
        assertEquals("Chaque vendredi · 07:05", describeCron("5 7 * * FRI"))
        assertEquals("En semaine · 08:00", describeCron("0 8 * * 1-5"))
        assertEquals("Le week-end · 10:00", describeCron("0 10 * * 6,0"))
        assertEquals("Les lundi, jeudi · 09:00", describeCron("0 9 * * 1,4"))
        assertEquals("Le 1er du mois · 10:00", describeCron("0 10 1 * *"))
        assertEquals("Le 15 du mois · 06:00", describeCron("0 6 15 * *"))
        assertEquals("Toutes les heures", describeCron("0 * * * *"))
        assertEquals("Toutes les heures à :15", describeCron("15 * * * *"))
        assertEquals("Toutes les 15 minutes", describeCron("*/15 * * * *"))
        assertEquals("Chaque minute", describeCron("* * * * *"))
        assertEquals("Cron · 0 9 * 1 *", describeCron("0 9 * 1 *"))
        assertEquals("Cron · 0 9-17 * * *", describeCron("0 9-17 * * *"))
        assertEquals("Cron · @daily", describeCron("@daily"))
    }

    @Test
    fun `search finds every kind of item with title matches first`() {
        val state =
            Workspace(
                agents =
                    listOf(
                        Agent(
                            exclusiveNodes = emptyList(),
                            plugins = emptyList(),
                            revision = "",
                            createdAt = 0,
                            access =
                                AccessPolicy(
                                    mcpTools = build.cairn.contracts.McpTools(emptyMap()),
                                    projects = null,
                                    skills = null,
                                    mcps = null,
                                ),
                            id = "5ca9d6c5-caa1-5234-8069-c22f7aa2da85",
                            name = "Revue de code",
                            description = "Relit les PR",
                        ),
                        Agent(
                            exclusiveNodes = emptyList(),
                            plugins = emptyList(),
                            revision = "",
                            createdAt = 0,
                            access =
                                AccessPolicy(
                                    mcpTools = build.cairn.contracts.McpTools(emptyMap()),
                                    projects = null,
                                    skills = null,
                                    mcps = null,
                                ),
                            id = "ae334e0d-2067-57a0-8791-222ba70e89e8",
                            name = "Ops",
                            description = "Revue des déploiements",
                        ),
                    ),
                projects =
                    listOf(
                        Project(
                            "5bfed223-205d-577b-a9eb-2561157d92ff",
                            "Cairn",
                            description = "Revue continue",
                        )
                    ),
                skills = listOf(Skill(name = "revue", description = "Guide de revue")),
            )
        val chats =
            listOf(
                Chat(
                    id = "c",
                    title = "Relecture PR",
                    agentName = "Revue de code",
                    agentId = "5ca9d6c5-caa1-5234-8069-c22f7aa2da85",
                ),
                Chat(
                    id = "22db892f-1069-55df-8435-9b003528bdcf",
                    title = "Autre",
                    agentName = "Cairn",
                ),
            )
        val hits = searchWorkspace("revue", chats, state)
        assertEquals(
            setOf(
                SearchKind.CHAT,
                SearchKind.AGENT,
                SearchKind.PROJECT,
                SearchKind.SKILL,
            ),
            hits.map { it.kind }.toSet(),
        )
        assertTrue(
            hits.none {
                it.id == "22db892f-1069-55df-8435-9b003528bdcf"
            }
        )
        // Title matches first: the agent named "Revue de code" before "Ops" (description only).
        assertTrue(
            hits.indexOfFirst { it.id == "5ca9d6c5-caa1-5234-8069-c22f7aa2da85" } <
                hits.indexOfFirst { it.id == "ae334e0d-2067-57a0-8791-222ba70e89e8" }
        )
        assertEquals("Revue de code", hits.first { it.kind == SearchKind.CHAT }.avatar)
        assertTrue(searchWorkspace("   ", chats, state).isEmpty())

        // Members find only the agents they may start a conversation with.
        val member = searchWorkspace("revue", chats, state.copy(usableAgents = emptyList()))
        assertTrue(member.none { it.kind == SearchKind.AGENT })
    }

    @Test
    fun `highlight marks the first case-insensitive match`() {
        val style = androidx.compose.ui.text.SpanStyle()
        val marked = highlight("Revue hebdomadaire", "HEBDO", style)
        assertEquals("Revue hebdomadaire", marked.text)
        assertEquals(6, marked.spanStyles.single().start)
        assertEquals(11, marked.spanStyles.single().end)
        assertTrue(highlight("Autre", "revue", style).spanStyles.isEmpty())
    }

    @Test
    fun `stamps and elapsed times are short and relative`() {
        val now = at(2026, 9, 25, 14, 0)
        assertEquals("09:30", shortStamp(at(2026, 9, 25, 9, 30), now, zone))
        assertEquals("Hier", shortStamp(at(2026, 9, 24, 22, 0), now, zone))
        assertEquals("Lun.", shortStamp(at(2026, 9, 21, 9, 0), now, zone))
        assertEquals("3 août", shortStamp(at(2026, 8, 3, 9, 0), now, zone))
        assertEquals("3 août 2025", shortStamp(at(2025, 8, 3, 9, 0), now, zone))
        assertEquals("", shortStamp(0, now, zone))
        assertEquals("Aujourd’hui · 18:00", upcomingStamp(at(2026, 9, 25, 18, 0), now, zone))
        assertEquals("Demain · 09:00", upcomingStamp(at(2026, 9, 26, 9, 0), now, zone))
        assertEquals("lun. 28 sept. · 09:00", upcomingStamp(at(2026, 9, 28, 9, 0), now, zone))
        assertEquals("ven. 1 janv. 2027 · 09:00", upcomingStamp(at(2027, 1, 1, 9, 0), now, zone))
        assertEquals("< 1 min", elapsed(now - 20_000, now))
        assertEquals("14 min", elapsed(now - 14 * 60_000, now))
        assertEquals("2 h 05", elapsed(now - 125 * 60_000, now))
        assertEquals("", elapsed(null, now))
    }

    @Test
    fun `dock selection follows the section a screen belongs to`() {
        assertEquals("fil", dockSelection("fil"))
        assertEquals("fil", dockSelection("chat/{id}"))
        assertEquals("fil", dockSelection("new-chat?agent={agent}&project={project}"))
        assertEquals("fil", dockSelection("search"))
        assertEquals("rules", dockSelection("rules?agent={agent}&instance={instance}&rule={rule}"))
        assertEquals("atelier", dockSelection("run/{id}"))
        assertEquals("atelier", dockSelection("atelier"))
        assertEquals("atelier", dockSelection("connections"))
        assertEquals("atelier", dockSelection("runs"))
    }

    @Test
    fun `connection summary reports coding agents without a usable account and the best capacity`() {
        val codex =
            listOf(
                Account(
                    id = "a",
                    provider = "codex",
                    name = "Perso",
                    state = "ready",
                    remainingPercent = 40.0,
                ),
                Account(
                    id = "b",
                    provider = "codex",
                    name = "Pro",
                    state = "ready",
                    remainingPercent = 70.0,
                ),
                Account(
                    id = "c",
                    provider = "codex",
                    name = "Off",
                    enabled = false,
                    state = "ready",
                    remainingPercent = 99.0,
                ),
            )
        val summary =
            ConnectionSummary(
                setOf("codex", "claude"),
                AccountsView(codex, required = listOf("claude")),
            )
        assertEquals(listOf("claude"), summary.missing)
        assertEquals(2, summary.ready("codex").size)
        assertEquals(3, summary.total("codex"))
        assertEquals(70.0, summary.remaining("codex")!!, 0.0)
        // The server says which coding agents wait for the user; only those in use matter.
        assertEquals(
            emptyList<String>(),
            ConnectionSummary(setOf("codex"), AccountsView(required = listOf("claude"))).missing,
        )
        // Unknown state is not reported as missing.
        assertEquals(emptyList<String>(), ConnectionSummary(setOf("claude"), null).missing)
        assertNull(ConnectionSummary(setOf("codex"), null).remaining("codex"))
    }

    @Test
    fun `account statuses, windows and resets read naturally in French`() {
        val now = 1_790_000_000_000
        assertEquals("Prochain", accountStatusLabel(Account(id = "a", name = "A", status = "next")))
        assertNull(accountStatusLabel(Account(id = "a", name = "A", status = "ready")))
        assertEquals(
            "Reprise dans 48 min",
            accountStatusLabel(
                Account(id = "a", name = "A", status = "waiting", resetsAt = now / 1000 + 48 * 60),
                now,
            ),
        )
        assertEquals("dans 2 h 05", resetsIn(now / 1000 + 125 * 60, now))
        assertEquals("maintenant", resetsIn(now / 1000 - 5, now))
        assertEquals(
            "5 heures",
            windowLabel(AccountWindow(id = "w", label = "5-hour window", durationMins = 300)),
        )
        assertEquals(
            "Semaine",
            windowLabel(AccountWindow(id = "w", label = "Weekly", durationMins = 10080)),
        )
        assertEquals(
            "Semaine · Opus",
            windowLabel(
                AccountWindow(
                    id = "w",
                    label = "Weekly · Opus",
                    durationMins = 10080,
                    models = listOf("opus"),
                )
            ),
        )
        assertEquals(40.0, AccountWindow(id = "w", usedPercent = 60.0).remaining, 0.0)
        assertEquals(0.0, AccountWindow(id = "w", usedPercent = 105.0).remaining, 0.0)
        val usage =
            AccountUsage(
                windows =
                    listOf(
                        AccountWindow(id = "week", durationMins = 10080),
                        AccountWindow(id = "opus", models = listOf("opus")),
                        AccountWindow(id = "five", durationMins = 300),
                    )
            )
        assertEquals(listOf("five", "week"), usage.general.map { it.id })
    }

    @Test
    fun `identity colours and initials are stable`() {
        assertEquals(identityColor("agent-1"), identityColor("agent-1"))
        assertEquals("R", initial("revue de code"))
        assertEquals("C", initial("  « Cairn »"))
        assertEquals("?", initial("   "))
    }
}
