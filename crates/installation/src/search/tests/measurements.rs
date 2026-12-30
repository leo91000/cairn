//! Compare the same search and write workload with and without the plan
//! position index. Cold reads reopen SQLite, retaining the OS page cache.
use super::*;
use std::time::Instant;

fn cpu_ms() -> f64 {
    let mut time = std::mem::MaybeUninit::<libc::timespec>::uninit();
    // SAFETY: clock_gettime initializes the supplied timespec on success.
    assert_eq!(
        unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, time.as_mut_ptr()) },
        0
    );
    // SAFETY: clock_gettime succeeded.
    let time = unsafe { time.assume_init() };
    time.tv_sec as f64 * 1000.0 + time.tv_nsec as f64 / 1e6
}

fn summary(mut samples: Vec<f64>, cpu: f64) -> serde_json::Value {
    samples.sort_by(f64::total_cmp);
    json!({
        "samples": samples.len(),
        "p50ms": samples[samples.len() / 2],
        "p95ms": samples[samples.len() * 95 / 100],
        "cpuMsPerSample": cpu / samples.len() as f64,
    })
}

async fn measure(index: bool) -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Store::open(directory.path())?;
    if !index {
        store
            .write(|db| {
                db.0.execute_batch("DROP INDEX events_search_plans;")?;
                Ok(())
            })
            .await?;
    }
    let mut writes = Vec::new();
    let cpu = cpu_ms();
    for i in 0..16 {
        let start = Instant::now();
        store
            .transaction(move |db| {
                let chat = format!("10000000-0000-4000-8000-{i:012}");
                db.save_conversation_boundary(&json!({
                    "id": chat, "createdAt": i, "title": "Conversation",
                }))?;
                let proposal = json!({
                    "item": { "id": "plan", "type": "proposed_plan", "text": "Migration target" }
                });
                let activity = json!({
                    "item": { "type": "command_execution", "aggregated_output": "x".repeat(8192) }
                });
                db.event(&chat, &EventKind::ItemCompleted, "", Some(&proposal))?;

                for turn in 0..32 {
                    db.event(&chat, &EventKind::ChatUser, "Explain the migration", None)?;
                    db.event(&chat, &EventKind::ItemCompleted, "", Some(&activity))?;
                    reply(
                        db,
                        &chat,
                        &format!("item-{turn}"),
                        &"**Visible text.** ".repeat(24),
                    )?;
                }
                Ok(())
            })
            .await?;
        writes.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    let writes = summary(writes, cpu_ms() - cpu);
    store
        .write(|db| {
            db.0.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
            Ok(())
        })
        .await?;
    drop(store);
    let bytes = directory.path().join("manager.db").metadata()?.len();
    let mut reads = Vec::new();
    let mut encoded = 0;
    for cold in [true, false] {
        let warm = (!cold).then(|| Store::open(directory.path())).transpose()?;
        let mut elapsed = Vec::new();
        let mut cpu = 0.0;
        for _ in 0..if cold { 8 } else { 24 } {
            let store = match &warm {
                Some(store) => store.clone(),
                None => Store::open(directory.path())?,
            };
            let started = cpu_ms();
            let start = Instant::now();
            let page = store
                .read_snapshot(|db| search(db, input("\"migration target\""), None))
                .await?;
            elapsed.push(start.elapsed().as_secs_f64() * 1000.0);
            cpu += cpu_ms() - started;
            assert_eq!(page.hits.len(), 16);
            encoded = serde_json::to_vec(&page)?.len();
        }
        reads.push(summary(elapsed, cpu));
    }
    println!(
        "{}",
        json!({
            "planIndex": index,
            "databaseBytes": bytes,
            "encodedResponseBytes": encoded,
            "write": writes,
            "cold": reads[0],
            "warm": reads[1],
        })
    );
    Ok(())
}

#[tokio::test]
#[ignore = "explicit local conversation search measurement"]
async fn search_measurements() -> Result<()> {
    for index in [false, true] {
        measure(index).await?;
    }
    Ok(())
}
