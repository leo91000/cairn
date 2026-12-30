//! Account persistence through the existing SQLite writer. No document store fallback.
use super::{
    Account, AccountState, Exhaustion, Lease,
    usage::{Resets, Usage, Window},
};
use crate::{
    config::now,
    error::Result,
    provider::Provider,
    store::{Db, Store, columns},
};
use rusqlite::{OptionalExtension, params};

pub(crate) const SCHEMA: &str = "
CREATE TABLE coding_agent_accounts(
 id TEXT PRIMARY KEY NOT NULL,
 provider TEXT NOT NULL CHECK(provider IN ('codex','claude','opencode','antigravity','acp')),
 name TEXT NOT NULL CHECK(length(trim(name)) BETWEEN 1 AND 100),
 enabled INTEGER NOT NULL CHECK(enabled IN (0,1)),
 email TEXT, plan TEXT, identity TEXT,
 created_at INTEGER CHECK(created_at BETWEEN 0 AND 9007199254740991),
 checked_at INTEGER CHECK(checked_at BETWEEN 0 AND 9007199254740991),
 state TEXT NOT NULL CHECK(state IN ('pending','ready','error')),
 error TEXT NOT NULL,
 last_used_at INTEGER CHECK(last_used_at BETWEEN 0 AND 9007199254740991),
 max_concurrent_runs INTEGER CHECK(max_concurrent_runs BETWEEN 1 AND 9007199254740991),
 reset_error TEXT,
 priority INTEGER CHECK(priority BETWEEN 0 AND 9007199254740991),
 model_provider TEXT, model_provider_name TEXT,
 revision TEXT NOT NULL,
 updated_at INTEGER NOT NULL
);
CREATE UNIQUE INDEX coding_agent_accounts_identity ON coding_agent_accounts(provider,identity) WHERE identity IS NOT NULL;
CREATE INDEX coding_agent_accounts_updated ON coding_agent_accounts(updated_at DESC,id);
CREATE TABLE account_usage(
 account_id TEXT NOT NULL REFERENCES coding_agent_accounts(id) ON DELETE CASCADE,
 phase TEXT NOT NULL CHECK(phase IN ('current','exhausted')),
 allowed INTEGER NOT NULL CHECK(allowed IN (0,1)),
 checked_at INTEGER CHECK(checked_at BETWEEN 0 AND 9007199254740991),
 attempted_at INTEGER CHECK(attempted_at BETWEEN 0 AND 9007199254740991),
 error TEXT, use_balance INTEGER NOT NULL CHECK(use_balance IN (0,1)),
 resets_available INTEGER CHECK(resets_available BETWEEN 0 AND 9007199254740991),
 credits TEXT CHECK(credits IS NULL OR (json_valid(credits) AND json_type(credits)='array')),
 PRIMARY KEY(account_id,phase)
) WITHOUT ROWID;
CREATE TABLE account_usage_windows(
 account_id TEXT NOT NULL, phase TEXT NOT NULL,
 position INTEGER NOT NULL CHECK(position>=0),
 id TEXT NOT NULL, label TEXT NOT NULL,
 used_percent TEXT CHECK(used_percent IS NULL OR (json_valid(used_percent) AND json_type(used_percent) IN ('integer','real'))),
 resets_at INTEGER CHECK(resets_at BETWEEN 0 AND 9007199254740991),
 duration_mins INTEGER,
 models TEXT NOT NULL CHECK(json_valid(models) AND json_type(models)='array'),
 reached INTEGER NOT NULL CHECK(reached IN (0,1)),
 PRIMARY KEY(account_id,phase,position),
 FOREIGN KEY(account_id,phase) REFERENCES account_usage(account_id,phase) ON DELETE CASCADE
) WITHOUT ROWID;
CREATE TABLE account_exhaustion(
 account_id TEXT PRIMARY KEY NOT NULL REFERENCES coding_agent_accounts(id) ON DELETE CASCADE,
 at INTEGER NOT NULL CHECK(at BETWEEN 0 AND 9007199254740991),
 model TEXT NOT NULL
) WITHOUT ROWID;
-- Background title/avatar work also leases accounts and has no execution row.
-- Process-local credentials are invalidated on restart, before admission resumes.
CREATE TABLE account_leases(
 chat_id TEXT PRIMARY KEY NOT NULL,
 account_id TEXT NOT NULL REFERENCES coding_agent_accounts(id) ON DELETE RESTRICT,
 provider TEXT NOT NULL CHECK(provider IN ('codex','claude','opencode','antigravity','acp')),
 model TEXT NOT NULL, home TEXT NOT NULL
);
CREATE INDEX account_leases_account ON account_leases(account_id,chat_id);
";

const COLUMNS: &str = "id,provider,name,enabled,email,plan,identity,created_at,checked_at,state,error,last_used_at,max_concurrent_runs,reset_error,priority,model_provider,model_provider_name,revision";

fn account_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Account> {
    Ok(Account {
        id: row.get(0)?,
        provider: columns::tag(row, 1)?,
        name: row.get(2)?,
        enabled: row.get(3)?,
        email: row.get(4)?,
        plan: row.get(5)?,
        identity: row.get(6)?,
        created_at: row.get(7)?,
        checked_at: row.get(8)?,
        state: columns::tag(row, 9)?,
        error: row.get(10)?,
        last_used_at: row.get(11)?,
        max_concurrent_runs: row.get::<_, Option<i64>>(12)?.map(|n| n as u64),
        reset_error: row.get(13)?,
        priority: row.get::<_, Option<i64>>(14)?.map(|n| n as u64),
        model_provider: row.get(15)?,
        model_provider_name: row.get(16)?,
        revision: row.get(17)?,
        usage: None,
        exhausted: None,
        loaded_exhaustion_at: Some(None),
    })
}

fn lease_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Lease> {
    Ok(Lease {
        run_id: row.get(0)?,
        account_id: row.get(1)?,
        provider: columns::tag(row, 2)?,
        model: row.get(3)?,
        home: row.get::<_, String>(4)?.into(),
    })
}

impl Db<'_> {
    pub fn coding_account(&self, id: &str) -> Result<Option<Account>> {
        self.read_consistent(|db| {
            let mut account =
                db.0.prepare_cached(&format!(
                    "SELECT {COLUMNS} FROM coding_agent_accounts WHERE id=?"
                ))?
                .query_row([id], account_row)
                .optional()?;
            if let Some(account) = &mut account {
                db.hydrate_accounts(std::slice::from_mut(account), Some(id))?;
            }
            Ok(account)
        })
    }

    pub fn coding_accounts(&self) -> Result<Vec<Account>> {
        self.read_consistent(|db| {
            let mut accounts =
                db.0.prepare_cached(&format!(
                    "SELECT {COLUMNS} FROM coding_agent_accounts ORDER BY updated_at DESC,id"
                ))?
                .query_map([], account_row)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            db.hydrate_accounts(&mut accounts, None)?;
            Ok(accounts)
        })
    }

    fn hydrate_accounts(&self, accounts: &mut [Account], id: Option<&str>) -> Result<()> {
        let mut indexes = std::collections::HashMap::new();
        for (i, a) in accounts.iter().enumerate() {
            indexes.insert(a.id.clone(), i);
        }
        let filter = if id.is_some() {
            " WHERE account_id=?1"
        } else {
            ""
        };
        let args: Vec<&str> = id.into_iter().collect();
        let mut query = self.0.prepare_cached(&format!(
            "SELECT account_id,at,model FROM account_exhaustion{filter}"
        ))?;
        let mut rows = query.query(rusqlite::params_from_iter(&args))?;
        while let Some(row) = rows.next()? {
            let key: String = row.get(0)?;
            if let Some(i) = indexes.get(&key) {
                let at = row.get(1)?;
                accounts[*i].loaded_exhaustion_at = Some(Some(at));
                accounts[*i].exhausted = Some(Exhaustion {
                    at,
                    model: row.get(2)?,
                    usage: None,
                });
            }
        }
        let mut query = self.0.prepare_cached(&format!("SELECT account_id,phase,allowed,checked_at,attempted_at,error,use_balance,resets_available,credits FROM account_usage{filter}"))?;
        let mut rows = query.query(rusqlite::params_from_iter(&args))?;
        while let Some(row) = rows.next()? {
            let key: String = row.get(0)?;
            let phase: String = row.get(1)?;
            if let Some(i) = indexes.get(&key) {
                let available = row.get::<_, Option<i64>>(7)?.map(|n| n as u64);
                let credits: Option<String> = row.get(8)?;
                let usage = Usage {
                    allowed: row.get(2)?,
                    checked_at: row.get(3)?,
                    attempted_at: row.get(4)?,
                    error: row.get(5)?,
                    use_balance: row.get(6)?,
                    resets: available
                        .map(|available| {
                            Ok::<_, crate::error::Error>(Resets {
                                available,
                                credits: serde_json::from_str(credits.as_deref().unwrap_or("[]"))?,
                            })
                        })
                        .transpose()?,
                    windows: Vec::new(),
                };
                if phase == "current" {
                    accounts[*i].usage = Some(usage);
                } else if let Some(e) = &mut accounts[*i].exhausted {
                    e.usage = Some(usage);
                }
            }
        }
        let mut query = self.0.prepare_cached(&format!("SELECT account_id,phase,id,label,used_percent,resets_at,duration_mins,models,reached FROM account_usage_windows{filter} ORDER BY account_id,phase,position"))?;
        let mut rows = query.query(rusqlite::params_from_iter(&args))?;
        while let Some(row) = rows.next()? {
            let key: String = row.get(0)?;
            let phase: String = row.get(1)?;
            if let Some(i) = indexes.get(&key) {
                let usage = if phase == "current" {
                    accounts[*i].usage.as_mut()
                } else {
                    accounts[*i]
                        .exhausted
                        .as_mut()
                        .and_then(|e| e.usage.as_mut())
                };
                if let Some(usage) = usage {
                    usage.windows.push(Window {
                        id: row.get(2)?,
                        label: row.get(3)?,
                        used_percent: row
                            .get::<_, Option<String>>(4)?
                            .map(|value| serde_json::from_str(&value))
                            .transpose()?,
                        resets_at: row.get(5)?,
                        duration_mins: row.get(6)?,
                        models: serde_json::from_str(&row.get::<_, String>(7)?)?,
                        reached: row.get(8)?,
                    });
                }
            }
        }
        Ok(())
    }

    pub fn save_coding_account(&self, a: &Account) -> Result<()> {
        // The instance name identifies the account in both ACP model pickers.
        // Apply the same rule to creation and rename inside the writer transaction.
        if a.provider == Provider::Acp
            && self.0.prepare_cached(
                "SELECT 1 FROM coding_agent_accounts WHERE provider='acp' AND name=? COLLATE NOCASE AND id<>?",
            )?.exists(params![a.name, a.id])?
        {
            return Err(crate::error::Error::conflict("Choose a distinct name for each ACP instance."));
        }

        // A managed turn can record exhaustion while a refresh
        // holds an account snapshot across provider I/O. The refresh still
        // saves current usage, but can only replace the exhaustion it observed.
        let mut write_exhaustion = true;
        if matches!(a.provider, Provider::Antigravity | Provider::Codex)
            && let Some(observed) = a.loaded_exhaustion_at
        {
            let stored = self
                .0
                .prepare_cached("SELECT at FROM account_exhaustion WHERE account_id=?")?
                .query_row([&a.id], |row| row.get::<_, i64>(0))
                .optional()?;
            write_exhaustion = observed == stored;
        }
        let state = match a.state {
            AccountState::Pending => "pending",
            AccountState::Ready => "ready",
            AccountState::Error => "error",
        };
        self.0.execute("INSERT INTO coding_agent_accounts(id,provider,name,enabled,email,plan,identity,created_at,checked_at,state,error,last_used_at,max_concurrent_runs,reset_error,priority,model_provider,model_provider_name,revision,updated_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19) ON CONFLICT(id) DO UPDATE SET name=excluded.name,enabled=excluded.enabled,email=excluded.email,plan=excluded.plan,identity=excluded.identity,checked_at=excluded.checked_at,state=excluded.state,error=excluded.error,last_used_at=excluded.last_used_at,max_concurrent_runs=excluded.max_concurrent_runs,reset_error=excluded.reset_error,priority=excluded.priority,model_provider=excluded.model_provider,model_provider_name=excluded.model_provider_name,revision=excluded.revision,updated_at=excluded.updated_at",params![a.id,a.provider.as_str(),a.name,a.enabled,a.email,a.plan,a.identity,a.created_at,a.checked_at,state,a.error,a.last_used_at,a.max_concurrent_runs.map(|n|n as i64),a.reset_error,a.priority.map(|n|n as i64),a.model_provider,a.model_provider_name,a.revision,now()])?;
        self.0.execute(
            "DELETE FROM account_usage WHERE account_id=? AND (phase='current' OR ?)",
            params![a.id, write_exhaustion],
        )?;
        if write_exhaustion {
            self.0
                .execute("DELETE FROM account_exhaustion WHERE account_id=?", [&a.id])?;
            if let Some(e) = &a.exhausted {
                self.0.execute(
                    "INSERT INTO account_exhaustion(account_id,at,model) VALUES (?,?,?)",
                    params![a.id, e.at, e.model],
                )?;
            }
        }
        for (phase, usage) in [
            ("current", a.usage.as_ref()),
            (
                "exhausted",
                a.exhausted
                    .as_ref()
                    .filter(|_| write_exhaustion)
                    .and_then(|e| e.usage.as_ref()),
            ),
        ] {
            let Some(u) = usage else {
                continue;
            };
            let available = u.resets.as_ref().map(|r| r.available);
            let credits = u
                .resets
                .as_ref()
                .map(|r| serde_json::to_string(&r.credits))
                .transpose()?;
            self.0.execute("INSERT INTO account_usage(account_id,phase,allowed,checked_at,attempted_at,error,use_balance,resets_available,credits) VALUES (?,?,?,?,?,?,?,?,?)",params![a.id,phase,u.allowed,u.checked_at,u.attempted_at,u.error,u.use_balance,available.map(|n|n as i64),credits])?;
            let mut insert = self.0.prepare_cached("INSERT INTO account_usage_windows(account_id,phase,position,id,label,used_percent,resets_at,duration_mins,models,reached) VALUES (?,?,?,?,?,?,?,?,?,?)")?;
            for (position, w) in u.windows.iter().enumerate() {
                insert.execute(params![
                    a.id,
                    phase,
                    position as i64,
                    w.id,
                    w.label,
                    w.used_percent.as_ref().map(ToString::to_string),
                    w.resets_at,
                    w.duration_mins,
                    serde_json::to_string(&w.models)?,
                    w.reached
                ])?;
            }
        }
        Ok(())
    }

    pub fn remove_coding_account(&self, id: &str) -> Result<()> {
        self.0
            .execute("DELETE FROM coding_agent_accounts WHERE id=?", [id])?;
        Ok(())
    }

    pub fn account_leases(&self) -> Result<Vec<Lease>> {
        Ok(self
            .0
            .prepare_cached(
                "SELECT chat_id,account_id,provider,model,home FROM account_leases ORDER BY chat_id",
            )?
            .query_map([], lease_row)?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Record the quota refusal against the matching account lease in the
    /// transaction publishing the adapter's authenticated output.
    pub(crate) fn record_lease_exhaustion(&self, run_id: &str, provider: Provider) -> Result<bool> {
        let lease = self
            .0
            .prepare_cached(
                "SELECT account_id,model FROM account_leases WHERE chat_id=? AND provider=?",
            )?
            .query_row([run_id, provider.as_str()], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .optional()?;
        if let Some((account_id, model)) = lease {
            self.exhaust_coding_account(&account_id, &model)?;
            return Ok(true);
        }
        Ok(false)
    }

    pub(crate) fn exhaust_coding_account(&self, id: &str, model: &str) -> Result<()> {
        let mut account = crate::error::required(self.coding_account(id)?, "Account not found.")?;
        let mut at = now();
        if matches!(account.provider, Provider::Antigravity | Provider::Codex)
            && let Some(prior) = &account.exhausted
        {
            // Concurrent snapshots must distinguish even same-millisecond refusals.
            at = at.max(prior.at.saturating_add(1));
        }
        account.exhausted = Some(Exhaustion {
            at,
            model: model.to_owned(),
            usage: account.usage.clone(),
        });
        self.save_coding_account(&account)?;
        self.audit("account.exhausted", &serde_json::json!({ "id": id }))
    }

    pub fn reserve_account_lease(&self, lease: &Lease) -> Result<()> {
        let account = crate::error::required(
            self.coding_account(&lease.account_id)?,
            "Account not found.",
        )?;
        let used: i64 = self.0.query_row(
            "SELECT count(*) FROM account_leases WHERE account_id=?",
            [&lease.account_id],
            |row| row.get(0),
        )?;
        if !account.is_active()
            || super::fenced(&account, account.provider.driver(), &lease.model)
            || used >= account.parallel_runs() as i64
            || account.provider != lease.provider
        {
            return Err(crate::error::Error::conflict(
                "This account cannot admit another run.",
            ));
        }
        self.0.execute(
            "INSERT INTO account_leases(chat_id,account_id,provider,model,home) VALUES (?,?,?,?,?)",
            params![
                lease.run_id,
                lease.account_id,
                lease.provider.as_str(),
                lease.model,
                lease.home.to_string_lossy()
            ],
        )?;
        Ok(())
    }

    pub fn relocate_account_lease(&self, lease: &Lease) -> Result<()> {
        let changed = self.0.execute(
            "UPDATE account_leases SET home=? WHERE chat_id=? AND account_id=? AND provider=?",
            params![
                lease.home.to_string_lossy(),
                lease.run_id,
                lease.account_id,
                lease.provider.as_str()
            ],
        )?;
        if changed != 1 {
            return Err(crate::error::Error::conflict(
                "This account lease has ended.",
            ));
        }
        Ok(())
    }

    pub fn remove_account_lease(&self, run: &str) -> Result<()> {
        self.0
            .execute("DELETE FROM account_leases WHERE chat_id=?", [run])?;
        Ok(())
    }
}

impl Store {
    pub async fn coding_account(&self, id: &str) -> Result<Option<Account>> {
        let id = id.to_owned();
        self.read(move |db| db.coding_account(&id)).await
    }

    pub async fn coding_accounts(&self) -> Result<Vec<Account>> {
        self.read(|db| db.coding_accounts()).await
    }

    pub async fn save_coding_account(&self, account: &Account) -> Result<()> {
        let account = account.clone();
        self.transaction(move |db| db.save_coding_account(&account))
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_stored_providers_and_states_fail() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        let account = |provider: &str, state: &str| {
            db.query_row(
                "SELECT 'id',?1,'Name',1,NULL,NULL,NULL,NULL,NULL,?2,'',NULL,NULL,NULL,NULL,NULL,NULL,'revision'",
                [provider, state],
                account_row,
            )
        };
        for provider in Provider::ALL {
            for state in [
                AccountState::Pending,
                AccountState::Ready,
                AccountState::Error,
            ] {
                let name = serde_json::to_value(state).unwrap();
                let row = account(provider.as_str(), name.as_str().unwrap()).unwrap();
                assert_eq!((row.provider, row.state), (provider, state));
            }
        }
        assert!(account("gemini", "ready").is_err());
        assert!(account("codex", "paused").is_err());

        let lease = |provider: &str| {
            db.query_row(
                "SELECT 'run','id',?1,'model','/home'",
                [provider],
                lease_row,
            )
        };
        assert_eq!(lease("claude").unwrap().provider, Provider::Claude);
        assert!(lease("gemini").is_err());
    }
}
