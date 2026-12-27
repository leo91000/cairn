# Running agents on a Mac

A Mac can be one of the machines of an installation. Its agents build and test with
Xcode and the other tools installed on it. The Mac only executes conversations: the
installation itself still needs a Linux host.

## Before you start

You need:

- a Mac with Apple silicon and macOS 14 or newer;
- an account with `sudo`, which must not be `root`;
- the Xcode Command Line Tools (`xcode-select --install`);
- a startup disk that uses APFS, with enough free space for the conversations;
- Google Chrome in `/Applications`, for agents that use the browser.

**Agents get the full access of your account.** macOS offers no equivalent of the
isolation that Cairn uses on Linux, so a Mac only supports the administrator mode of
[native nodes](NATIVE-ADMINISTRATOR.md). Agents can read your files and use what your
account can use. `sudo` works without a password only if you configured it. Use a
separate account, or a Mac kept for this purpose, and allow only people you trust.

## Add the Mac

1. In Cairn, open **Machines → Add a machine** and choose **macOS**.
2. Run the command that Cairn shows on the Mac, from the account that will run the agents.
3. Enter the single-use code when asked.
4. In Cairn, open the new machine and choose **Allow administrator access**. Until
   then, the machine reports that it cannot run conversations.
5. In its configuration, enable native execution, then choose the trusted people and the
   agents.

If the command asks for a restart, macOS could not create `/data` at once. Restart the
Mac, then run the same command again.

A Mac that sleeps stops answering, and its conversations end when their lease expires. To
keep it awake: `sudo pmset -c sleep 0`.

## What is installed

| Path | Content |
| --- | --- |
| `/opt/cairn-native` | The installer, which only root can change |
| `/opt/cairn-native/releases` | Cairn, the coding engines, Node.js, GitHub CLI and the browser driver |
| `/usr/local/var/cairn` | State of the node |
| `/var/log/cairn-node.log` | Log of the node |
| `/data` | APFS volume named `Cairn`, with the files of the conversations |
| `/opt/cairn-gateway`, `/var/lib/cairn-gateway` | Connection to the installation, without a direct manager address |

The installer adds one line for `/data` to `/etc/synthetic.conf` and one to `/etc/fstab`.
It registers up to three services in `/Library/LaunchDaemons`: `dev.cairn.node`,
`dev.cairn.volume` and `dev.cairn.node-gateway`. The node runs in your account. Only the
volume and the gateway services run as root.

If FileVault is on, the volume is encrypted too. Its password is in the System keychain,
because the node must start before anyone signs in.

## Differences from Linux

- **Each execution is a launchd job.** Cairn stops every process of that job, including
  those started with `sudo` or detached from their session. Apps opened with `open` and
  simulator devices belong to macOS services instead: they continue after the execution.
- **The disk budget is checked, not enforced.** Cairn measures each conversation and stops
  one that exceeds its budget. A fast write can exceed it for a short time.
- **CPU and memory budgets only decide how many conversations start.** macOS does not
  limit a running one.
- **A background job that hides its processes** by leaving its session twice can continue
  until the execution environment closes.
- **Agents with a read-only workspace never run on a Mac**, which cannot protect it.
- **Cairn does not manage Docker.** Agents can use a Docker installed on the Mac.
- **The browser has no window.** Agents use the installed Chrome with a separate profile.
  Some sites refuse such a browser.
- While the browser is open, its decrypted profile is on disk, in the temporary directory
  of the execution. Turn on FileVault to protect it.

## Update

The node updates itself when the installation does, once its conversations have ended.
Run the installation command again to update the supervisor or the gateway. This does not
stop work in progress. Use the account that installed the node. Then load the new supervisor when the machine is idle:

```sh
sudo /usr/bin/python3 -I /opt/cairn-native/macos-host.py restart
```

## Remove

Revoke the machine in Cairn, then run on the Mac:

```sh
sudo /usr/bin/python3 -I /opt/cairn-native/macos-host.py uninstall --delete-data
```

This erases the volume and its conversations. Without `--delete-data`, only the node
stops. The `/data` entry in `/etc/synthetic.conf` stays: it is an empty directory.

## Troubleshooting

```sh
sudo launchctl print system/dev.cairn.node
tail -50 /var/log/cairn-node.log
sudo tail -50 /var/log/cairn-node-gateway.log
```

- **“has no release for Macs”**: the installation is older than this feature, or its image
  was built without the macOS files. Update it.
- **“macOS nodes run conversations only in Native administrator mode”**: do step 4 above.

## Build and qualify

`.github/workflows/macos-release.yaml` builds the macOS files of a release on a Mac, and
the images include them ([ADR-0111](adr/0111-native-nodes-on-macos.md)). To qualify a
branch on a disposable GitHub Mac, start this manual run:

```sh
gh workflow run ci.yaml --ref <branch> -f ci-diagnostic=macos
```

It installs a node with a synthetic manager, runs, stops and crashes executions, updates
and removes the node, then builds the release files and starts every engine.
