# Architecture decisions

Each ADR has a unique number. Link its full filename and subject when citing it.
Supersession notices at the top identify the affected part of a historical decision.
The remaining text records the decision at the time; use the linked operating guides
for current behavior.

## Index

| ADR | Decision |
| --- | --- |
| 0001 | [Preserve resumption and shared deliverables during archiving](0001-conversation-archives-and-shared-deliverables.md) |
| 0002 | [Move a conversation by pause and resume](0002-conversation-movement-by-pause-and-resume.md) |
| 0003 | [Keep Firecracker and defer GPU](0003-defer-gpu-until-direct-firecracker-support.md) |
| 0004 | [Local disk and asynchronous incremental backup](0004-local-disk-asynchronous-incremental-backup.md) |
| 0005 | [Track written blocks with dm-era in the guest](0005-guest-dm-era-write-tracking.md) |
| 0006 | [Transparent disk cache and separate archiving](0006-transparent-disk-cache-and-separate-archives.md) |
| 0007 | [Demand-paged disks and durable local journal](0007-demand-paged-disks-with-durable-local-journal.md) |
| 0008 | [Current disk publication without archives](0008-current-disk-publication-without-archives.md) |
| 0009 | [S3-backed disks required on every node](0009-s3-backed-disks-required-on-every-node.md) |
| 0010 | [Shared S3 blocks and immutable objects](0010-shared-block-incarnations.md) |
| 0011 | [Segmented local journal and confirmed protection transitions](0011-segmented-local-journal.md) |
| 0012 | [Shared slots and budgets per node](0012-shared-node-budgets.md) |
| 0013 | [Managed tools without the native Codex plugin catalog](0013-managed-tools-without-native-plugin-catalog.md) |
| 0014 | [Boot without unused physical-device probes](0014-boot-without-unused-device-probes.md) |
| 0015 | [Initialize empty Codex schemas in the image](0015-codex-schema-templates.md) |
| 0016 | [Reserve space for writes without serializing their I/O](0016-pending-write-headroom.md) |
| 0017 | [Share journal syncs across pending writes](0017-durable-journal-groups.md) |
| 0018 | [Direct block transport and shared RAM return](0018-direct-block-queues-and-shared-ram.md) |
| 0019 | [Pre-booted VMs with ready Codex](0019-booted-vms-with-ready-codex.md) |
| 0020 | [Bounded CPU-paused conversation retention](0020-paused-conversation-retention.md) |
| 0021 | [Final publication without blocking the next turn](0021-final-publication-without-blocking-the-next-turn.md) |
| 0022 | [Optional ublk transport and VMGenID](0022-optional-ublk-transport-and-vmgenid.md) |
| 0023 | [Periodic backups without freezing the guest](0023-periodic-journal-capture-without-guest-freeze.md) |
| 0024 | [Anonymous templates with shared private memory](0024-anonymous-snapshots-with-private-guest-memory.md) |
| 0025 | [Bounded pool for simultaneous arrivals](0025-bounded-pool-for-simultaneous-arrivals.md) |
| 0026 | [Codex: keep WebSocket after HTTP comparison](0026-codex-transport-first-output.md) |
| 0027 | [One journal reader for a stopped-disk publication transfer](0027-stopped-disk-publication-reader.md) |
| 0028 | [Autonomous installations reachable only through the official service](0028-autonomous-installations-behind-the-official-service.md) |
| 0029 | [Share whole installations without private conversations](0029-sharing-whole-installations.md) |
| 0030 | [Reclaim before the shared RAM limit, and resume killed VMs](0030-reclaim-before-the-shared-memory-limit.md) |
| 0031 | [Bounded warmup and runtime image recovery](0031-runtime-cache-and-warmup-failures.md) |
| 0032 | [Single official relay process before distributed coordination](0032-single-official-relay-process.md) |
| 0033 | [Direct connection when the network allows, relay fallback otherwise](0033-direct-connection-with-relay-fallback.md) |
| 0034 | [Cairn and Beacon before the first release](0034-cairn-and-beacon-before-release.md) |
| 0035 | [VM-local MCP channel relayed over vsock](0035-vm-local-mcp-channel.md) |
| 0036 | [Compression of immutable disk objects](0036-compressed-immutable-disk-objects.md) |
| 0037 | [Native execution behind coding-agent adapters](0037-coding-agent-execution-adapters.md) |
| 0038 | [Luau installation plugins and explicit external bot delegation](0038-luau-installation-plugins-and-external-bot-delegation.md) |
| 0039 | [Wait for required pull-request checks at an exact head](0039-required-pr-check-waits.md) |
| 0040 | [Durable exclusive node reservations](0040-exclusive-node-reservations.md) |
| 0041 | [Immediate permanent conversation deletion](0041-immediate-conversation-deletion.md) |
| 0042 | [OpenCode through native sessions and model-provider API keys](0042-opencode-api-key-integration.md) |
| 0043 | [Android performance diagnostics sent to Beacon by default](0043-client-performance-telemetry.md) |
| 0044 | [Public outbound UDP from agent microVMs](0044-public-outbound-udp.md) |
| 0045 | [Declarative plugin contributions and declared programs](0045-declarative-plugin-contributions.md) |
| 0046 | [Plugin transports and setup forms in Luau](0046-plugin-transports-and-forms-in-luau.md) |
| 0047 | [Multi-file plugin packages](0047-multi-file-plugin-packages.md) |
| 0048 | [Durable discard for current and retained guest images](0048-durable-discard-for-retained-guests.md) |
| 0049 | [Plugin-owned program installation and JSON/TOML manifests](0049-plugin-program-installers-and-toml-manifests.md) |
| 0050 | [Trusted native execution alongside Firecracker](0050-trusted-native-execution.md) |
| 0051 | [All agent permissions are configured on the agent page](0051-agent-centric-permissions.md) |
| 0052 | [Native workspaces use the VM journal through host ublk](0052-native-ublk-workspaces-and-idle-eviction.md) |
| 0053 | [GitHub as a bundled Cairn plugin](0053-github-as-a-bundled-plugin.md) |
| 0054 | [Existing conversations can explicitly migrate between Linux backends](0054-explicit-conversation-backend-migration.md) |
| 0055 | [ublk as the sole VM block transport](0055-ublk-only-vm-storage.md) |
| 0056 | [Generic plugin OAuth, private transfers and Gmail](0056-plugin-oauth-file-transfers-and-gmail.md) |
| 0057 | [Guided plugin setup and shared provider apps](0057-guided-plugin-setup.md) |
| 0058 | [Prepared native project bases use sealed journal segments](0058-prepared-native-project-bases.md) |
| 0059 | [Delegated tasks across coding agents and models](0059-delegated-tasks.md) |
| 0060 | [Grouped wait conditions](0060-grouped-wait-conditions.md) |
| 0061 | [One account pool for all coding agents](0061-one-account-pool-for-coding-agents.md) |
| 0062 | [Verified block cache and active synchronization budget](0062-verified-block-cache-and-active-backup-budget.md) |
| 0063 | [Bounded recovery after transient agent failures](0063-bounded-agent-error-recovery.md) |
| 0064 | [Opt-in agent access to the current installation](0064-opt-in-installation-tools-for-agents.md) |
| 0065 | [Durable conversation wakeups](0065-durable-conversation-wakeups.md) |
| 0066 | [Readable slugs for installations and conversations](0066-readable-workspace-urls.md) |
| 0067 | [Durable conditions for conversation continuation](0067-durable-condition-waits.md) |
| 0068 | [Owner-chosen agents for bot delegation](0068-owner-chosen-agents-for-bot-delegation.md) |
| 0069 | [Nodes introduced by Beacon, without addresses](0069-nodes-introduced-by-beacon.md) |
| 0070 | [Automatic bounded native disk growth](0070-automatic-native-disk-growth.md) |
| 0071 | [Managed plugin program caches](0071-managed-plugin-program-caches.md) |
| 0072 | [Fast journal recovery and receipt reconciliation](0072-fast-journal-recovery-and-receipt-reconciliation.md) |
| 0073 | [Automatic placement with per-agent node priorities](0073-automatic-agent-placement.md) |
| 0074 | [Common Cairn tool for agent questions](0074-common-agent-question-tool.md) |
| 0075 | [Plugin hooks, codeless rules and resource-scoped grants](0075-plugin-hooks-rules-and-scoped-grants.md) |
| 0076 | [Direct node storage transfers](0076-direct-node-storage-transfers.md) |
| 0077 | [Native close with independent backend namespaces](0077-native-close-with-independent-backend-namespaces.md) |
| 0078 | [Timeline semantics belong to Cairn](0078-cairn-timeline.md) |
| 0079 | [Shared native configuration for both edit modes](0079-native-coding-agent-configuration.md) |
| 0080 | [Plan turns are bounded by Cairn, not by the model](0080-plan-turns.md) |
| 0081 | [Side questions use Claude Code's native side mechanism; Codex stays unavailable](0081-native-side-questions.md) |
| 0082 | [Explicit backend moves reuse VM disks](0082-move-vm-disks-between-execution-backends.md) |
| 0083 | [Local conversation disks without S3](0083-local-conversation-disks-without-s3.md) |
| 0084 | [Drain native filesystem access per attempt](0084-native-attempt-access-drain.md) |
| 0085 | [Managed administrator Docker lifecycle](0085-managed-administrator-docker-lifecycle.md) |
| 0086 | [Attribute native filesystem holders before physical retirement](0086-native-filesystem-holder-recovery.md) |
| 0087 | [Isolate native physical disk cleanup from execution availability](0087-isolated-native-disk-cleanup.md) |
| 0088 | [Native directories and local VM images without application transport](0088-native-directories-and-direct-vm-images.md) |
| 0089 | [Background jobs and live environment waits](0089-background-jobs-and-live-environment-waits.md) |
| 0090 | [Antigravity through the `agy` CLI, bounded by Cairn hooks](0090-antigravity-coding-agent.md) |
| 0091 | [Failed turns return unsent messages](0091-failed-turns-return-unsent-messages.md) |
| 0092 | [Instant native environment start](0092-instant-native-environment-start.md) |
| 0093 | [Side questions use each engine's own side mechanism, qualified per release](0093-engine-side-questions.md) |
| 0094 | [Schedules are Clock hook rules](0094-programmations-as-clock-hook-rules.md) |
| 0095 | [Start or steer by key, once per deduplication key](0095-start-or-steer-by-key-with-deduplication.md) |
| 0096 | [Remove restorable trash](0096-remove-restorable-trash.md) |
| 0097 | [Tool activity arrives summarized; details load on open](0097-summarized-activity-on-the-conversation-wire.md) |
| 0098 | [Fork a conversation from its messages](0098-conversation-forks.md) |
| 0099 | [Implicit completion at turn end; only blocking is declared](0099-implicit-completion.md) |
| 0100 | [Automatically share native pool throughput](0100-native-io-sharing.md) |
| 0101 | [Cairn-provided Patchright browser and encrypted persistent profiles](0101-patchright-browser-for-agents.md) |
| 0102 | [Owner-authorized agent administration](0102-bounded-agent-administration.md) |
| 0103 | [Size the project archive cache from free disk, and evict by use](0103-adaptive-project-archive-cache.md) |
| 0104 | [Serve people before background work on saturated nodes](0104-people-before-background-work.md) |
| 0105 | [Idle native environments between two messages](0105-idle-native-environments.md) |
| 0106 | [Let native executions use the whole disk](0106-unlimited-native-disk-throughput.md) |
| 0107 | [Pursue a goal over several turns](0107-conversation-goals.md) |
| 0108 | [Run native nodes on Windows, as administrator only](0108-native-windows-nodes.md) |
| 0109 | [Manage agents from installation conversations](0109-installation-agent-management.md) |
| 0110 | [Keep the latest events of a source to try rules](0110-recent-events-to-try-rules.md) |
| 0111 | [Continue on an agent's fallback model](0111-fallback-model-of-an-agent.md) |
| 0112 | [Let a scheduled agent refresh its own prompt](0112-scheduled-prompt-refresh.md) |
| 0113 | [Show a shared conversation as Cairn does](0113-shared-conversation-page.md) |

## Renumbered collisions

The duplicate filenames below were assigned unused numbers. No ADR was deleted.
Earlier links in issues and PRs can be resolved with this table.

| Former filename | Current decision |
| --- | --- |
| `0002-one-account-pool-for-coding-agents.md` | [ADR-0061](0061-one-account-pool-for-coding-agents.md) |
| `0012-verified-block-cache-and-active-backup-budget.md` | [ADR-0062](0062-verified-block-cache-and-active-backup-budget.md) |
| `0032-bounded-agent-error-recovery.md` | [ADR-0063](0063-bounded-agent-error-recovery.md) |
| `0036-opt-in-installation-tools-for-agents.md` | [ADR-0064](0064-opt-in-installation-tools-for-agents.md) |
| `0037-durable-conversation-wakeups.md` | [ADR-0065](0065-durable-conversation-wakeups.md) |
| `0037-readable-workspace-urls.md` | [ADR-0066](0066-readable-workspace-urls.md) |
| `0038-durable-condition-waits.md` | [ADR-0067](0067-durable-condition-waits.md) |
| `0059-owner-chosen-agents-for-bot-delegation.md` | [ADR-0068](0068-owner-chosen-agents-for-bot-delegation.md) |
| `0059-nodes-introduced-by-beacon.md` | [ADR-0069](0069-nodes-introduced-by-beacon.md) |
| `0060-automatic-native-disk-growth.md` | [ADR-0070](0070-automatic-native-disk-growth.md) |
| `0077-plan-turns.md` | [ADR-0080](0080-plan-turns.md) |
| `0078-plan-turns.md` | [ADR-0080](0080-plan-turns.md) |
| `0081-move-vm-disks-between-execution-backends.md` | [ADR-0082](0082-move-vm-disks-between-execution-backends.md) |
