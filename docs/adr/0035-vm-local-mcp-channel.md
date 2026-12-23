# VM-local MCP channel, relayed over vsock

Date: 2026-10-10.

## Finding

The agent runs inside a VM. It received `{PUBLIC_URL}/mcp-workspace` and
`{PUBLIC_URL}/mcp-gateway/{id}`. Without a public URL (ADR-0028), that origin
is private (`http://manager:4310`) or loopback. From inside the VM, it is
unreachable: the VM's DNS does not know the Compose network, its firewall
rejects private ranges and the host's `127/8`, and no relay existed. Agents
lost `cairn_workspace` and MCP connections (#162).

## Decision

Inside a VM, the agent reaches its run's MCP at `http://127.0.0.1:5202`.

- The guest supervisor (root, at boot) listens on that loopback port and relays
  each connection over vsock to host port 5202, just as the authentication
  socket already uses port 5201.
- During an attempt, the controller relays that port to a private Unix socket
  in the run's home, `cairn-mcp.sock`. It knows neither origin nor DNS.
- On the installation, the manager serves that socket during the attempt. It
  exposes only `/mcp-workspace` and `/mcp-gateway/{id}`, and rejects a token
  from another run.
- On a remote node, its connector serves that socket. It forwards each MCP
  request to the manager over its existing authenticated session
  (`/internal/node-workspace/{attempt}/mcp`). The manager checks that the
  attempt belongs to that node and that the token belongs to its run.
- The socket exists only during the attempt. Stopping it closes its MCP
  connections, even with a tool call in flight. A resume binds the same path,
  and a stopped attempt never removes a socket bound after its own.

Tokens remain bound to the run and verified by the manager. The VM firewall is
unchanged, no port is published, and the manager is not exposed outside its
private network.

## Options rejected

- **Opening the firewall and DNS to the manager's origin**: the VM would have
  reached the installation's private network, and a remote node has no route
  to that network.
- **TCP-level relay to `PUBLIC_URL`**: that requires a separate path for
  remote nodes, and makes the controller depend on a resolved origin.
- **Listener in `runner-entry`** (current code even on an older image): it
  exists only during a conversation, is not root, and leaves command-based
  plans without a channel. The product has not been released yet: a fresh
  install has no conversation on an earlier image.

## Consequences

- A conversation whose disk stays on an image predating this change has no
  `127.0.0.1:5202` listener, and therefore no MCP.
- An execution outside a VM (local development without `RUNNER_URL`) keeps
  `PUBLIC_URL`.
- Port `127.0.0.1:5202` is reserved inside the VM.
