# Run native nodes on Windows, as administrator only

Date: 2026-12-26.

This decision extends the native backend of
[NATIVE-NODES.md](../NATIVE-NODES.md) and
[NATIVE-ADMINISTRATOR.md](../NATIVE-ADMINISTRATOR.md) to Windows.

## Context

Some owners want agents to work on a Windows computer: to build Windows software,
or to use tools that only exist there. WSL and Docker both give the agent a Linux
machine, not that computer.

Protected native execution relies on Linux: a mount namespace, cgroups, project
quotas and a systemd unit with reduced capabilities. Windows has job objects, but no
equivalent of the private view of the filesystem that keeps the owner's files and
the node's credentials away from an agent.

## Decision

A Windows computer can join as a native execution node. The manager stays on Linux.

- **Administrator only.** The node reports protected mode as failed, and the manager
  refuses to request it. Execution starts only after the owner reviews and confirms
  Native administrator, exactly as on Linux. Nothing imitates a protection that
  Windows does not provide. A read-only workspace is refused for the same reason.
- **The same protocol.** The node keeps the enrollment, heartbeat, plan and
  controller protocol of Linux nodes. Plans keep Linux paths; the node maps them to
  its own directories, and maps back the paths of delivered files.
- **One platform layer.** `crate::platform` gives the shared code the few system
  primitives it needs. A primitive that Windows cannot honor returns an error. Named
  pipes replace Unix sockets and job objects replace process groups. Closing the job
  ends every process it holds, so a crashed controller leaves no work behind.
- **One service.** `CairnNode` runs a stable copy of `cairn.exe`. It downloads the
  release that the manager serves, checks it, drains the node and switches to it. It runs under the virtual account
  `NT SERVICE\CairnNode`, a member of Administrators: no password exists, and the
  account can be told apart from the owner in audits. LocalSystem would add rights
  that agents do not need.
- **Its own release.** The image contains the Windows binary, cross-compiled from the
  same commit, and a separate tool bundle with the official Windows builds of the
  versions the image pins. Its host protocol has its own number, so a change on one
  system does not force a reinstallation on the other.
- **One disk budget.** Without project quotas, the node measures all its conversations
  together. When they exceed the budget, the running conversations stop.

## Consequences

- An admitted agent controls the computer. Budgets, leases and cancellation remain
  cooperative.
- Exclusive reservations, Cairn's managed browser and Antigravity are unavailable on
  Windows nodes. Placement never selects such a node for an Antigravity agent.
- Disk use can pass its budget between two measurements.
- The manager image grows by the Windows binary and its tool bundle, at most 768 MiB.
- The Rust code must compile for `x86_64-pc-windows-gnu`; the image build proves it.

## Rejected alternatives

- **WSL or Docker on Windows.** Both already work as Linux nodes and cannot use the
  Windows computer itself.
- **A restricted account presented as protected mode.** It would still read most of
  the filesystem and share the desktop's network identity. Showing it as Native
  protected would promise the Linux boundary.
- **Running the manager on Windows.** It needs the same Linux isolation for its own
  work and is not part of this need.
