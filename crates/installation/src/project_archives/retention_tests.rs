use super::*;
use crate::project_archives::{CatalogueEntry, Trim};

const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * MIB;
/// Archives that evicted each other in production under a shared 2 GiB.
const LARGE: u64 = 2_109_337_218;
const SMALL: u64 = 88_175_980;

struct Cache {
    root: tempfile::TempDir,
}

impl Cache {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("project-archives");
        std::fs::create_dir(&directory).unwrap();
        // Tests of the budget itself count from the first free byte.
        std::fs::write(directory.join(FREE_SPACE_TARGET), "0").unwrap();
        Self { root }
    }

    fn data(&self) -> &Path {
        self.root.path()
    }

    /// A sparse archive last used `age` ago.
    fn add(&self, name: &str, bytes: u64, age: Duration) -> PathBuf {
        let path = self.path(name);
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(bytes).unwrap();
        file.set_modified(SystemTime::now() - age).unwrap();
        path
    }

    fn path(&self, name: &str) -> PathBuf {
        self.data()
            .join("project-archives")
            .join(format!("{name}.zip"))
    }

    fn index(&self, key: &str, hash: &str) -> PathBuf {
        let archive = Archive {
            project_id: crate::config::id(),
            revision: "a".repeat(40),
            origin_hash: None,
            key: key.into(),
            hash: hash.into(),
            bytes: 1,
            logical_bytes: 1,
        };
        let path = self
            .data()
            .join("project-archives")
            .join(format!("{key}.json"));
        std::fs::write(&path, serde_json::to_vec(&archive).unwrap()).unwrap();
        path
    }

    async fn inventory(&self) -> Inventory {
        Inventory::read(self.data()).await.unwrap()
    }

    fn names(&self) -> Vec<String> {
        let mut names = std::fs::read_dir(self.data().join("project-archives"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|extension| extension == "zip"))
            .map(|path| path.file_stem().unwrap().to_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        names.sort();
        names
    }

    /// Publish an archive as a start does, on a disk with `usable` bytes free.
    async fn start(&self, name: &str, bytes: u64, usable: u64) -> Result<bool> {
        let path = self.path(name);
        let hit = path.exists();
        if !hit {
            let inventory = self.inventory().await;
            let budget = inventory.budget(Usable::of_node(usable));
            inventory.admit_foreground(&path, bytes, budget).await?;
            std::fs::File::create(&path)
                .unwrap()
                .set_len(bytes)
                .unwrap();
        }
        date(&path, Some(SystemTime::now()));
        Ok(hit)
    }
}

fn superseded(inventory: &Inventory) -> usize {
    let entries = inventory.entries.iter();
    entries.filter(|entry| entry.superseded).count()
}

fn hours(hours: u64) -> Duration {
    Duration::from_secs(hours * 60 * 60)
}

#[test]
fn the_budget_follows_free_space_within_its_bounds() {
    assert_eq!(FLOOR, 9 * GIB / 4);
    for (room, budget) in [
        (0, 0),
        (GIB, GIB / 2),
        (5 * GIB, FLOOR),
        (9 * GIB, FLOOR),
        (40 * GIB, 10 * GIB),
        (4096 * GIB, CEILING),
        (u64::MAX, CEILING),
    ] {
        assert_eq!(Budget::for_room(room, 0), Budget(budget), "{room}");
        // Beyond the floor, only space beyond what must stay free counts.
        let kept = Budget::for_room(room.saturating_add(KEEP_FREE), KEEP_FREE);
        assert_eq!(kept, Budget(budget.max(FLOOR)), "{room}");
    }
}

#[tokio::test]
async fn the_cache_never_costs_an_idle_environment_the_free_space_target() {
    for configured in [0, 200 * GIB] {
        let target = configured.max(KEEP_FREE);
        let cache = Cache::new();
        let directory = cache.data().join("project-archives");
        follow_free_space_target(&directory, configured)
            .await
            .unwrap();
        for (name, bytes) in [("a", LARGE), ("b", SMALL)] {
            cache.start(name, bytes, target - 1).await.unwrap();
        }
        assert_eq!(cache.names(), ["a", "b"]);
        // Two active projects share the floor. A third would exceed it.
        let inventory = cache.inventory().await;
        assert_eq!(inventory.trim(Usable::of_node(0)).await.unwrap(), 0);
        assert!(!inventory.background_fits(GIB, inventory.budget(Usable::of_node(target + GIB))));
        assert!(
            inventory.background_fits(GIB, inventory.budget(Usable::of_node(target + 16 * GIB)))
        );

        // Added while there was room, it goes before the target is reached.
        cache.add("c", GIB, hours(1));
        let inventory = cache.inventory().await;
        assert!(!inventory.needs_trim(Usable::of_node(target + 16 * GIB)));
        assert!(inventory.needs_trim(Usable::of_node(target - 1)));
        assert_eq!(
            inventory.trim(Usable::of_node(target - 1)).await.unwrap(),
            GIB
        );
        assert_eq!(cache.names(), ["a", "b"]);
    }
}

#[tokio::test]
async fn a_disk_without_the_native_pool_keeps_no_free_space_target() {
    // Two projects whose archives exceed the floor together, with far more free.
    for usable in [
        Usable::of_manager(60 * GIB),
        Usable {
            disk: 60 * GIB,
            budget: Some(200 * GIB),
        },
    ] {
        let cache = Cache::new();
        let directory = cache.data().join("project-archives");
        follow_free_space_target(&directory, 0).await.unwrap();
        cache.add("a", LARGE, hours(1));
        let inventory = cache.inventory().await;
        let budget = inventory.budget(usable);
        assert!(inventory.background_fits(300 * MIB, budget));
        let target = cache.path("c");
        let admitted = inventory.admit_foreground(&target, 300 * MIB, budget);
        admitted.await.unwrap();
        cache.add("c", 300 * MIB, Duration::ZERO);
        assert_eq!(cache.names(), ["a", "c"]);
        assert!(!cache.inventory().await.needs_trim(usable));
    }

    // The scarcer of both decides.
    let budget = |disk, budget| async move {
        let cache = Cache::new();
        let directory = cache.data().join("project-archives");
        follow_free_space_target(&directory, 0).await.unwrap();
        let budget = Some(budget);
        cache.inventory().await.budget(Usable { disk, budget })
    };
    assert_eq!(budget(60 * GIB, 104 * GIB).await, Budget(10 * GIB));
    assert_eq!(budget(20 * GIB, 200 * GIB).await, Budget(5 * GIB));
    assert_eq!(budget(GIB, 200 * GIB).await, Budget(GIB / 2));
}

#[tokio::test]
async fn alternating_projects_keep_their_archives_even_on_a_small_disk() {
    for usable in [0, 5 * GIB, 100 * GIB] {
        let cache = Cache::new();
        let mut hits = Vec::new();
        for (name, bytes) in [
            ("a", LARGE),
            ("b", SMALL),
            ("a", LARGE),
            ("b", SMALL),
            ("a", LARGE),
        ] {
            hits.push(cache.start(name, bytes, usable).await.unwrap());
        }
        assert_eq!(hits, [false, false, true, true, true], "{usable}");
    }
}

#[tokio::test]
async fn large_archives_take_turns_without_the_small_ones() {
    let cache = Cache::new();
    cache.add("small", SMALL, hours(50));
    cache.add("oldest", LARGE, hours(40));
    assert!(!cache.start("new", LARGE, 0).await.unwrap());
    assert_eq!(cache.names(), ["new", "small"]);

    // With room for both, the second large project displaces nothing.
    assert!(!cache.start("other", LARGE, 40 * GIB).await.unwrap());
    assert_eq!(cache.names(), ["new", "other", "small"]);
}

#[tokio::test]
async fn a_start_evicts_the_least_recent_archive_and_none_in_vain() {
    let cache = Cache::new();
    cache.add("a-first", 200 * MIB, hours(3));
    cache.add("b-second", GIB, hours(2));
    cache.add("c-third", GIB / 2, hours(1));
    // The two oldest are needed at first, but the first then fits again.
    assert!(!cache.start("d-new", GIB, 0).await.unwrap());
    assert_eq!(cache.names(), ["a-first", "c-third", "d-new"]);

    let inventory = cache.inventory().await;
    let target = cache.path("huge");
    let refused = inventory
        .admit_foreground(&target, 3 * GIB, Budget(0))
        .await;
    assert_eq!(refused.unwrap_err().status, 413);
    assert_eq!(cache.names(), ["a-first", "c-third", "d-new"]);
}

#[tokio::test]
async fn linked_archives_are_neither_evicted_nor_charged_to_a_start() {
    let cache = Cache::new();
    let linked = cache.add("linked", LARGE, hours(100));
    let run = cache.data().join("run.zip");
    std::fs::hard_link(&linked, &run).unwrap();
    assert!(!cache.start("new", LARGE, 0).await.unwrap());
    assert_eq!(cache.names(), ["linked", "new"]);

    let inventory = cache.inventory().await;
    assert_eq!(inventory.evictable_bytes(), LARGE);
    // Background work counts it: the run can end at any time.
    assert!(!inventory.background_fits(LARGE, Budget(5 * GIB)));
    assert_eq!(inventory.reclaim(u64::MAX, &[]).await.unwrap(), LARGE);
    assert_eq!(cache.names(), ["linked"]);

    // Once the run ends, the archive follows the ordinary rules again.
    std::fs::remove_file(run).unwrap();
    assert!(!cache.start("new", LARGE, 0).await.unwrap());
    assert_eq!(cache.names(), ["new"]);
}

#[tokio::test]
async fn background_work_only_replaces_superseded_archives() {
    let cache = Cache::new();
    cache.add("current", GIB, hours(100));
    cache.add("previous", GIB, hours(1));
    cache.index("key", "current");
    let inventory = cache.inventory().await;
    assert!(!inventory.background_fits(3 * GIB / 2, Budget(FLOOR)));
    assert!(
        inventory
            .admit_background(3 * GIB / 2, Budget(FLOOR))
            .await
            .is_err()
    );
    assert_eq!(cache.names(), ["current", "previous"]);

    assert!(inventory.background_fits(GIB, Budget(FLOOR)));
    inventory
        .admit_background(GIB, Budget(FLOOR))
        .await
        .unwrap();
    assert_eq!(cache.names(), ["current"]);
}

#[tokio::test]
async fn a_run_holding_the_previous_revision_does_not_keep_out_the_new_one() {
    let cache = Cache::new();
    let previous = cache.add("previous", LARGE, hours(1));
    std::fs::hard_link(&previous, cache.data().join("run.zip")).unwrap();
    cache.add("other", SMALL, hours(1));
    cache.index("other", "other");
    let inventory = cache.inventory().await;
    assert!(inventory.background_fits(LARGE, Budget(FLOOR)));
    inventory
        .admit_background(LARGE, Budget(FLOOR))
        .await
        .unwrap();
    assert_eq!(cache.names(), ["other", "previous"]);

    // Still current, it would remain once the run ends.
    cache.index("same", "previous");
    let inventory = cache.inventory().await;
    assert!(!inventory.background_fits(LARGE, Budget(FLOOR)));
    let refused = inventory.admit_background(LARGE, Budget(FLOOR)).await;
    assert_eq!(refused.unwrap_err().status, 413);
}

#[tokio::test]
async fn an_unreadable_index_leaves_every_archive_current() {
    let cache = Cache::new();
    cache.add("known", MIB, hours(1));
    cache.add("unknown", MIB, hours(1));
    cache.index("first", "known");
    assert_eq!(superseded(&cache.inventory().await), 1);
    std::fs::create_dir(cache.data().join("project-archives/second.json")).unwrap();
    let inventory = cache.inventory().await;
    assert_eq!(superseded(&inventory), 0);
    assert_eq!(inventory.remove_superseded().await.unwrap(), 0);
}

#[tokio::test]
async fn without_any_index_only_the_manager_knows_archives_as_superseded() {
    let cache = Cache::new();
    cache.add("left", MIB, hours(1));
    assert_eq!(superseded(&cache.inventory().await), 0);
    let manager = Inventory::of_manager(cache.data()).await.unwrap();
    assert_eq!(superseded(&manager), 1);
}

#[tokio::test]
async fn a_new_revision_replaces_the_previous_one_before_another_project() {
    let cache = Cache::new();
    cache.add("a-old", GIB, Duration::ZERO);
    cache.add("b", GIB / 10 * 9, hours(20));
    cache.index("a", "a-old");
    cache.index("b", "b");
    let target = cache.path("a-new");
    let publish = async |project| {
        let inventory = Inventory::of_manager(cache.data()).await.unwrap();
        let inventory = inventory.replacing(project, &target);
        inventory.admit_foreground(&target, GIB, Budget(0)).await
    };
    // The archive of a second project with the same contents is still current.
    let twin = cache.index("twin", "a-old");
    touch_project(cache.data(), "twin");
    publish("a").await.unwrap();
    assert_eq!(cache.names(), ["a-old"]);

    std::fs::remove_file(twin).unwrap();
    cache.add("b", GIB / 10 * 9, hours(20));
    publish("a").await.unwrap();
    assert_eq!(cache.names(), ["b"]);
}

#[tokio::test]
async fn small_archives_are_admitted_by_the_rule_that_announced_them() {
    let budget = Budget(FLOOR);
    let fill = |cache: &Cache| {
        // Beyond the budget once a run has let go, but not enough to trim.
        cache.add("large", LARGE, hours(3));
        cache.add("medium", 150 * MIB, hours(3));
        cache.add("small", 100 * MIB, hours(2));
        cache.add("small-old", SMALL, hours(1));
        for name in ["large", "medium", "small"] {
            cache.index(name, name);
        }
    };
    let cache = Cache::new();
    fill(&cache);
    let inventory = cache.inventory().await;
    assert!(inventory.background_fits(SMALL, budget));
    inventory.admit_background(SMALL, budget).await.unwrap();
    assert_eq!(cache.names(), ["large", "medium", "small"]);

    // Nor does a start take more than the small ones it replaces.
    fill(&cache);
    let inventory = cache.inventory().await;
    let target = cache.path("small-new");
    inventory
        .admit_foreground(&target, SMALL, budget)
        .await
        .unwrap();
    assert_eq!(cache.names(), ["large", "medium", "small"]);
}

#[tokio::test]
async fn trimming_waits_for_a_real_shortage_and_does_not_undo_itself() {
    let cache = Cache::new();
    for (name, age) in [("a", 72), ("b", 48), ("c", 30), ("d", 1)] {
        cache.add(name, 2 * GIB, hours(age));
    }
    let trim = async |usable| {
        let inventory = cache.inventory().await;
        inventory.trim(Usable::of_node(usable)).await.unwrap()
    };
    // 8 GiB cached fill the budget of a disk with 32 GiB of room.
    assert_eq!(trim(24 * GIB).await, 0);
    // The budget is now below that, but not far enough to act.
    assert_eq!(trim(16 * GIB).await, 0);
    assert_eq!(trim(10 * GIB).await, 4 * GIB);
    assert_eq!(cache.names(), ["c", "d"]);

    // What was freed is free space now. Background work does not refill it.
    let inventory = cache.inventory().await;
    let budget = inventory.budget(Usable::of_node(14 * GIB));
    assert!(!inventory.background_fits(2 * GIB, budget));
    assert_eq!(trim(14 * GIB).await, 0);
}

#[tokio::test]
async fn a_push_does_not_cost_a_project_its_place_while_idle_ones_keep_theirs() {
    // 8.5 GiB, cached while more was free. The budget has since dropped to 8 GiB.
    let fill = |cache: &Cache| {
        for (name, age) in [("a-old", 0), ("b", 500), ("c", 700), ("d", 900)] {
            cache.add(name, 2 * GIB, hours(age));
        }
        cache.add("e", GIB / 2, hours(900));
    };
    let usable = 47 * GIB / 2;

    let cache = Cache::new();
    fill(&cache);
    for name in ["b", "c", "d", "e"] {
        cache.index(name, name);
    }
    let index = cache.index("a", "a-old");
    retire(&index).unwrap();
    let manager = async || Inventory::of_manager(cache.data()).await.unwrap();
    let inventory = manager().await.replacing("a", &cache.path("a-new"));
    assert!(inventory.is_replacement());
    let budget = inventory.budget(Usable::of_node(usable));
    assert!(inventory.background_fits(2 * GIB, budget));
    // Below that margin, the cache is due for a trim.
    assert!(!inventory.background_fits(2 * GIB, inventory.budget(Usable::of_node(usable / 2))));
    // Another project does not get the margin.
    let other = manager().await.replacing("f", &cache.path("f"));
    assert!(!other.is_replacement());
    assert!(!other.background_fits(2 * GIB, other.budget(Usable::of_node(usable))));

    inventory.admit_background(2 * GIB, budget).await.unwrap();
    cache.add("a-new", 2 * GIB, Duration::ZERO);
    cache.index("a", "a-new");
    settle(&index);
    manager().await.remove_superseded().await.unwrap();
    let inventory = manager().await;
    let trimmed = inventory.trim(Usable::of_node(usable)).await;
    assert_eq!(trimmed.unwrap(), 0);
    assert_eq!(cache.names(), ["a-new", "b", "c", "d", "e"]);

    // The same on a node, before and after it learns of the new revision.
    let cache = Cache::new();
    fill(&cache);
    let next = offer("a", "a-new").archive;
    let mut offers = ["a-old", "b", "c", "d", "e"].map(|name| offer(&name[..1], name));
    for current in ["a-old", "a-new"] {
        offers[0].archive.hash = current.into();
        let idle = cache.inventory().await.idle();
        let directory = cache.data().join("project-archives");
        Catalog::follow(&directory, &offers, &idle).await.unwrap();
        for inventory in [
            Inventory::for_preload(cache.data(), &next).await.unwrap(),
            Inventory::for_start(cache.data(), &[&next]).await.unwrap(),
        ] {
            assert!(inventory.is_replacement());
        }
    }
    let inventory = Inventory::for_preload(cache.data(), &next).await.unwrap();
    assert!(inventory.background_fits(2 * GIB, inventory.budget(Usable::of_node(usable))));
    let other = offer("f", "f").archive;
    let inventory = Inventory::for_preload(cache.data(), &other).await.unwrap();
    assert!(!inventory.is_replacement());
}

#[test]
fn a_background_build_does_not_shrink_the_cache_for_a_start() {
    let root = tempfile::tempdir().unwrap();
    // More than any disk has, whichever machine runs this.
    let usable = 1 << 60;
    let space = Space {
        free: usable,
        usable,
    };
    let build = BackgroundBuild::begin(root.path(), space);
    assert_eq!(usable_for_start(root.path(), 0).unwrap().disk, usable);
    drop(build);
    assert!(usable_for_start(root.path(), 0).unwrap().disk < usable);
    // The start's own archive is on the disk, but not in the cache yet.
    assert!(usable_for_start(root.path(), usable).unwrap().disk >= usable);
}

#[tokio::test]
async fn active_projects_keep_the_floor_on_a_full_disk() {
    let cache = Cache::new();
    cache.add("active", LARGE, hours(1));
    cache.add("inactive", GIB, hours(48));
    let inventory = cache.inventory().await;
    assert_eq!(inventory.trim(Usable::of_node(0)).await.unwrap(), GIB);
    let inventory = cache.inventory().await;
    assert_eq!(inventory.trim(Usable::of_node(0)).await.unwrap(), 0);
    assert_eq!(cache.names(), ["active"]);

    // A push has just replaced an archive in use. It goes before a current one,
    // which a preload would otherwise fetch again.
    {
        let cache = Cache::new();
        let directory = cache.data().join("project-archives");
        cache.add("x", GIB, hours(30));
        cache.add("y", GIB * 9 / 10, hours(1));
        cache.add("y2", GIB * 9 / 10, Duration::ZERO);
        let idle = cache.inventory().await.idle();
        for y in ["y", "y2"] {
            let offers = [offer("x", "x"), offer("y", y)];
            Catalog::follow(&directory, &offers, &idle).await.unwrap();
        }
        follow_free_space_target(&directory, 0).await.unwrap();
        let inventory = cache.inventory().await;
        assert_eq!(
            inventory.trim(Usable::of_node(37 * GIB)).await.unwrap(),
            GIB * 9 / 10
        );
        assert_eq!(cache.names(), ["x", "y2"]);
    }

    // Beyond the floor even active projects give way, least recent first.
    cache.add("recent", GIB, Duration::ZERO);
    let inventory = cache.inventory().await;
    inventory.trim(Usable::of_node(0)).await.unwrap();
    assert_eq!(cache.names(), ["recent"]);
}

#[tokio::test]
async fn a_waiting_start_takes_back_everything_beyond_the_floor() {
    let cache = Cache::new();
    let state = tempfile::tempdir().unwrap();
    cache.add("old", LARGE, hours(2));
    cache.add("new", LARGE, hours(1));
    let budget = Budget(CEILING);
    assert_eq!(after_pressure(state.path(), budget), budget);
    let freed = crate::project_archives::shrink(cache.data(), state.path());
    assert_eq!(freed.await.unwrap(), LARGE);
    assert_eq!(cache.names(), ["new"]);

    // Downloads leave that space alone for a while, also after a restart.
    assert_eq!(after_pressure(state.path(), budget), Budget(FLOOR));
    let marker = std::fs::File::open(state.path().join(PRESSURE)).unwrap();
    marker
        .set_modified(SystemTime::now() - PRESSURE_PAUSE)
        .unwrap();
    assert_eq!(after_pressure(state.path(), budget), budget);
    // Nor may a marker from a clock that has since been corrected.
    marker.set_modified(SystemTime::now() + hours(500)).unwrap();
    assert_eq!(after_pressure(state.path(), budget), budget);
}

#[tokio::test]
async fn archives_do_not_come_and_go_with_the_space_that_active_work_reserves() {
    let cache = Cache::new();
    let state = tempfile::tempdir().unwrap();
    follow_free_space_target(&cache.data().join("project-archives"), 0)
        .await
        .unwrap();
    for (name, age) in [("a", 3), ("b", 2), ("c", 1)] {
        cache.add(name, 17 * GIB / 10, hours(age));
    }
    let trim = async |usable| {
        loop {
            // Other tests of this process can hold the cache lock.
            match crate::project_archives::trim(cache.data(), state.path(), Usable::of_node(usable))
                .await
            {
                Ok(Trim::Blocked) => tokio::time::sleep(Duration::from_millis(5)).await,
                result => return result.unwrap(),
            }
        }
    };
    assert_eq!(trim(KEEP_FREE + 21 * GIB).await, Trim::Settled);
    // Three starts reserve 24 GiB, which they return when they end.
    assert_eq!(trim(KEEP_FREE - 3 * GIB).await, Trim::Freed);
    assert_eq!(cache.names(), ["c"]);
    let refills = async || {
        let inventory = cache.inventory().await;
        let budget = inventory.budget(Usable::of_node(KEEP_FREE + 24 * GIB));
        assert!(inventory.background_fits(17 * GIB / 10, budget));
        inventory.background_fits(17 * GIB / 10, after_pressure(state.path(), budget))
    };
    assert!(!refills().await);
    let marker = std::fs::File::open(state.path().join(PRESSURE)).unwrap();
    marker
        .set_modified(SystemTime::now() - PRESSURE_PAUSE)
        .unwrap();
    assert!(refills().await);
}

#[tokio::test]
async fn a_push_is_not_prepared_only_to_be_trimmed() {
    let cache = Cache::new();
    let directory = cache.data().join("project-archives");
    follow_free_space_target(&directory, 0).await.unwrap();
    cache.add("a-old", 1000 * MIB, hours(3));
    cache.add("b", 1000 * MIB, hours(1));
    cache.index("b", "b");
    cache.index("a", "a-old");
    let replacing = async |bytes, usable| {
        let inventory = Inventory::of_manager(cache.data()).await.unwrap();
        let inventory = inventory.replacing("a", &cache.path("a-new"));
        assert!(inventory.is_replacement());
        inventory.background_fits(bytes, inventory.budget_for(Usable::of_node(usable), bytes))
    };
    // With less than the target free, trimming starts at the floor.
    for usable in [0, 40 * GIB, KEEP_FREE + GIB] {
        assert!(!replacing(1060 * MIB, usable).await, "{usable}");
        assert!(replacing(1040 * MIB, usable).await, "{usable}");
    }
    assert!(replacing(1060 * MIB, KEEP_FREE + 3 * GIB).await);
    for (bytes, usable) in [(1040 * MIB, 0), (1060 * MIB, KEEP_FREE + GIB)] {
        cache.add("a-new", bytes, Duration::ZERO);
        std::fs::remove_file(cache.path("a-old")).ok();
        assert_eq!(
            cache
                .inventory()
                .await
                .trim(Usable::of_node(usable))
                .await
                .unwrap(),
            0
        );
    }
}

#[tokio::test]
async fn refused_work_only_takes_archives_that_cover_what_it_lacks() {
    let cache = Cache::new();
    let state = tempfile::tempdir().unwrap();
    cache.add("old", GIB, hours(2));
    cache.add("new", GIB, hours(1));
    let reclaim =
        |needed| crate::project_archives::reclaim_covering(cache.data(), state.path(), needed, 0);
    assert_eq!(reclaim(3 * GIB).await.unwrap(), 0);
    assert_eq!(cache.names(), ["new", "old"]);
    assert_eq!(reclaim(MIB).await.unwrap(), GIB);
    assert_eq!(cache.names(), ["new"]);
}

#[tokio::test]
async fn reclaiming_a_large_archive_leaves_the_small_ones_it_makes_unnecessary() {
    let cache = Cache::new();
    cache.add("small", SMALL, hours(3));
    cache.add("large", LARGE, hours(2));
    cache.add("recent", LARGE, hours(1));
    let inventory = cache.inventory().await;
    assert_eq!(inventory.reclaim(GIB, &[]).await.unwrap(), LARGE);
    assert_eq!(cache.names(), ["recent", "small"]);
}

#[tokio::test]
async fn a_part_keeps_the_place_of_a_used_archive_until_nothing_continues_it() {
    let cache = Cache::new();
    let part = |bytes, age| {
        let complete = cache.add("part", bytes, age);
        let path = complete.with_file_name(".tmp.partial-part");
        std::fs::rename(complete, &path).unwrap();
        path
    };

    // On a node short of space, a trim takes an idle archive before the part. A
    // preload of another project takes neither.
    cache.add("old", 3 * GIB / 2, hours(30));
    let path = part(GIB, Duration::ZERO);
    let inventory = cache.inventory().await;
    let short = Usable::of_node(0);
    let preload = inventory.admit_background(GIB, Budget::floor()).await;
    assert_eq!(preload.unwrap_err().status, 413);
    assert_eq!(inventory.trim(short).await.unwrap(), 3 * GIB / 2);
    assert!(path.exists());
    assert_eq!(cache.inventory().await.trim(short).await.unwrap(), 0);

    // It is not a cached archive, but its space can serve other work.
    let inventory = cache.inventory().await;
    assert!(!inventory.idle().contains_key("part"));
    assert_eq!(inventory.remove_replaced(hours(1)).await.unwrap(), 0);
    let reclaimed = crate::project_archives::reclaim_archives(cache.data(), 1, &[]).await;
    assert_eq!(reclaimed.unwrap(), GIB);
    assert!(!path.exists());

    // Nothing came back for it within the hour.
    cache.add("old", GIB, hours(5));
    part(MIB, hours(2));
    let inventory = cache.inventory().await;
    assert_eq!(superseded(&inventory), 1);
    assert!(inventory.holds_replaced(hours(1)));
    assert_eq!(inventory.remove_replaced(hours(1)).await.unwrap(), MIB);
    assert!(!path.exists());
    assert_eq!(cache.names(), ["old"]);

    // A transfer that is still keeping it holds its blocks.
    part(MIB, hours(2));
    std::fs::hard_link(&path, cache.data().join("staged")).unwrap();
    let inventory = cache.inventory().await;
    assert_eq!(inventory.remove_replaced(hours(1)).await.unwrap(), 0);
    assert!(path.exists());
}

fn offer(project: &str, hash: &str) -> CatalogueEntry {
    CatalogueEntry {
        archive: Archive {
            project_id: project.into(),
            revision: "a".repeat(40),
            origin_hash: None,
            key: "b".repeat(64),
            hash: hash.into(),
            bytes: 1,
            logical_bytes: 1,
        },
        last_used_at: None,
    }
}

#[tokio::test]
async fn a_node_gives_up_replaced_archives_first_whichever_process_asks() {
    let cache = Cache::new();
    let directory = cache.data().join("project-archives");
    let follow = async |offers: &[CatalogueEntry]| {
        let idle = cache.inventory().await.idle();
        Catalog::follow(&directory, offers, &idle).await.unwrap();
    };
    // The run that pinned the previous revision used it after the push.
    cache.add("a-old", GIB, Duration::ZERO);
    cache.add("a-new", GIB, hours(1));
    cache.add("b", GIB, hours(5));
    follow(&[offer("a", "a-old"), offer("b", "b")]).await;
    assert_eq!(superseded(&cache.inventory().await), 0);
    follow(&[offer("a", "a-new"), offer("b", "b")]).await;
    // Only the recorded catalogue tells them apart, as in the controller.
    let reclaimed = crate::project_archives::reclaim_archives(cache.data(), 1, &[]).await;
    assert_eq!(reclaimed.unwrap(), GIB);
    assert_eq!(cache.names(), ["a-new", "b"]);

    // A project that left the catalogue keeps its archive for a day. One that the
    // catalogue still offers is current however long it has been idle.
    cache.add("b", GIB, hours(23));
    cache.add("a-new", GIB, hours(100));
    follow(&[offer("a", "a-new")]).await;
    assert_eq!(superseded(&cache.inventory().await), 0);
    cache.add("b", GIB, hours(25));
    follow(&[offer("a", "a-new")]).await;
    let inventory = cache.inventory().await;
    assert_eq!(superseded(&inventory), 1);
    // It makes way for others, but nothing replaced it.
    assert!(!inventory.holds_replaced(Duration::ZERO));
    // Its successor does, even after such an absence.
    follow(&[offer("a", "a-new"), offer("b", "b-new")]).await;
    let inventory = cache.inventory().await;
    assert_eq!(inventory.remove_replaced(hours(1)).await.unwrap(), 0);
    let file = std::fs::read_to_string(directory.join("node-catalog")).unwrap();
    assert!(file.contains(r#""b":{"project":"b""#));
    let removed = inventory.remove_replaced(Duration::ZERO).await;
    assert_eq!(removed.unwrap(), GIB);
    assert_eq!(cache.names(), ["a-new"]);

    // A run prepared before the push stages the old revision again, after its eviction.
    // It takes no other project's place, and gives way to the current one.
    cache.add("b-new", GIB, hours(1));
    follow(&[offer("a", "a-new"), offer("b", "b-new")]).await;
    let (old, new) = (offer("b", "b").archive, offer("b", "b-new").archive);
    let inventory = Inventory::for_start(cache.data(), &[&old]).await.unwrap();
    assert_eq!(superseded(&inventory), 0);
    cache.add("b", GIB, Duration::ZERO);
    let inventory = Inventory::for_preload(cache.data(), &new).await.unwrap();
    let old = inventory.entries.iter().find(|entry| entry.superseded);
    assert_eq!(old.map(|entry| entry.hash.as_str()), Some("b"));
    assert!(inventory.is_replacement());

    // A damaged record proves nothing.
    std::fs::write(directory.join("node-catalog"), b"{").unwrap();
    assert_eq!(superseded(&cache.inventory().await), 0);
}

#[test]
fn earlier_nodes_are_only_offered_what_their_fixed_cache_holds() {
    let mut offers = [("a", LARGE), ("b", SMALL), ("c", 30 * MIB)].map(|(name, bytes)| {
        let mut offer = offer(name, name);
        offer.archive.bytes = bytes;
        offer
    });
    let names = |mut offers: Vec<CatalogueEntry>| {
        crate::project_archives::limit_to_fixed_cache(&mut offers);
        let names = offers.into_iter().map(|offer| offer.archive.hash);
        names.collect::<Vec<_>>()
    };
    // The most recently used come first; "b" would push "a" out.
    assert_eq!(names(offers.to_vec()), ["a", "c"]);
    offers.reverse();
    assert_eq!(names(offers.to_vec()), ["c", "b"]);
}

#[tokio::test]
async fn a_project_keeps_its_place_while_its_new_revision_is_built() {
    let cache = Cache::new();
    let budget = Budget(FLOOR);
    cache.add("a-old", GIB, hours(1));
    let index = cache.index("a", "a-old");
    retire(&index).unwrap();
    let inventory = Inventory::of_manager(cache.data()).await.unwrap();
    assert!(!inventory.background_fits(3 * GIB / 2, budget));
    assert!(
        inventory
            .admit_background(3 * GIB / 2, budget)
            .await
            .is_err()
    );
    assert_eq!(inventory.remove_superseded().await.unwrap(), 0);

    // Its archive was built long before the start that last used it. On a full disk
    // that start still counts.
    cache.add("a-old", LARGE, hours(48));
    touch_project(cache.data(), "a");
    let inventory = Inventory::of_manager(cache.data()).await.unwrap();
    assert_eq!(inventory.trim(Usable::of_node(0)).await.unwrap(), 0);

    // Its own build takes that place.
    let inventory = inventory.replacing("a", &cache.path("a-new"));
    assert!(inventory.background_fits(3 * GIB / 2, budget));

    // An index that nothing replaced for an hour no longer counts.
    let retired = std::fs::File::open(index.with_extension("retired")).unwrap();
    let modified = SystemTime::now() - REBUILD;
    retired.set_modified(modified).unwrap();
    let inventory = Inventory::of_manager(cache.data()).await.unwrap();
    assert!(inventory.background_fits(3 * GIB / 2, budget));
    settle(&index);
    assert!(!index.with_extension("retired").exists());
}

#[test]
fn the_manager_leaves_the_reserve_that_a_node_on_its_disk_keeps() {
    assert_eq!(beyond_reserve(1000 * GIB, 60 * GIB), 10 * GIB);
    assert_eq!(beyond_reserve(100 * GIB, 60 * GIB), 50 * GIB);
    assert_eq!(beyond_reserve(20 * GIB, 6 * GIB), 4 * GIB);
}

#[tokio::test]
async fn the_last_use_of_a_project_survives_eviction_and_new_revisions() {
    let cache = Cache::new();
    let data = cache.data();
    // "used" was built long ago and "warmed" just now, without any start.
    cache.add("used", GIB, hours(500));
    cache.add("warmed", GIB, Duration::ZERO);
    date(&cache.path("warmed"), None);
    cache.index("a", "used");
    cache.index("b", "warmed");
    touch_project(data, "a");
    assert!(!cache.start("new", GIB, 0).await.unwrap());
    assert_eq!(cache.names(), ["new", "used"]);

    std::fs::remove_file(cache.path("used")).unwrap();
    cache.index("a", "next");
    cache.add("next", GIB, hours(500));
    let inventory = cache.inventory().await;
    let next = inventory.entries.iter().find(|entry| entry.hash == "next");
    assert_eq!(next.map(|entry| entry.used), project_last_use(data, "a"));
}

#[tokio::test]
async fn unregistered_projects_are_forgotten_once_unused_and_changed_ones_at_once() {
    let cache = Cache::new();
    let data = cache.data();
    let mut registered = HashMap::new();
    for (key, age) in [("kept", 90), ("running", 1), ("gone", 90), ("moved", 1)] {
        cache.add(key, MIB, hours(90));
        let recorded = std::fs::read(cache.index(key, key)).unwrap();
        let archive: Archive = serde_json::from_slice(&recorded).unwrap();
        match key {
            "kept" => registered.insert(key.to_owned(), archive.project_id),
            // Its base branch changed, and so did its key.
            "moved" => registered.insert("new".to_owned(), archive.project_id),
            _ => None,
        };
        touch_project(data, key);
        let marker = marker(&data.join("project-archives"), key);
        let file = std::fs::File::open(marker).unwrap();
        file.set_modified(SystemTime::now() - hours(age)).unwrap();
    }
    forget_projects(data, &registered).await.unwrap();
    let inventory = cache.inventory().await;
    inventory.remove_superseded().await.unwrap();
    assert_eq!(cache.names(), ["kept", "running"]);
    assert!(project_last_use(data, "gone").is_none());
    assert!(project_last_use(data, "moved").is_none());
}
