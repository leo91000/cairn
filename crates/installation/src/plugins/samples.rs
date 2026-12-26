//! The latest events of each plugin instance, kept so a rule can be tried before it is
//! enabled. No rule needs to listen to them, and nothing ever acts on them: the rule
//! engine reads its own queue (`hooks.rs`).
//!
//! A busy service emits many events a second, so they first gather in memory. The
//! plugin maintenance pass writes them with its own transaction.
use crate::{config::now, error::Result, store::Db};
use rusqlite::params;
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard, PoisonError},
};

pub(crate) const SCHEMA: &str = "
CREATE TABLE plugin_hook_samples(
 instance_id TEXT NOT NULL REFERENCES plugin_instances(id) ON DELETE CASCADE,
 revision TEXT NOT NULL,
 external_id TEXT NOT NULL CHECK(length(external_id) BETWEEN 1 AND 200),
 name TEXT NOT NULL,
 payload TEXT NOT NULL CHECK(json_valid(payload) AND json_type(payload)='object' AND length(CAST(payload AS BLOB))<=65536),
 received_at INTEGER NOT NULL CHECK(received_at BETWEEN 0 AND 9007199254740991),
 PRIMARY KEY(instance_id,external_id)
) WITHOUT ROWID;
";

/// Events kept per instance. The hook with the most of them gives up its oldest one, so
/// frequent messages do not push out a rare event.
pub(crate) const KEPT: usize = 20;
pub(crate) const RETENTION_MS: i64 = 7 * 86_400_000;
const MAX_BYTES: usize = 65_536;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Sample {
    /// The settings and account its instance had: another account's events are not kept.
    pub(crate) revision: String,
    pub(crate) external_id: String,
    pub(crate) name: String,
    pub(crate) payload: Value,
    pub(crate) received_at: i64,
}

/// Events not written yet, by instance.
#[derive(Default)]
pub(crate) struct Samples(Mutex<HashMap<String, Vec<Sample>>>);

impl Samples {
    fn waiting(&self) -> MutexGuard<'_, HashMap<String, Vec<Sample>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Notes an event whose payload its hook's schema accepts.
    pub(crate) fn note(
        &self,
        instance: &str,
        revision: &str,
        external: &str,
        name: &str,
        payload: &Value,
    ) {
        if serde_json::to_vec(payload).map_or(true, |bytes| bytes.len() > MAX_BYTES) {
            return;
        }

        let mut waiting = self.waiting();
        let samples = waiting.entry(instance.to_owned()).or_default();
        if samples.iter().any(|sample| sample.external_id == external) {
            return;
        }

        samples.push(Sample {
            revision: revision.to_owned(),
            external_id: external.to_owned(),
            name: name.to_owned(),
            payload: payload.clone(),
            received_at: now(),
        });
        if samples.len() > KEPT {
            let excess = excess(samples);
            samples.remove(excess);
        }
    }

    pub(crate) fn take(&self) -> HashMap<String, Vec<Sample>> {
        std::mem::take(&mut *self.waiting())
    }
}

/// The oldest event of the hook with the most events. They are in order of arrival.
fn excess(samples: &[Sample]) -> usize {
    let count = |name: &str| samples.iter().filter(|sample| sample.name == name).count();
    let most = samples.iter().map(|sample| count(&sample.name)).max();
    samples
        .iter()
        .position(|sample| Some(count(&sample.name)) == most)
        .unwrap_or_default()
}

impl Db<'_> {
    pub(crate) fn save_hook_samples(
        &self,
        noted: &HashMap<String, Vec<Sample>>,
        at: i64,
    ) -> Result<()> {
        self.0
            .prepare_cached(
                "DELETE FROM plugin_hook_samples WHERE received_at<=?1 OR NOT EXISTS(\
                 SELECT 1 FROM plugin_instances i WHERE i.id=instance_id \
                 AND i.revision=plugin_hook_samples.revision)",
            )?
            .execute([at - RETENTION_MS])?;
        for (instance, samples) in noted {
            for sample in samples {
                self.0
                    .prepare_cached(
                        "INSERT OR IGNORE INTO plugin_hook_samples \
                         SELECT id,revision,?2,?3,?4,?5 FROM plugin_instances \
                         WHERE id=?1 AND revision=?6",
                    )?
                    .execute(params![
                        instance,
                        sample.external_id,
                        sample.name,
                        sample.payload.to_string(),
                        sample.received_at,
                        sample.revision,
                    ])?;
            }

            let kept: i64 = self.0.query_row(
                "SELECT count(*) FROM plugin_hook_samples WHERE instance_id=?1",
                [instance],
                |row| row.get(0),
            )?;
            for _ in KEPT as i64..kept {
                self.0
                    .prepare_cached(
                        "DELETE FROM plugin_hook_samples WHERE instance_id=?1 AND external_id=(\
                         SELECT external_id FROM plugin_hook_samples WHERE instance_id=?1 AND name=(\
                         SELECT name FROM plugin_hook_samples WHERE instance_id=?1 GROUP BY name \
                         ORDER BY count(*) DESC,min(received_at) LIMIT 1) \
                         ORDER BY received_at,external_id LIMIT 1)",
                    )?
                    .execute([instance])?;
            }
        }
        Ok(())
    }

    /// The kept events of one hook, newest first.
    pub(crate) fn hook_samples(&self, instance: &str, name: &str, at: i64) -> Result<Vec<Sample>> {
        let mut statement = self.0.prepare_cached(
            "SELECT external_id,name,payload,received_at,revision FROM plugin_hook_samples s \
             WHERE instance_id=?1 AND name=?2 AND received_at>?3 \
             AND revision=(SELECT revision FROM plugin_instances WHERE id=s.instance_id) \
             ORDER BY received_at DESC,external_id",
        )?;
        let rows = statement.query_map(params![instance, name, at - RETENTION_MS], |row| {
            Ok(Sample {
                external_id: row.get(0)?,
                name: row.get(1)?,
                payload: crate::store::columns::json(row, 2)?,
                received_at: row.get(3)?,
                revision: row.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::id, plugins::connections, store::Store};
    use serde_json::json;

    fn sample(external: usize, name: &str, received_at: i64) -> Sample {
        Sample {
            revision: "r1".into(),
            external_id: format!("{name}-{external}"),
            name: name.into(),
            payload: json!({ "text": external }),
            received_at,
        }
    }

    async fn instance(store: &Store) -> String {
        let instance = id();
        let saved = instance.clone();
        store
            .transaction(move |db| {
                let mut connection =
                    connections::Connection::draft(&saved, "github", json!({}), vec![]);
                connection.name = "Hooks".into();
                connection.revision = "r1".into();
                db.save_plugin_instance(&connection)
            })
            .await
            .unwrap();
        instance
    }

    #[test]
    fn a_frequent_hook_gives_up_its_own_oldest_events() {
        let samples = Samples::default();
        samples.note("i", "r1", "opened", "opened", &json!({}));
        for index in 0..60 {
            samples.note("i", "r1", &index.to_string(), "message", &json!({}));
        }
        samples.note("i", "r1", "59", "message", &json!({ "again": true }));
        samples.note(
            "i",
            "r1",
            "large",
            "message",
            &json!({ "text": "a".repeat(MAX_BYTES) }),
        );

        let kept = samples.take().remove("i").unwrap();
        assert_eq!(kept.len(), KEPT);
        assert_eq!(kept[0].name, "opened");
        assert_eq!(kept[1].external_id, "41");
        assert_eq!(kept[KEPT - 1].external_id, "59");
        assert!(samples.take().is_empty());
    }

    #[tokio::test]
    async fn the_database_keeps_the_latest_events_of_each_instance_for_a_week() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        let (first, second) = (instance(&store).await, instance(&store).await);
        let at = RETENTION_MS * 3;
        store
            .transaction(move |db| {
                let batch = |instance: &str, samples: Vec<Sample>| {
                    HashMap::from([(instance.to_owned(), samples)])
                };
                let old = vec![sample(0, "opened", at - RETENTION_MS)];
                db.save_hook_samples(&batch(&first, old), at - 1)?;
                assert_eq!(db.hook_samples(&first, "opened", at - 1)?.len(), 1);
                db.save_hook_samples(&batch(&second, vec![sample(0, "opened", at)]), at)?;
                assert!(db.hook_samples(&first, "opened", at - 1)?.is_empty());

                db.save_hook_samples(&batch(&first, vec![sample(1, "opened", at)]), at)?;
                for start in [0, 15] {
                    let messages = (start..start + 15)
                        .map(|index| sample(index, "message", at + index as i64))
                        .collect();
                    db.save_hook_samples(&batch(&first, messages), at)?;
                }
                let messages = db.hook_samples(&first, "message", at)?;
                assert_eq!(messages.len(), KEPT - 1);
                assert_eq!(messages[0], sample(29, "message", at + 29));
                assert_eq!(db.hook_samples(&first, "opened", at)?.len(), 1);
                assert_eq!(db.hook_samples(&second, "opened", at)?.len(), 1);

                // Another account or other settings start again from nothing.
                db.0.execute(
                    "UPDATE plugin_instances SET revision='r2' WHERE id=?1",
                    [&second],
                )?;
                assert!(db.hook_samples(&second, "opened", at)?.is_empty());
                db.save_hook_samples(&batch(&second, vec![sample(2, "opened", at)]), at)?;
                let left: i64 = db.0.query_row(
                    "SELECT count(*) FROM plugin_hook_samples WHERE instance_id=?1",
                    [&second],
                    |row| row.get(0),
                )?;
                assert_eq!(left, 0);

                // Events of an instance removed meanwhile are dropped with it.
                db.save_hook_samples(&batch("gone", vec![sample(0, "opened", at)]), at)?;
                assert!(db.hook_samples("gone", "opened", at)?.is_empty());
                Ok(())
            })
            .await
            .unwrap();
    }
}
