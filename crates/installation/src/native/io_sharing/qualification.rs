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

    let mut file = tempfile::NamedTempFile::new_in("/pool").unwrap();
    file.write_all(&vec![1; 32 * MIB as usize]).unwrap();
    file.as_file().sync_all().unwrap();
    let governor = start(&mount, slice.to_owned(), ratio).unwrap();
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
    wait_for(Duration::from_millis(500), defaults);
    wait_for(Duration::from_secs(5), boosted);
    fixture.loads.push(load(&peer));
    let shared = [SLICE / 2, ATTEMPT];
    wait_for(Duration::from_secs(5), || {
        limits(&reader) == shared && limits(&peer) == shared && limits(slice) == [SLICE; 2]
    });
    drop(governor);
    assert_eq!(limits(&peer), [ATTEMPT; 2]);
    assert!(defaults());
    drop(fixture);
    assert!(!slice.exists());
}
