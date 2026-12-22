# Operating a native node

Native execution is for selected agents used by trusted people. It runs host GPU
APIs under a managed account while the owner continues using the computer. It
provides less isolation than Firecracker. GPU memory exhaustion, desktop slowdown
and driver bugs remain possible; no software boundary can promise a GPU job will
never crash a driver. Review code before testing on a personal workstation.

## Requirements and enrollment

Use Linux x86-64 with systemd 255+, cgroup v2, Python 3, curl, useradd/usermod,
e2fsprogs, rsync and a dedicated XFS or ext4 project-quota data pool. Protected
XFS launch uses idmapped mounts with a compatible kernel and util-linux 2.39
or later. A missing mount capability uses journaled host ownership.
Host libraries must be
compatible with the published coding engines. The installed GPU
driver, render/video device permissions and application libraries must already
work. Cairn does not install GPU drivers, detach a GPU or close a graphical session.
Enrollment verifies the quota pool before starting or draining the controller.
The installation manager must be configured; conversation disks require no S3 storage.

As the installation owner, open Nodes, add a machine and choose Native process.
Use the generated installer on that node and enter the single-use code when asked.
Without a direct manager address, it first installs the node gateway, which Beacon
introduces to the manager ([additional execution nodes](DEPLOYMENT.md#additional-execution-nodes)).
The installer creates `cairn-workload`, installs a root-owned systemd controller,
and leaves native execution disabled. In Configure, explicitly enable native work,
select trusted people and conservative CPU/RAM/disk limits. Configure a native
agent and select this node. Other agents retain their Firecracker backend.

Approved updates drain the node before selecting the verified candidate. The
selected candidate is retained across failed health checks and service restarts.
A durable update record retries the manager's maintenance-completion
acknowledgement once the candidate is healthy, including after a lost reply.

Start a new conversation as a trusted person. An authorized coordinator can also
start a conversation with that native agent through its installation tools. Each
follow-up, resume, scheduled dispatch and delegated run retains and rechecks its
originating permission. Previously unattributed conversations and external plugin
origins cannot silently gain host access. Explicit node moves may change an
existing conversation’s backend under those same checks; see ADR-0082.

## Switching an existing machine

A node keeps the execution backend it enrolled with; a heartbeat reporting another
backend is refused. To move a Firecracker machine to native execution, or back, use
Switch to native (or Switch to VM) on its node. Cairn pre-fills the machine name
and the other backend. Run the generated installer on the same machine: the new
runtime enrolls as a separate node with its own identity, grants and storage,
alongside the existing one. After its configuration and agent step, Cairn offers to
retire the previous node. The invitation assigns the replacement's identity before
it connects, so another enrollment cannot advance this switch. Every invitation
and enrolling component must carry the current identity and version.
Revoking it from there also returns conversations fixed
to or preferring that node to automatic placement; a plain revocation keeps those
explicit choices waiting. Switch each agent's backend on its page and allow the
new node. Existing conversations show **Migrate this conversation…** in their
execution-node details on web and Android. Confirming discards the working files:
the environment expires and its first empty environment starts on the selected
node. History, attachments and artifacts remain. The current turn stops, questions
close, and queued messages and waits keep their continuations. An agent changing
the node of its own conversation continues there. Other conversations wait for
their next message. There is no
disk transfer or physical conversion. Back up needed files before confirmation.
Finally run the uninstall command shown for the previous runtime.

The public Cairn MCP and the `cairn_installation` agent tool expose the same setup
and retirement controls: `list_nodes`, `list_native_callers`,
`create_node_enrollment`, `update_node`, `delete_stale_disks`, `update_node_storage` and `revoke_node`. Installation management
access is required for mutations; read-only public MCP access cannot enroll,
configure or revoke a node. Agent installation grants are checked again in each
mutation transaction. Enroll the other backend, wait for the returned `nodeId`,
configure its native trust when applicable, and grant agents through `update_agent`.
Only after the replacement is ready, revoke the old identity with
`discardWorkingFiles: true` and `releasePlacements: true`. Plain revocation also
requires the discard confirmation but preserves existing placement choices.
Revocation expires every environment on the node; the next turn starts empty.
`get_chat_backend_migration` previews the saved/profile backend difference,
authorized destinations and the working-file loss warning. `migrate_chat_backend`
accepts either `chatId` or `runId`, plus `nodeId`, the destination `backend`,
`confirm: true` and, while the environment exists, `discardWorkingFiles: true`.
For an already expired environment the discard confirmation and warning are
unnecessary. These tools neither install nor uninstall a runtime on the host.

## Daily use

An agent can use all nodes, including future ones, or an explicit selection.
New conversations use its selected execution backend. Existing environments keep
their saved backend; after an agent changes backend, migrate its existing
conversations before resuming them. An all-node grant does not replace that
migration. Native execution still requires the node owner's opt-in, trust
in every originating person, and fresh membership and delegation evidence.

Every node supports exclusive reservations. The owner grants “Reserve exclusively” on the agent's node access page, on web or
Android. An authorized run uses `acquire_exclusive`, `exclusive_status`,
`renew_exclusive` and `release_exclusive` through its workspace tools. The same
agent profiles and node capabilities are exposed through public Cairn MCP and
`cairn_installation`; installation agents cannot grant themselves exclusivity.
Reservations block new Cairn execution and freeze other managed workload cgroups,
including descendants, with confirmed automatic resume after release or expiration.
Storage protection retains its own suspension reason. Confirmed exclusive pauses
extend execution time budgets; security leases keep expiring normally. Native
controller recovery fences the old workloads before clearing reservation ownership.

This reserves Cairn work on that node, not external applications, physical GPUs or
the whole host. Frozen processes keep their RAM and GPU allocations. Optional RAM
headroom is checked against real shared cgroup usage and host availability; native
reservations fail when it is unavailable rather than reclaiming peer memory.
Administrator enforcement remains cooperative because root can escape cgroups.

The controller defaults to one slot and supports configurable concurrent executions.
All slots share the configured CPU/RAM ceiling through a systemd workload slice,
and the existing disk budget. Per-conversation limits are ceilings, not reservations.
It uses low CPU/I/O priority and conservative default budgets.
Keep interactive applications running during qualification. Start with a short,
small GPU workload and inspect memory use and desktop responsiveness before larger
jobs. VRAM has no universal hard per-agent quota. Disabling native execution or
removing a trusted person stops affected work after its remaining lease expires.
Turning off admission prevents new placement without automatically canceling work.
An offline Beacon authority check eventually stops native work too.

The managed filesystem contains system binaries/libraries read-only, a private
HOME, project files, output, temporary files and GPU devices. The personal home,
desktop sockets, host Docker daemon and administrator privileges are unavailable.
Conversations use their own lazy [rootless Docker enclave](NATIVE-DOCKER.md) for
builds, containers and Compose. Published ports are private to that conversation's
network; GPU containers and privileged Docker features are unavailable. Images,
build cache and named volumes follow the durable environment's native storage.
Changing nodes or execution backend expires the environment, including its Docker
images, build cache and named volumes. Push images or export data that must survive.
Graphics tests must use headless/offscreen APIs. Cairn bundles the coding engines,
including Codex's `codex-code-mode-host` companion beside its executable, Node.js
and `gh`; other toolchains use this node's installed binaries/libraries or
user-managed tools under the private home. Respect repository version pins.

Skills are the run's frozen bundle, copied afresh for each attempt. Accounts and
MCP access use the usual scoped brokers. Credentials provided to an engine are
available to that engine. Do not assume the checkpoint exclusions detect secrets
written into arbitrary project files.

## Storage and recovery

Expiration retirement uses a durable `retirementId`, shared by all retries for
that detached environment. The controller stores completion receipts in
`state/disk-retirements/<run>/<retirementId>` outside the conversation disk and
checks them under its storage lock before deletion. Receipts must survive disk
recreation and controller restarts: delayed requests become no-ops. A manager
requires the matching receipt acknowledgement before admitting a new environment
of the same run on this node. Permanent conversation deletion carries an explicit
permanent-deletion flag. A manager-owned run namespace
is never erased as native node staging, and its marker is excluded from remote
seeds.

Native environments keep ordinary retained directories on the dedicated XFS or ext4
project-quota pool at `state/native-data/<run>/`. Controller receipts and locks are
on the separate host filesystem at `state/native/<run>/`. Stopping execution fences
its consumers, flushes work and removes managed temporary files; retained workspace,
home, Docker images and volumes stay in place for resume. Expiration removes that
environment's directories and kernel quota limits after confirming all consumers
are gone. See [local disk operations](CONVERSATION-STORAGE-OPERATIONS.md) for
capacity, crash-prefix handling, data-pool migration and intentionally retained metadata.

Root-private data is under `/var/lib/cairn-native`. Transfer staging is in `data/`;
new retained files are in `state/native-data/<run>/data/`, with managed temporary
files in `state/native-data/<run>/tmp/`. The controller socket is
`state/controller.sock`. Ownership and active markers fence writers.
Missing retained data fails explicitly rather than recreating the original seed.

CPU/RAM/process limits and read/write IO rates use per-execution and shared cgroups.
Project quotas count allocated storage, including managed tmp and Docker data, and
bound zero-length files with inode limits. The native controller pauses workloads
when physical work-volume space is exhausted. Administrator limits remain cooperative.

### Capacity and admission

The manager checks both the configured disk budget and the work volume's
available blocks. The controller checks again under the storage lock for
starts, growth and independent copies. A live grant can still be spent after
the sample. For each grant, reserve its unwritten part and add the new
allowance. A resume can reuse verified backing for the same retained generation.
Charge work inside a live grant once. Charge staging and uncovered preparation
separately, including pending manager reservations until the controller accounts
for them. Off-pool staging consumes the shared budget and its own filesystem's
operating reserve. Check inode limits independently.

`unusedGrantedBytes` describes logical quota usage. A project can free and
rewrite data between quota and pool reads. On XFS, overwriting a shared extent
can consume another physical block without increasing the quota. Admission
therefore bounds quota credit by an independent project inventory.

- On XFS with reflink, the controller counts every other project in full,
  including project zero, and reserves space for indexes, existing and future
  inode chunks, and higher migrated inode limits. Only the space
  left attributable to active grants in **both** the used and free space
  observations can reduce their outstanding promises. For example, 266 GB of
  grants with 191 GB of verified backing still need 75 GB. A 32 GiB start
  adds about 34 GB before staging. Shared blocks and metadata can reduce the
  credit below 191 GB.
  For a new start or resume, the controller reports the fixed cost of
  other projects, indexes, quota files, allocated inode chunks and exceptional
  migrated limits. The manager bounds new inode chunks using the sum of all
  live grants on the node and the full incoming grant. The controller repeats
  the calculation under its storage lock. A missing breakdown or a combined
  pre-deletion inventory keeps the pool-wide bound. Growth and independent
  copies also retain that bound. Existing workspace quotas never shrink.
  When no authorized node can start a queued conversation, early expiration
  uses the same verified XFS backing as admission. A logical quota charge
  alone cannot prove that shared blocks are already backed. This requires
  consistent pool readings, every live grant acknowledged and matched, and
  a current positive footprint for any nonempty workspace being resumed. Only
  mandatory staging counts toward this pressure. The manager checks that
  eligible inactive environments cover the peak, retires the oldest one
  and waits for a new observation before deciding again. The preventive
  free-space target uses the same verified XFS calculation, with a minimum
  preparation allowance and no credit for a future workspace.
- A reconciled ext4 inventory partitions the pool into other usage and active
  grants. Each grant counts once against usable capacity. The incoming bytes
  must also fit in the currently free blocks.
- Without a complete inventory, including older reports or a mismatched
  attempt, keep the full grants. A standalone quota reading cannot establish
  physical ownership. The optimistic physical pressure check is only used to
  decide whether reclaiming an inactive environment can help. It never grants
  capacity.

The web and Android apps show the manager's waiting reason. Byte deficits are
reported in decimal GB, rounded up to 0.01 GB. A pending measurement or disk
retirement has no reliable byte deficit yet. Slot and memory waits do not
imply a disk shortage.

Generated runtime configuration, account credentials and frozen skills are bound
from per-attempt staging instead of being copied into persisted blocks. Provider
session files, user tools and workspace/output files stay in the retained
directory. This does not detect secrets deliberately written into arbitrary user
files. Native conversations keep a distinct identity and subordinate ID range on
their node. Changing nodes or backends starts an empty environment; existing
container stores are not converted or transferred.

## Startup and build concurrency

The controller sets defaults for Cargo and Gradle in native provider turns and
background jobs. It divides the node CPU budget by the configured slot count,
rounds down, caps the result at the conversation CPU grant and allows at least
one worker. A 32-CPU node with eight slots gives each build up to four workers
by default, even when a slot is idle. The node records this value when it
creates the environment. Later turns in that environment keep it.
`CARGO_BUILD_JOBS` and `GRADLE_OPTS=-Dorg.gradle.workers.max=N` cover ordinary
Cargo and Gradle wrapper invocations. Explicit `-j` or `--max-workers` options
can override these defaults. Multiple builds in one conversation still share
the same cgroup limits.

On a base cache miss, the controller assigns workspace ownership while the
initial seed is still disposable. The existing seed writeback barrier covers
the assignment. An interruption before publication discards the staged copy.
After a controller crash, recovery fences the workload and directory consumers,
locks the environment and reclaims the unpublished seed before the next
admission counts its replacement. An existing, unfinished directory still
receives the original project archives and extraction allowance even if a
prepared base has since become available. A completed seed stays in place.
Retained files and interrupted ownership transitions still use the replayable
journal with a filesystem sync per 32 changed entries. This avoids charging
each new project the cost of repeatedly flushing a pool shared with busy builds.

When preparation takes longer than one 20-second turn-start poll, look for
`native_preparation_wait` in the controller performance log. Compare its
attempt, phase, elapsed time, seed entries, visited and applied entries, and
completed syncs across polls. For the individual operations and durations see
[bootstrap observations](NATIVE-BOOTSTRAP-OBSERVATION.md). A long
`IdentityReconcile` with applied entries ahead of completed batches can indicate
a filesystem writeback wait. A storage lock log appears when its owner releases
the lock, so the gap between `mount` and `release_base` can include this work.

## Updates and removal

The native supervisor checks the authenticated release manifest at startup
and 15 seconds after each successful check or update. The runtime handles
heartbeats separately. A 409 on heartbeat does not trigger a download.
A validated manifest with changed artifact digests or a new `runtimeId`
starts preparation. When only the ID changes, the supervisor checks the
binary and each extracted tool against the installed manifest and approved
release, then hard-links the executables into a new version directory.
Each version keeps its own `release.json`. The running daemon keeps its
original identity through drain. The supervisor switches versions, starts
the daemon with the new `APP_RUNTIME_ID` and checks health before completing
maintenance.

Older protocol 3 (and earlier) supervisors cannot update automatically to a
protocol 4 manager: `/internal/nodes/native-release` rejects pre-v4 requests
with HTTP 422 (`native_supervisor_incompatible`) before serving artifacts.
Refresh every pre-v4 node's supervisor once using steps 1 and 2 below after the
manager serves the protocol 4 release. Check that the runtime ID matches the
manager and the node becomes ready. Do not edit `release.json` or remove the
node identity.

After a transport failure or HTTP 408, 429 or 5xx, the supervisor retries after
3, 6, 12 and then at most 15 seconds between attempts. Other failures, including
protocol refusal and integrity errors, retain the five-minute delay. A successful
cycle resets the backoff. Manager downtime, transfer time, drain and startup
add to these intervals.

**Existing protocol 4 nodes** keep their installed schedule until you refresh
and reload the supervisor using steps 1 and 2 below, once the manager serves
the updated script. A runtime update alone leaves the supervisor unchanged.
**Managed browser runtime prerequisites**: the supervisor qualifies the
extracted Patchright Chromium binary under `cairn-workload` via
`cairn browser-mcp --check` before activating a release. Native Linux hosts must
provide standard Chromium runtime shared libraries (`libnss3`, `libnspr4`,
`libatk1.0-0`, `libatk-bridge2.0-0`, `libcups2`, `libdrm2`, `libxkbcommon0`,
`libxcomposite1`, `libxdamage1`, `libxfixes3`, `libxrandr2`, `libgbm1`,
`libpango-1.0-0`, `libcairo2`, and `libasound2` or `libasound2t64`). If any
library is missing, enrollment or update fails explicitly during qualification.

The combined tool and managed browser bundles require native host protocol 4. If an authenticated
supervisor omits `nativeHostProtocol` or reports an incompatible protocol,
**Nodes** shows “The native supervisor on this node cannot install this Cairn
release” with recovery instructions. The same warning is available in
`list_nodes` as `updateError`.

1. On the affected host, rerun the native installation command shown by the
   manager. If needed, use **Nodes → Add a machine → Native process** to display
   the command for the same installation and connection route. The installer
   detects the existing identity and refreshes the supervisor without enrolling
   again. If it asks for a code, stop and check the identity and installation.
2. When the node is idle, run `sudo systemctl restart cairn-native-node`.
   Restarting while it is busy interrupts work.
3. Check **Nodes**. The next protocol 4 request clears the supervisor warning.
   The runtime still has to update and pass the normal readiness checks before
   the node can take new work.

For diagnosis, inspect `journalctl -u cairn-native-node`. Protocol 2 sends
`{}` to `/internal/nodes/native-release` and expects both `nativeHostProtocol`
and `executionProtocol` to equal 2. Earlier managers returned a protocol 3
manifest, which these hosts logged as `Native update postponed: ValueError`.
The manager now refuses the release with HTTP 422 and code
`native_supervisor_incompatible`. It logs the node ID and required protocol.
A mismatched runtime gets the same refusal on heartbeat once the manager has
identified the supervisor. Before identification, or after the supervisor is
refreshed, a runtime mismatch alone still returns 409. Old software logs only
`HTTPError` on update and the numeric status on heartbeat. Look for
`Node heartbeat rejected` with status 422. Neither refusal grants work.

The protocol 2 updater only downloads runtime and tool artifacts after validating
the manifest. It has no operation to fetch, verify or replace its own root-owned
`host.py`. Adding a SHA-256 field to a release it rejects cannot change that.
The installer downloads the supervisor from the configured manager, checks
Python syntax and installs it. The SHA-256 checks on runtime artifacts do not
cover that script. Loading the new supervisor therefore requires the manual
restart above.

Revoke the node in Cairn first, then stop/disable `cairn-native-node.service` on its
host. Removing `/opt/cairn-native` and `/var/lib/cairn-native` deletes binaries and
all retained local work; push commits and export files to keep before confirming revocation.
After confirmed consumer shutdown, retire any persistent units installed by
`migrate-pool` before running the Revoke command again. Use the migration
receipt at `/var/lib/cairn-native/native-pool-migration/state.json` to identify the
XFS UUID and, for image targets, the backing file. Inspect the pool unit with
`systemctl cat "$(systemd-escape --path --suffix=mount /var/lib/cairn-native/state/native-data)"`
and confirm that its `What=` references that UUID. For an image target, also
inspect `systemctl cat cairn-native-data-loop.service` and confirm that it
references the recorded image and UUID. Disable and stop the verified mount
unit first, then disable and stop the verified loop service if present. Check
with `findmnt` that the pool was unmounted and with `losetup --associated` and
the recorded image path that no loop still holds it. Remove those verified
unit files, then run `systemctl daemon-reload`. Keep any storage volume or
backing file you need to retain outside the directories slated for removal.
Operator-provisioned mount units are managed by the operator.

After confirmed consumer shutdown, unmount the operator-provisioned native-data
pool before removing its mountpoint. First confirm with `findmnt` that no other
conversation disk is still mounted below
`/var/lib/cairn-native` after a failed stop. If one remains, start
`sudo systemctl start cairn-native-node` so its recovery releases the disks it owns,
then retry. Removal must never walk into a live filesystem. Delete the directories
and `cairn-workload` account before removing the systemd unit and running
`systemctl daemon-reload`. The Revoke dialog shows one command that lists such mounts
and stops before deleting anything, including when mount enumeration fails. It keeps
the unit file until the directories and account are gone, and skips stopping a unit
that no longer exists, so it can be rerun after any failed step. When no Firecracker
node remains on the machine, it also removes the node gateway. The
installer leaves GPU drivers and the personal desktop session untouched.

Claude's broker and CLI use a separate writable transient secure store for
credentials. The full Claude user directory remains retained, including
root-level instructions/settings, arbitrary tool state, projects, sessions and
installed plugins. Cairn-generated account metadata and configuration are bound
from staging; generated Codex configuration and frozen Cairn skills retain read-only
bindings. Other user tools and model caches in the private home remain durable.

## Node privilege mode

Native protected remains the default. Node details on web and Android can switch
to Native administrator, with an informed owner preview and confirmation, then
back to protected without enrollment or loss of conversation files/history.
Administrator is real host access through unrestricted passwordless sudo, for an
already isolated machine/VM. Transitions stop managed executions before restart;
pending or unconfirmed failure blocks new placements. Returning to protected does
not clean/restore the machine, undo changes or establish a new trust boundary.
Root can read local credentials and defeat its own supervisor and cooperative
limits. See [privilege admission, APIs, recovery and limitations](NATIVE-ADMINISTRATOR.md).

VM nodes provide a local image file directly to the VMM's block interface and
use a single flat ext4 filesystem. VM suspension and
live memory reclamation preserve the running VMM; memory snapshots and the paired
filesystem layout are no longer supported.


## Pool de répertoires locaux

Les nouveaux environnements utilisent des répertoires ordinaires dans
`/var/lib/cairn-native/state/native-data/<conversation UUID>/`. Ce pool doit être
un système de fichiers XFS ou ext4 dédié, monté avec `prjquota`, appartenant à root sans
écriture pour les autres comptes. Son périphérique doit différer de celui du
répertoire `state` : les quotas de données ne réservent pas les inodes du système
de fichiers, et un pool plein doit encore pouvoir écrire ses reçus de nettoyage.
Les historiques et artefacts conservés par le manager ne sont pas déplacés dans
ce pool. Les cgroups bornent CPU/RAM/processus et les débits IO, pas les octets
occupés. Le contrôleur vérifie aussi que les quotas sont effectivement actifs.

Systemd limite chaque sens à 64 MiB/s par exécution et 256 MiB/s pour l’ensemble.
Sur un disque entier dédié ou un loop en accès direct, avec une borne stricte
de pages sales et un disque de support non rotatif identifié sans empilement, le
contrôleur peut relever automatiquement les plafonds des sens sollicités
d’une exécution seule. Il essaie d’abord 256 MiB/s et double selon l’usage,
jusqu’à 8 GiB/s. Les limites restent finies dans `io.max`. Il échantillonne
les compteurs bloc, `io.stat` et `memory.stat` toutes les 100 ms environ.
Un lot de 16 MiB ou plus en cours d’écriture peut demander le premier palier
pendant une seconde, même si les compteurs du périphérique tardent à avancer.
Le contrôleur exige un passage observé sous le seuil avant tout nouveau
prêt, y compris après une perte de mesures. Au bout d’une seconde, le signal
seul ne suffit plus à compter une exécution active. Il ne peut jamais relever
la limite collective.

Deux ou trois exécutions qui transfèrent chacune au moins 60 % du débit
de protection dans au moins un sens pendant deux intervalles consécutifs
peuvent se partager les 256 MiB/s de la slice à parts égales. Seuls les sens
soutenus sont relevés.

Quand un service lit et que l’autre écrit, chacun peut atteindre 256 MiB/s
dans son sens. Le contrôleur utilise les débits observés en solo depuis moins
de dix secondes, après deux mesures calmes à parts égales. Il réserve 20 % du
débit le plus faible et partage le reste entre les deux services si cela
améliore leur part. Sans historique, chaque service garde au plus 128 MiB/s
pendant ce partage. La limite collective reste à 256 MiB/s par sens.

Deux exécutions peuvent dépasser ce partage si le contrôleur a vu le pool
et son support transférer en solo au moins 1 600 MiB/s dans chaque sens demandé
pendant deux intervalles consécutifs. La mesure vaut une minute par sens.
Sur une file calme, les services qui utilisent leur part peuvent la doubler
par paliers jusqu’à 1 GiB/s chacun, à répartir entre leurs sens soutenus.
Avec un seul transfert soutenu et un pair qui échange moins de 1 MiB par
sens et par intervalle, le transfert peut atteindre 512 MiB/s. Le pair
conserve ses limites de 64 MiB/s. Un lot tamponné en attente face à ce pair
peut emprunter 192 MiB/s dans la limite collective ordinaire.

Le contrôleur ajuste la slice commune pour couvrir les parts accordées.
Quand le total des parts relevées atteint 512 MiB/s et que la file reste
calme, le contrôleur peut renouveler l’estimation des sens utilisés.
Il exige au moins 80 % d’utilisation par emprunteur dans chaque sens relevé
et la même proportion de transferts terminés sur le pool et son support.
Une copie répartie entre lecture et écriture doit satisfaire les deux critères
dans les deux sens.
Sans preuve récente, y compris au démarrage simultané de deux transferts,
le partage ordinaire s’applique.

Pendant le partage, un contrôle de pression toutes les 4 ms environ permet
de réagir avant la prochaine décision de répartition. Le contrôleur confirme
la pression sur deux mesures consécutives, sauf si la file atteint déjà
quatre requêtes ou que la mesure a pris au moins 25 ms. À 256 MiB/s par service dans
deux sens opposés, le contrôleur réapplique la limite du sens actif pour lisser les rafales.
Une slice systemd propre à chaque exécution maintient la protection du sens
opposé pour le service et tous ses conteneurs. Elle se situe sous la slice
commune et disparaît après arrêt de l’exécution. Le contrôleur vérifie les
limites avant chaque réapplication et renonce au lissage si elles changent.

Une seule lecture de 4 Kio dans les 300 dernières ms suffit à compter
une exécution comme active. Hors du cas rapide à deux, un pair peu actif
rétablit les limites de protection. Il en va de même avec quatre exécutions
actives ou plus, du trafic extérieur important, une file chargée ou la perte
des observations. Une saturation à faible débit suspend les essais pendant 30 s.
Après une alerte du contrôle court à deux, une estimation de moins de 12 s
dans chaque sens relevé permet de retenter le partage ordinaire après une seconde si le contrôle
est arrivé à temps. L’alerte efface les estimations de débit.
Si le disque traite de nombreuses petites requêtes avec une faible latence,
le contrôleur réévalue le débit après 300 ms sans raccourcir une pause en cours.
Ce mécanisme réactif peut occasionner des pointes transitoires de latence.
Sur les autres topologies, les plafonds systemd restent fixes. Aucun réglage
manuel ni test de débit au démarrage n’est nécessaire.

Après une migration ou une mise à jour, la slice commune peut encore porter
les plafonds d’un ancien support, même si systemd affiche uniquement le chemin
du pool. Au démarrage, avant toute admission, Cairn compare les limites de
`io.max` avant et après application du budget. Si la slice est vide et que
systemd ne déclare que le budget du pool, Cairn retire les anciennes paires
de 256 MiB/s sans limite d’IOPS sur le disque qui héberge l’image ou sur
un loop détaché. Il conserve les autres valeurs et les limites des autres
disques. Une limite brute identique à cette paire est indiscernable de
l’ancien budget. Déclarez une telle règle d’administration dans systemd avec
son propre chemin de périphérique. Si la slice est occupée ou si le contrôle
échoue, les limites résiduelles peuvent subsister jusqu’au prochain démarrage
à vide. Une modification du budget en cours d’exécution ne fait aucun nettoyage.

Au démarrage, le contrôleur borne aussi strictement les
pages sales du périphérique du pool à 256 MiB (`max_bytes` puis `strict_limit`
dans `/sys/dev/block/<majeur:mineur>/bdi`, Linux 6.2+). Un `syncfs` du pool attend
en effet les écritures de toutes les conversations, chacune à son débit plafonné.
Avec cette borne, une écriture tamponnée avance à ce débit au lieu
d’accumuler des gigaoctets en mémoire. Le noyau convertit `max_bytes` en part du
seuil global de pages sales ; la valeur relue varie donc avec la mémoire
disponible. Une borne stricte existante plus basse est conservée. Sur une
partition, dont le disque partage cet état avec ses voisines, sur un système de
fichiers sans périphérique bloc ou sans ces réglages, le contrôleur laisse l’état
inchangé, le signale dans son journal et démarre. Le contrôleur garde le volume validé ouvert et
rétablit les réglages initiaux à l’arrêt normal si personne ne les a modifiés.
Après un arrêt brutal, vérifier `strict_limit` et `max_ratio_fine` avant de
réaffecter le périphérique (par exemple `loopN`) à un autre usage.

Pour une nouvelle installation, préparez un volume XFS dédié avec
`mkfs.xfs -m crc=1,reflink=1 -i projid32bit=1` sur une cible vide, puis montez-le
de façon persistante avec `prjquota` avant l’enrôlement. Un pool ext4 existant
reste utilisable avec une copie des bases projet. XFS avec reflink partage les
blocs de chaque base entre les environnements privés.

### Migrer un nœud ext4 vers XFS hors ligne

Sur le pool ext4, mettez à jour le nœud vers une version comprenant la commande
`cairn native-pool-migrate`. Relancez la commande d’installation native fournie
par le manager de cette release pour rafraîchir `/opt/cairn-native/host.py` sans
réenrôler le nœud. Redémarrez le superviseur lorsque le nœud est inactif et
vérifiez qu’il est opérationnel sur ext4 avant de préparer la migration.
Installez `xfsprogs` et `rsync` sur le nœud, et vérifiez votre sauvegarde des
données du pool et du répertoire `/var/lib/cairn-native/state`.

Choisissez une partition ou un volume logique inutilisé sur le nœud. Remplacez
`/dev/mapper/cairn-native-xfs` dans l’exemple par cette cible. Le premier appel
affiche le plan. Le second formate la cible, arrête le service s’il tourne, copie
et vérifie les environnements, puis configure le montage de façon persistante.
Exécutez-le depuis une session d’administration qui survit à l’arrêt du nœud.

```sh
sudo python3 /opt/cairn-native/host.py migrate-pool --device /dev/mapper/cairn-native-xfs --dry-run
sudo python3 /opt/cairn-native/host.py migrate-pool --device /dev/mapper/cairn-native-xfs --stop
```

Si vous utilisez un fichier image, remplacez `--device …` par
`--image /var/lib/cairn-native/native-data.xfs --size 200G`, avec une capacité
adaptée aux données et à l’espace physique libre. L’outil alloue toute la taille
demandée sur le système de fichiers hôte et vérifie que le loop accepte le
direct I/O avant de formater le pool. Il désactive le discard sur ce loop
pour préserver l’allocation du fichier. Pour un pool source déclaré dans `/etc/fstab`, installez
d’abord une unité `.mount` persistante équivalente et vérifiez le montage ext4.
L’image doit être allouée sur toute sa plage avec des blocs privés. L’outil
vérifie cette allocation et l’association de l’inode au loop avant le formatage.
Le fichier et tous ses répertoires parents doivent appartenir à root, sans
lien symbolique ni écriture pour les groupes et autres comptes. Au démarrage,
le service loop vérifie le fichier ouvert contre le reçu de migration avant de
l’attacher et contrôle l’UUID XFS avant de rendre le pool disponible. L’unité de
montage utilise le périphérique loop vérifié via un lien privé dans `/run`.
Intégrez les éventuels drop-ins à cette unité avant d’arrêter le nœud. Le retour
à ext4 rétablit les liens de démarrage présents avant la migration.
La migration réserve au moins 64 Mio, plus 64 Kio par environnement, pour les
reçus de récupération sur les systèmes de fichiers du contrôleur. Un fichier
image sur le même système de fichiers doit laisser cette réserve disponible.
L’outil conserve les restrictions de montage `nosuid`, `nodev`,
`noexec` et `nosymfollow` du pool ext4.
Il refuse les attributs inode qu’il ne sait pas préserver, par exemple
`nodump`, et indique le fichier concerné avant la bascule.

Après interruption, relancez `migrate-pool` avec la même cible pour reprendre.
Si le formatage d’une partition ou d’un volume logique a été interrompu avant
que son UUID XFS puisse être vérifié, lancez `rollback-pool`, vérifiez le volume
voulu et démarrez une nouvelle migration.
Une copie interrompue est recréée sur la cible avant la vérification. Le
contrôleur refuse la bascule tant que l’écriture de la copie et des quotas sur
le disque n’a pas été confirmée.
Le nœud reste arrêté à la fin. `rollback-pool` restaure l’ancien montage et ses
reçus. Le contrôleur attend l’autorisation explicite `activate-pool`, même après
un redémarrage de la machine. Après cette autorisation, la première ouverture
du pool XFS en écriture ferme la possibilité de basculer vers ext4, afin de préserver les
nouvelles écritures. Conservez le pool ext4 et la sauvegarde pendant la
vérification.

```sh
sudo python3 /opt/cairn-native/host.py activate-pool
sudo systemctl start cairn-native-node.service
findmnt --mountpoint /var/lib/cairn-native/state/native-data
```

Le runtime peut être distribué sur ext4 par un superviseur utilisant le
protocole de distribution 2. Avant le formatage et avant l’autorisation
d’activation, l’outil vérifie que `/opt/cairn-native/host.py` correspond à la
version de l’outil exécuté.

### Agrandir une image XFS déjà migrée

Utilisez cette procédure uniquement après activation et fin de migration
(`phase` vaut `complete`). Désactivez les admissions, attendez la fin des
exécutions et des copies, vérifiez la sauvegarde et arrêtez
`cairn-native-node.service` depuis une session d’administration indépendante.
Gardez le service `cairn-native-data-loop.service` actif et XFS monté en
lecture-écriture. L’agrandissement XFS est irréversible.

Dans un shell root, adaptez la **taille finale** et vérifiez le reçu, le
montage et le stockage hôte avant toute écriture. L’exemple vise 700 Gio.
Arrêtez-vous à la première erreur.

```sh
set -eu
root=/var/lib/cairn-native
pool=$root/state/native-data
receipt=$root/native-pool-migration/state.json
image=$(jq -er 'select(.phase == "complete") | .target.image' "$receipt")
uuid=$(jq -er '.uuid' "$receipt")
loop=$(readlink -e "/run/cairn-native-pool-$uuid/device")
test "$(findmnt -rn -M "$pool" -o FSTYPE)" = xfs
test "$(findmnt -rn -M "$pool" -o UUID)" = "$uuid"
test "$(findmnt -rn -M "$pool" -o MAJ:MIN)" = "$(lsblk -dnro MAJ:MIN "$loop")"
test "$(stat -c %i "$image")" = "$(jq -er '.imageLoop.inode' "$receipt")"
test "$(losetup -j "$image" -nO NAME)" = "$loop"
test "$(cat "/sys/class/block/${loop##*/}/queue/discard_max_bytes")" = 0
losetup -lO NAME,BACK-FILE,BACK-INO,BACK-MAJ:MIN,DIO,OFFSET,SIZELIMIT "$loop"
findmnt -M "$pool"
df -B1 "$image" "$root" "$root/state" "$pool"
old=$(stat -c %s "$image")
new=$((700 * 1024 * 1024 * 1024))
test "$new" -gt "$old"
test "$(blockdev --getsize64 "$loop")" = "$old"
```

Vérifiez que le loop unique correspond au fichier du reçu sur le même système
hôte, avec DIO actif, offset et limite à zéro, et que les quotas de projet
sont appliqués. L’hôte doit pouvoir allouer entièrement la différence tout en
gardant la réserve d’exploitation et `receiptReserveBytes` pour le contrôleur.
Ne poursuivez pas si le chemin, le montage ou les droits ont changé.

```sh
fallocate -o "$old" -l "$((new - old))" "$image"
sync "$image"
test "$(stat -c %s "$image")" = "$new"
test "$(stat -c %i "$image")" = "$(jq -er '.imageLoop.inode' "$receipt")"
filefrag -v "$image"
```

Confirmez que toute la plage est allouée avec des blocs privés, sans trou ni
extent partagé. Les nouveaux blocs préalloués peuvent être marqués `unwritten`.
Conservez le fichier et son inode. Ne copiez ni ne tronquez l’image.

```sh
losetup -c "$loop"
test "$(blockdev --getsize64 "$loop")" = "$new"
test "$(cat "/sys/class/block/${loop##*/}/queue/discard_max_bytes")" = 0
xfs_growfs -d "$pool"
xfs_info "$pool"
df -h "$pool"
xfs_quota -x -c 'state -p' "$pool"
```

Vérifiez la capacité et les quotas avant de redémarrer le service du nœud.
Contrôlez ensuite le rapport du manager et la limite disque configurée avant
de rouvrir les admissions. Après interruption, vérifiez les trois tailles
(fichier, loop, XFS) et reprenez à l’étape manquante sans réduire le fichier.

Conservez le reçu et les unités systemd intacts. Dans
`deploy/nodes/native-host.py`, `boot_image_loop` contrôle le chemin enregistré,
l’identité du système hôte et de l’inode dans `imageLoop`, puis l’UUID XFS.
Il rattache l’image entière et rétablit le direct I/O et la désactivation du
discard. La taille `target.size` décrit la migration initiale. La vérification
de taille de `check_migration_image` concerne la préparation de la migration.
Ne relancez pas `migrate-pool` pour agrandir une image.

Une reprise rouvre l’arbre existant. Une source manquante ou inconnue est refusée,
sans recréation silencieuse.

La fin d’un tour clôt ses producteurs et son temporaire géré, mais retient ses
fichiers de travail et données Docker privées. L’expiration selon la politique
configurée, ou la suppression explicite, efface cet environnement. Les reçus
permanents d’idempotence et les inodes de verrou restent nécessaires contre les
retries tardifs ; le compteur de projets ne réutilise pas d’identifiant. Le pool
partagé, les caches bornés et un pilote déjà chargé pour d’autres ressources ne
sont pas des ressources privées d’une conversation et ne sont pas démontés par
son expiration.

La qualification système s’exécute uniquement sur infrastructure jetable. Le
contrôle ciblé `ci.yaml` avec `ci-diagnostic=storage`, `validation-only=true` et
`backend-only=false` donne un retour de développement sur les quotas et images.
Il ne remplace pas les qualifications complètes `node-checks`, `native-runtime`,
VM/Firecracker, ni la validation du head final avant merge.

### Qualification du partage IO

Exécuter le test Rust ignoré
`native::io_sharing::qualification::active_burst_yields_to_a_small_reader_and_survives_reload`
uniquement dans une VM jetable démarrée avec `cairnlab=1`. Utiliser le lanceur
de tests backend pour construire le binaire de test de la bibliothèque.
Préparer dans la VM Bash, GNU dd, un noyau avec `cgroup.kill`, les contrôleurs
`io` et `memory` activés à la racine de cgroup v2 et un pool XFS sur disque
entier ou loop direct monté en
`/pool` avec une borne stricte de pages sales de 256 MiB. Le disque non rotatif
doit pouvoir dépasser 256 MiB/s. Le test exige une hausse effective des deux
plafonds de lecture, leur retour aux valeurs de protection après réapplication
du budget et à l’arrêt du contrôleur, et le repli lors d’une lecture concurrente
de 4 KiB. Vérifier le partage initial de 128 MiB/s par lecteur sur le profil
768 MiB/s. Sur le profil rapide (3 584 MiB/s), ajouter `cairnfast=1` à la ligne
de commande du noyau invité pour exiger aussi une hausse symétrique au-delà
de 256 MiB/s par lecteur et vérifier le plafond collectif correspondant.
La qualification systemd séparée vérifie aussi la reprise après
perte du superviseur et la conservation des réglages de file.
