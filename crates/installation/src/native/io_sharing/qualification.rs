//! Real cgroup v2 qualification for a disposable VM with a fast dedicated disk or direct loop.
use super::*;
use std::process::Command;

fn wait_for(timeout: Duration, condition: impl Fn() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(start.elapsed() < timeout, "IO limits did not converge");
        thread::sleep(Duration::from_millis(10));
    }
}

struct Fixture<'a> {
    slice: &'a Path,
    loads: Vec<std::process::Child>,
}

impl Drop for Fixture<'_> {
    fn drop(&mut self) {
        let _ = fs::write(self.slice.join("cgroup.kill"), "1");
        for load in &mut self.loads {
            let _ = load.kill();
            let _ = load.wait();
        }
        for _ in 0..100 {
            if let Ok(entries) = self.slice.read_dir() {
                for entry in entries.flatten() {
                    if entry.path().is_dir() {
                        if let Ok(children) = entry.path().read_dir() {
                            for child in children.flatten().filter(|c| c.path().is_dir()) {
                                let _ = fs::remove_dir(child.path());
                            }
                        }
                        let _ = fs::remove_dir(entry.path());
                    }
                }
            }
            if fs::remove_dir(self.slice).is_ok() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}

#[test]
#[ignore = "requires a disposable cairnlab VM with a dedicated disk or direct loop mounted at /pool"]
fn active_burst_yields_to_a_small_reader_and_survives_reload() {
    assert!(
        fs::read_to_string("/proc/cmdline")
            .unwrap()
            .split_whitespace()
            .any(|arg| arg == "cairnlab=1")
    );
    let fast = fs::read_to_string("/proc/cmdline")
        .unwrap()
        .split_whitespace()
        .any(|arg| arg == "cairnfast=1");
    let mount = fs::File::open("/pool").unwrap();
    let dev = mount.metadata().unwrap().dev();
    let id = device(dev);
    let share = format!("/sys/dev/block/{id}/bdi/max_ratio_fine");
    let ratio = fs::read_to_string(share).unwrap().trim().parse().unwrap();
    let slice = Path::new("/sys/fs/cgroup/cairn-io-qualification");
    fs::create_dir(slice).unwrap();
    let mut fixture = Fixture {
        slice,
        loads: Vec::new(),
    };
    fs::write(slice.join("cgroup.subtree_control"), "+io +memory").unwrap();
    let service = |digit| {
        let attempt = format!("aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaa{digit}");
        let group = slice.join(format!(
            "cairn-io-qualification-{}.slice",
            attempt.replace('-', "")
        ));
        fs::create_dir(&group).unwrap();
        fs::write(group.join("cgroup.subtree_control"), "+io +memory").unwrap();
        let path = group.join(format!("cairn-native-{attempt}.service"));
        fs::create_dir(&path).unwrap();
        set(&path, &id, [0; 2], [ATTEMPT; 2]).unwrap();
        path
    };
    let reader = service('a');
    let peer = service('b');
    set(slice, &id, [0; 2], [SLICE; 2]).unwrap();
    let limits = |group: &Path| {
        counters(&group.join("io.max"), &id, BANDWIDTH)
            .unwrap()
            .unwrap()
    };
    let defaults = || limits(slice) == [SLICE; 2] && limits(&reader) == [ATTEMPT; 2];
    let boosted = || limits(slice)[0] > SLICE && limits(&reader)[0] > SLICE;
    assert!(defaults());

    // Check both independent guards with the real kernel parser. Reapplying
    // the reader limit must never lift the writer limit on its ancestor.
    let mut mixed = Governor {
        pool: Pool::open(&mount, ratio).unwrap(),
        slice: slice.to_owned(),
        parent: [SLICE; 2],
        loans: Loans::new(),
        guards: Loans::new(),
    };
    mixed
        .apply(Loans::from([
            (reader.clone(), [SLICE, ATTEMPT]),
            (peer.clone(), [ATTEMPT, SLICE]),
        ]))
        .unwrap();
    let reader_slice = reader.parent().unwrap();
    let writer_slice = peer.parent().unwrap();
    mixed.pace().unwrap();
    assert_eq!(limits(reader_slice), [u64::MAX, ATTEMPT]);
    assert_eq!(limits(writer_slice), [ATTEMPT, u64::MAX]);
    assert_eq!(limits(slice), [SLICE; 2]);
    set(
        writer_slice,
        &id,
        limits(writer_slice),
        [ATTEMPT / 2, u64::MAX],
    )
    .unwrap();
    assert!(mixed.pace().is_err());
    drop(mixed);
    assert!(defaults());
    assert_eq!(limits(writer_slice), [ATTEMPT / 2, u64::MAX]);
    set(writer_slice, &id, limits(writer_slice), [u64::MAX; 2]).unwrap();
    assert_eq!(
        counters(&reader_slice.join("io.max"), &id, BANDWIDTH)
            .unwrap()
            .unwrap_or([u64::MAX; 2]),
        [u64::MAX; 2]
    );

    let mut file = tempfile::NamedTempFile::new_in("/pool").unwrap();
    file.write_all(&vec![1; 32 * MIB as usize]).unwrap();
    file.as_file().sync_all().unwrap();
    let settings = tempfile::NamedTempFile::new().unwrap();
    fs::write(settings.path(), "{}").unwrap();
    let governor =
        start_with_settings(&mount, slice.to_owned(), ratio, settings.path().into()).unwrap();
    let load = |group: &Path| {
        Command::new("/bin/bash")
            .args([
                "-ec",
                r#"echo $$ > "$1/cgroup.procs"
            for i in {1..1024}; do dd if="$2" iflag=direct bs=1M of=/dev/null status=none; done"#,
                "reader",
            ])
            .arg(group)
            .arg(file.path())
            .spawn()
            .unwrap()
    };
    fixture.loads.push(load(&reader));
    wait_for(Duration::from_secs(5), boosted);

    // Reassert the systemd budget while the service is still consuming it.
    set(slice, &id, limits(slice), [SLICE; 2]).unwrap();
    wait_for(Duration::from_millis(500), defaults);
    wait_for(Duration::from_secs(5), boosted);

    if fast {
        wait_for(Duration::from_secs(5), || limits(&reader)[0] >= 4096 * MIB);
        thread::sleep(Duration::from_millis(300));
    }
    let read = Command::new("/bin/bash")
        .args([
            "-ec",
            r#"echo $$ > "$1/cgroup.procs"
            exec dd if="$2" iflag=direct bs=4096 count=1 of=/dev/null status=none"#,
            "peer",
        ])
        .arg(&peer)
        .arg(file.path())
        .status()
        .unwrap();
    assert!(read.success());
    wait_for(Duration::from_millis(500), || {
        limits(&reader)[0] <= 512 * MIB
            && limits(slice)[0] <= 576 * MIB
            && limits(&peer) == [ATTEMPT; 2]
    });
    if !fast {
        wait_for(Duration::from_millis(500), defaults);
    }
    wait_for(Duration::from_secs(5), boosted);
    fixture.loads.push(load(&peer));
    let shared = [SLICE / 2, ATTEMPT];
    wait_for(Duration::from_secs(5), || {
        limits(&reader) == shared && limits(&peer) == shared && limits(slice) == [SLICE; 2]
    });
    if fast {
        wait_for(Duration::from_secs(5), || {
            let a = limits(&reader);
            let b = limits(&peer);
            a == b
                && a[0] > SLICE
                && a[0] <= 1024 * MIB
                && a[1] == ATTEMPT
                && limits(slice) == [2 * a[0], SLICE]
        });
        let third = service('c');
        let fourth = service('d');
        fixture.loads.push(load(&third));
        fixture.loads.push(load(&fourth));
        let readers = [&reader, &peer, &third, &fourth];
        let group_loan = || {
            let first = limits(&reader);
            first[0] > ATTEMPT
                && first[0] <= SLICE
                && first[1] == ATTEMPT
                && readers.iter().all(|path| limits(path) == first)
                && limits(slice) == [4 * first[0], SLICE]
        };
        wait_for(Duration::from_secs(10), group_loan);
        eprintln!("Four readers, per-service bytes/s {:?}", limits(&reader));
        set(slice, &id, limits(slice), [SLICE; 2]).unwrap();
        wait_for(Duration::from_millis(500), || {
            defaults() && readers.iter().all(|path| limits(path) == [ATTEMPT; 2])
        });
        wait_for(Duration::from_secs(10), group_loan);
        // Keep all four readers active while a direct writer joins the
        // first service. Observe a loan spanning real write progress.
        let output = tempfile::NamedTempFile::new_in("/pool").unwrap();
        fixture.loads.push(
            Command::new("/bin/bash")
                .args([
                    "-ec",
                    r#"echo $$ > "$1/cgroup.procs"
                for i in {1..512}; do
                    dd if=/dev/zero of="$2" oflag=direct bs=1M count=1 conv=notrunc status=none
                    sleep 0.035
                done"#,
                    "writer",
                ])
                .arg(&reader)
                .arg(output.path())
                .spawn()
                .unwrap(),
        );
        let written = || {
            counters(&reader.join("io.stat"), &id, ["rbytes", "wbytes"])
                .unwrap()
                .unwrap()[1]
        };
        let before = written();
        wait_for(Duration::from_secs(10), || written() >= before + 4 * MIB);
        wait_for(Duration::from_secs(10), || {
            if !group_loan() {
                return false;
            }
            let start = written();
            thread::sleep(SAMPLE);
            group_loan() && written() >= start + MIB
        });
        eprintln!("Mixed traffic, per-service bytes/s {:?}", limits(&reader));
        fs::write(settings.path(), r#"{"groupMaxMibS":256}"#).unwrap();
        thread::sleep(Duration::from_secs(3));
        for _ in 0..5 {
            assert!(defaults() && readers.iter().all(|path| limits(path) == [ATTEMPT; 2]));
            thread::sleep(SAMPLE);
        }
        fs::write(settings.path(), "{}").unwrap();
        wait_for(Duration::from_secs(10), group_loan);
        eprintln!("Group loans resumed after settings reload");
    }
    drop(governor);
    assert_eq!(limits(&peer), [ATTEMPT; 2]);
    assert!(defaults());
    drop(fixture);
    assert!(!slice.exists());
}
