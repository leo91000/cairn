# Run native nodes on macOS

Date: 2026-12-26.

## Context

Apps for Apple platforms can only be built and tested on a Mac. Cairn's native nodes
relied on Linux: systemd, cgroups, mount namespaces, project quotas and pidfds. macOS has
none of these, and offers no supported way to isolate a process tree with the same
strength.

## Decision

A Mac with Apple silicon can join an installation as a native node, with the same
enrollment, transport, controller and protocol. It is not a host for the installation.

**Administrator mode only.** The node runs in the account that installed it, and so do its
agents. The Mac refuses protected mode and says why, so the owner must accept this access
before any conversation starts. A weaker protected mode would have the same name as on
Linux and promise something else.

**A launchd job for each execution.** launchd puts every job in its own resource
coalition, and all descendants stay in it, whatever their session, group or user. Cairn
records the coalition and the boot before it starts the workload. It then finds and stops
the members, also after a crash of the node.

**An APFS volume at `/data`.** Conversations keep absolute paths, so they must be the same
on every machine. A separate volume also has its own free space figures and can be deleted
at once. APFS has no quotas for directories: Cairn measures each conversation and stops
one that exceeds its budget.

**Release files built on a Mac.** The release workflow builds Cairn and the gateway, and
collects the macOS engines, on a GitHub Mac. Both images include the result, so a manager
always serves the version it runs. A development image without these files refuses Macs
with a clear message.

**The installed Google Chrome.** A copy inside the bundle would lose its signature and its
updates. It runs without a window, because macOS has no private virtual screen.

## Consequences

- Releases wait for the build on the Mac.
- CPU and memory budgets decide admission only.
- CoreSimulator devices and apps started through LaunchServices are outside the coalition.
- Chrome encrypts cookies differently on each system. The encrypted browser profile
  therefore also keeps a copy that Cairn restores after a change of system.
- macOS qualification runs only on request, on a disposable GitHub Mac.

## Alternatives

- **A Linux virtual machine on the Mac** isolates well, but cannot run Xcode.
- **A macOS virtual machine for each conversation** would isolate too, but Apple allows two
  per Mac, and each needs its own copy of Xcode.
- **`sandbox-exec`** is deprecated and does not contain Xcode's own services.
