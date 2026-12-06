# Local storage qualification

## Qualification

Run the affected native directory, VM image, reservation and ownership suites.
Use the full native-runtime qualification on a disposable systemd host with a
project-quota filesystem. For Firecracker changes, use the direct-image
qualification on a disposable KVM host. Record the exact reference and candidate
commits. [PR validation](agents/pr-validation.md)

Run the file benchmark on both revisions on the same host and filesystem:

```sh
cargo run --locked -p cairn-installation --example local_storage_measurement
```

Compare the direct-file samples. Each writes a deterministic 8 MiB asset and
128 4 KiB text records to a sparse 16 MiB image, then synchronizes the file.
The benchmark reports encoded and allocated bytes, wall time and CPU time for
the asset write, text writes and sync, first read after a cache-drop hint, and
warm read. Record the filesystem, kernel, CPU, build profile and concurrent load.
The cache-drop hint is advisory. These timings describe local file I/O. Report
production network measurements separately.
