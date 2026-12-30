# Production releases on cairn.build

Use this runbook for releases and recovery of the existing Beacon service and
its approved installation image. Preserve the existing installation and Beacon
data during routine upgrades; check the supported schema path below.

- [Production configuration](PRODUCTION-CAIRN-SETUP.md): provisioning and changes
  to the host, Coolify, proxy, DNS/TLS, providers and installation networking.

A documentation or implementation task alone does not authorize a release or
production change. Creating an authorized stable release tag starts the automatic
production pipeline; routine releases do not require another approval click.
Infrastructure changes have their own scope and are not part of a routine release.

<a id="8-manual-release-checklist-required-before-approving-a-tag-deployment"></a>

## Release checklist

1. **Choose the version and exact source.** Use a stable `vMAJOR.MINOR.PATCH` tag
   and a reviewed commit that passed [local validation](agents/pr-validation.md).
   When the candidate changes installation migrations, complete the
   [private upgrade rehearsal](#private-installation-upgrade-rehearsal) before
   pushing the tag.
2. **Create the tag and release notes.** A pushed version tag starts the container
   and Android workflows. `Quality and container` qualifies
   both images and deploys the paired digests from its `image` and `beacon-image`
   jobs. The installation image uses the
   [tool versions](CLI-UPDATES.md) resolved at the start of that run.
   Prepare release notes in English in a draft release if needed. The Android workflow signs the validated APK,
   attaches it and its update manifest, then publishes the release atomically.
   Leave the draft unpublished until that workflow completes.
3. **Follow automatic deployment.** The production job first checks that
   production still serves the engine releases the rollback checks used. After
   that check, the production
   job deploys the validated image pair through Coolify. It does not stop Beacon
   for a database dump or upload recovery artifacts.
4. **Verify the served release.** Check `/health` for the expected tested commit
   and runtime identity, and `/install/release` for the paired immutable
   installation digest. The deployment workflow verifies both, with up to ten
   minutes for readiness. The workflow also waits for the installation's manager
   and runner to adopt the approved image and for execution readiness to return.
   Check authenticated access and conversation behavior when qualifying a changed
   feature. Stop further releases and use the recovery procedure if rollout fails.
5. **Verify Android publication when applicable.** Confirm the release contains
   `cairn-android.apk` and `android-update.json`, the APK version/hash match the
   manifest, and its signature preserves the stable update channel. See
   [Android distribution](../apps/android/README.md).

Main, PR and manual validation workflows do not deploy production. A version tag
is the release/deployment path; production jobs are serialized. The hosted web
application and account service belong to Beacon. Installations keep the agents'
work and update separately through their existing host supervisor.

## Data-preserving upgrades

New installations create schema 55. The manager upgrades schemas 50 through
54 at startup in one transaction. Schema 55 adds personal groups and a nullable
reminder condition, and scans existing events to index plan positions.
Schema 54 adds the tables for code review. Earlier steps add any missing tables
for conversation goals and rule samples. To allow [ACP instances](ACP.md),
upgrades from versions below 53 also copy
and rebuild `agents`, `coding_agent_accounts`, `account_leases`,
`conversation_executions` and `chat_messages`, restoring indexes and triggers.
This applies even to installations that never use ACP.
Allow free space and startup time for table copies, rebuilt indexes and WAL
growth. Rehearse on a copy to estimate the peak space for your installation.
An older manager cannot open schema 55.

The manager refuses other schema versions without changing the database.
To upgrade a database on schemas
39 to 49, start Cairn v0.99.1 on it once, then install the current release. Before
updating, stop the manager and keep a consistent database/WAL backup together
with its installation identity, configuration, data roots and node state.
Restore that backup with the manager of its schema version to roll back.

Update Android to the app from the same release before opening the node
inventory against the updated manager. Earlier apps require a protocol field
that the manager no longer sends in native disk observations.

If native hosts already loaded the combined-tool-bundle supervisor, rerun their
install commands against the restored manager and restart each idle
`cairn-native-node` service. The supervisor must match the release layout
served by the restored manager. Check that the nodes report that manager's
runtime before admitting work.

Beacon has its own Postgres migration ledger. The installation schema upgrade
leaves Beacon data intact. Validate ledger compatibility before promotion.
A historical incompatible ledger requires a separately prepared data-preserving
migration before rollout. See
[Beacon database compatibility](BEACON.md#next-release-recreate-the-beacon-database).

### Private installation upgrade rehearsal

Before tagging a changed installation migration, exercise the candidate against
a recent, consistent copy of the installation database. Synthetic migration tests
remain necessary; historical production shapes also need this private check.

1. Retain an untouched, private source backup. Use SQLite's backup API or a
   coordinated stopped-manager backup that preserves the database and its WAL.
   Copying only a live `manager.db` file is not a consistent backup. Record its
   schema version and checksum. Keep directories owner-only and files private.
2. Make a separate writable rehearsal copy containing `manager.db`. Never pass
   the live installation directory or the untouched source backup to the helper.
   Keep all database copies on the installation host; do not upload them to CI,
   artifacts or a PR.
3. Use the `browser_fixture` binary from the candidate's qualified
   `browser-backend` artifact, or build that example from the exact candidate
   tree. Verify the artifact's run, source tree and digest, record the executable
   checksum, and use a binary compatible with the host's architecture and libc.
   Run only the Store migration entry point, isolated from networking:

   ```sh
   printf '%s\n' '{"operation":"upgradeStoreCopy","args":["/private/rehearsal-copy"]}' \
     | sudo unshare --net -- /private/candidate/browser_fixture
   ```

   This operation writes the supplied copy. It requires an existing `manager.db`
   and opens the Store without configuration loading, Service, Vault or credential
   refresh. It does not start a manager or verify application readiness.
4. Require the source's `versionBefore` and the candidate's
   schema as `versionAfter`,
   `quickCheck: "ok"` and `foreignKeyCheck: "ok"`. Reopen the copy to confirm
   that schema and verify the untouched source checksum. Retain only aggregate
   verdicts and source and artifact identities in public evidence. Keep database
   contents, credentials and private paths out of published logs.
   A failure blocks the tag: preserve the private copies and repair the migration.

This rehearsal does not replace the pre-upgrade backup or the post-deployment
readiness checks. It creates no automatic release archive or restore point.

## Full reinstall

This destructive procedure is reserved for an explicit request to wipe and
reinstall. Ordinary upgrades follow the backup and migration procedure above. Do
not use this to recover from a failed migration while preserving data.

1. Stop the update timers, the manager, the runner and all nodes. Remove the
   installation containers with `docker compose down` before deleting their
   Compose configuration.
2. For an older installation that used S3, empty its external bucket, including
   versions and delete markers, and stop and remove any retained Garage
   container. Delete the entire installation root (`/var/lib/cairn-installation`
   by default), including `installation.json`, the Compose and updater
   configuration, `data`, `home`, `workspaces`, `runner-state` and, if it still
   exists, `garage`. This deletes old Garage objects, old selected images, the
   identity and secrets. Also delete the configuration and all local state on
   each node (disks, journals and caches).
3. Reinstall into empty roots with the images and binaries from the same
   release, following [installation](INSTALLATION.md), then claim the
   installation.
4. Reconnect accounts and plugins, reimport projects and verify a new
   conversation. Old conversations and identities are not recovered.

Wiping Beacon is a separate operation; this procedure does not authorize it.

## Installation updates and temporary offline status

The installation timer polls `/install/release` every five minutes. It downloads
the approved image, acquires a deployment lease, then replaces manager and runner
while preserving their data. An installation can appear **Offline**
during replacement. The manager has a 300-second stop grace period so it can
save checkpoints; the runner has a separate 60-second stop grace period, followed
by startup/readiness checks. These delays are separate from the polling interval.

For an outage during a release, first inspect the update's progress and service
health on the installation host:

```sh
systemctl show cairn-installation-update.service \
  -p ActiveState -p SubState -p ExecMainStatus -p Result
docker ps -a --filter label=com.docker.compose.project=cairn-installation \
  --format '{{.Names}} {{.Status}}'
```

A healthy Beacon alone does not establish that an installation is online. Verify
manager and runner health, cleared maintenance, the account's installation status
and a conversation read. Let an in-flight update finish;
do not race it with another supervisor, container replacement or reinstall.
If progress stalls or the update fails, inspect its stage and pending image
before choosing recovery. Never expose the saved identity, maintenance token or
container environment in diagnostics. See [restart recovery](RESTART-RECOVERY.md)
and [installation recovery](INSTALLATION.md).

<a id="7-backups-and-rollback"></a>
<a id="backups-and-rollback"></a>

## Failed releases

Releases do not create backups. Existing release archives and their off-host
copies have been removed. No data restore point is provided by the release system.

If a rollout fails, stop further releases and inspect the updater state before
intervening. Record the current and previous immutable image pairs. Use a forward fix or an explicitly validated compatible recovery image; automatic update retries retain
the candidate image instead of starting an older binary against current data. Preserve the active installation directory, private
identity and Beacon database while investigating.

## Configuration reference

<a id="4-resend-and-optional-sign-inpush"></a>
<a id="5-create-the-beacon-coolify-service"></a>
<a id="6-install-and-claim-on-the-same-server"></a>
<a id="stun-and-direct-installation-connectivity-101"></a>
<a id="naming-cutover-manual-actions-reserved-for-léo"></a>

The setup details have moved to [production configuration](PRODUCTION-CAIRN-SETUP.md):
[providers](PRODUCTION-CAIRN-SETUP.md#email-oauth-and-push),
[Coolify and proxy trust](PRODUCTION-CAIRN-SETUP.md#coolify-service-and-trusted-proxy),
[installation claim](PRODUCTION-CAIRN-SETUP.md#install-and-claim-on-the-same-server),
and [STUN](PRODUCTION-CAIRN-SETUP.md#stun-and-direct-installation-connectivity).
