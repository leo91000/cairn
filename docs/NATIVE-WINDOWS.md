# Operating a Windows node

A Windows computer can run agents directly, without WSL, a VM or a container. It
always runs [Native administrator](NATIVE-ADMINISTRATOR.md): an admitted agent has
administrator rights on the whole computer. Use it only with people and agents you
trust with that computer. The reasons are in
[ADR-0108](adr/0108-native-windows-nodes.md). The manager itself stays on Linux.

## Requirements

- Windows 10 version 1809 or later, Windows 11, or Windows Server 2019 or later, on
  x86-64, with an NTFS system drive.
- An elevated 64-bit PowerShell for the installation.
- About 3 GB for a release and its tools, twice that during an update, plus the disk
  budget of the conversations.
- A manager image that contains the Windows release. Images built from this
  repository do; otherwise the download answers that the manager was built without it.

## Installation

1. In **Machines**, add a machine and choose **Windows**.
2. Open PowerShell with **Run as administrator** and run the displayed command.
3. Enter the single-use code when asked. It is never part of the command.
4. Back in **Machines**, enable native execution and choose the trusted people and the
   limits. Then open the machine and choose **Allow administrator access**, which
   shows who and what receives it.

The machine does not run anything before the last step. Without a direct manager
address, the command first installs the node gateway, which Beacon introduces to the
manager, as on [Linux](DEPLOYMENT.md#additional-execution-nodes).

Running the command again repairs an installation and keeps its identity. It
verifies the installed release and downloads damaged files again.

## What is installed

Everything is under `%ProgramData%\Cairn`, which only administrators can open:

| Path | Content |
| --- | --- |
| `service\cairn.exe` | The program of the `CairnNode` service |
| `versions\` | The selected release and the previous one, with their tools |
| `gateway\` | The node gateway, when there is no direct manager address |
| `data\node\identity.json` | The credential of this node |
| `state\` | Conversations: their home, workspaces and output |
| `logs\node.log` | Diagnostics, limited to 10 MiB, and the previous file |

The service runs as `NT SERVICE\CairnNode`, which the installer adds to
Administrators. It also enables long paths for the computer.

Each release brings Codex, Claude Code, OpenCode, Node.js, GitHub CLI and Git for
Windows. Claude Code, OpenCode and background jobs run shell commands in Git Bash. Codex
runs them in PowerShell. Git keeps the line endings and symbolic links of each
repository. Cairn installs no compiler or SDK: agents use those of the computer.

Windows must accept a CPU limit for each conversation. It refuses one while Remote
Desktop Services shares the processor between sessions (Dynamic Fair Share Scheduling),
and conversations then report the refusal instead of starting.

## Updates

The service checks its manager every 15 seconds. A new release is downloaded and
verified, then its programs are started once. Only then does the node drain, switch and
report the update as finished. A release that fails these checks is not selected.

If the machine page says that its supervisor cannot install the release, run the
command from **Machines** again.

## Limits

- There is no protected mode. To stop new conversations, disable native execution.
- Cairn's managed browser, Antigravity, the shared build cache, exclusive reservations and read-only
  workspaces are unavailable.
- CPU, memory and process limits apply to each conversation through a job object. An
  administrator can escape them.
- All conversations share one disk budget, measured periodically. When it is exceeded,
  the running conversations stop and keep their files.
- Agents run in the background session of the service: they cannot show a window or
  use the desktop of a signed-in person.

## Diagnostics and removal

```powershell
Get-Service CairnNode
Get-Content "$env:ProgramData\Cairn\logs\node.log" -Tail 50
Restart-Service CairnNode
```

Revoke the machine in **Machines**, then run the displayed command in an elevated
PowerShell. It stops the service, removes its account from Administrators and deletes
`%ProgramData%\Cairn`, including the files of its conversations. Changes that agents
made elsewhere on the computer remain.
