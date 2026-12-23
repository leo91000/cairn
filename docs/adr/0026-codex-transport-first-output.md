# Codex: keep WebSocket after HTTP comparison

Date: 2026-10-03. Decision: keep the native WebSocket transport and its
warm-up. Abandon the HTTP option from PR #41, without merging or enabling it
in production. A faster first text alone is not enough to choose a transport.

## Measurements taken

Same existing ChatGPT account, Codex 0.160.0, `gpt-6.1-sol/low`, prepared
production guest. First text streamed continuously on stdout, monotonic clock:
neither request send nor receipt of an OTLP batch serves as a proxy.
Modes were alternated to reduce ordering bias.

| Short turns | Trials per mode | WebSocket | HTTP |
| --- | ---: | ---: | ---: |
| Fresh process, no MCP | 4 | 5.72 s | 4.53 s |
| Resident service, real MCP, new thread | 4 | 5.16 s | 4.10 s |
| Same service and resumed thread, real MCP | 4 | 3.89 s | 2.75 s |

Medians of native first text; admission, guest preparation, and DOM rendering
excluded. The HTTP maximum on a resume reached 5.84 s, versus 4.39 s on
WebSocket. These small series demonstrate neither a p99 nor three seconds for
four arrivals. Codex already parallelizes the WebSocket connection and tool
preparation; traces confirm an overlap of 232 to 1,003 ms.

A long task reads 15 tracked scripts from the Leo repository, modifies date
handling in the CI duration probe (since removed), adds and runs Node
regressions, then checks the diff. Each turn executes 20 sequential tool calls.
The tests and an independent check of the result pass in both modes.

| Long turns, one trial per mode in each series | WebSocket | HTTP |
| --- | ---: | ---: |
| Total duration, without probe | 107.87 s | 116.13 s |
| First text, without probe | 4.72 s | 3.35 s |
| Total duration, with payload counters | 125.73 s | 128.68 s |
| Request → first delta after tool, median of 20 requests | 2.65 s | 2.90 s |
| Payload sent after tool, median | 684 bytes | 34,744 bytes |
| Payloads sent over the turn, including warm-up | 45,493 bytes | 760,969 bytes |

The ephemeral probe records WebSocket/permessage-deflate frames and HTTP/zstd
payloads over a persistent TLS/HTTP2 session to the server. It stores only
sizes, timestamps, and numeric counters, with no bodies or headers. Sizes
exclude TLS and headers. Both transports benefit from server-side caching:
about 95% of input tokens after a tool call are recognized as already cached.
WebSocket reuses `previous_response_id` and sends only new items; HTTP resends
the full context despite compression.

These are two successful long turns per mode, not statistical proof of a
regression: edit/test generation varies, and the series with and without the
probe are not interchangeable. Probe tuning runs are excluded, in particular a
queue of six unreleased HTTP/1.1 streams; that stall belonged to the test
harness, not Codex. The comparison was stopped before further repetitions. Raw
data stays outside Git.

## Consequence

HTTP brings the first text forward by about one second on the short series,
but shows no demonstrated gain on the long turn and greatly increases
transmitted volume. That justifies neither a maintained protocol probe nor two
transports. Codex 0.160.0's public protocol does not offer HTTP for the first
request followed by WebSocket within the same turn; its fallback is
WebSocket → HTTP. The next optimizations target publishing large stopped
journals and non-save fsync spikes, in two separate PRs.
