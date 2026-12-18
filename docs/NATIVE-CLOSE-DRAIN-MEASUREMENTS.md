# Native close drainage under pool contention

[ADR-0084](adr/0084-native-attempt-access-drain.md) scopes close drainage to
the affected attempt. The controller waits for admitted reads and writes to
settle before closing the retained directory. Unrelated pool ownership does
not delay that first drain. A cancelled request keeps its I/O guard until its
admitted operation finishes.

The native controller tests exercise these boundaries with overlapping
operations. The private mount-namespace and disposable native runtime
qualifications cover filesystem consumers and systemd process ownership.
See [PR validation](agents/pr-validation.md).
