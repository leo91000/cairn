//! One upstream request at a time per connection and method. Callers that arrive
//! while it runs share its outcome, so an unreachable server or a listing too
//! large to keep costs them one wait instead of a queue of repeated requests.
use super::{Arc, HashMap, Identity, Mutex, Result, Weak};

type Key = (String, &'static str);

struct Landed<T> {
    identity: Identity,
    /// The connection's change count when a successful request began.
    changes: Option<u64>,
    outcome: Result<T>,
}

pub(super) struct Flight<T>(tokio::sync::Mutex<Option<Landed<T>>>);

pub(super) struct Turn<'a, T>(tokio::sync::MutexGuard<'a, Option<Landed<T>>>);

/// Requests in progress. An outcome is dropped with the last caller awaiting it.
pub(super) struct Flights<T>(Mutex<HashMap<Key, Weak<Flight<T>>>>);

impl<T> Default for Flights<T> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

impl<T> Flights<T> {
    pub(super) fn join(&self, id: &str, method: &'static str) -> Arc<Flight<T>> {
        let mut flights = self.0.lock().unwrap();
        flights.retain(|_, flight| flight.strong_count() > 0);
        let key = (id.to_owned(), method);
        if let Some(flight) = flights.get(&key).and_then(Weak::upgrade) {
            return flight;
        }
        let flight = Arc::new(Flight(tokio::sync::Mutex::new(None)));
        flights.insert(key, Arc::downgrade(&flight));
        flight
    }

    #[cfg(test)]
    pub(super) fn callers(&self, id: &str, method: &'static str) -> usize {
        let flights = self.0.lock().unwrap();
        flights
            .get(&(id.to_owned(), method))
            .map_or(0, Weak::strong_count)
    }
}

impl<T: Clone> Flight<T> {
    pub(super) async fn turn(&self) -> Turn<'_, T> {
        Turn(self.0.lock().await)
    }
}

impl<T: Clone> Turn<'_, T> {
    /// What the previous caller obtained with the same credentials. A success
    /// that a tool call or an invalidation overlapped may already be outdated.
    pub(super) fn landed(&self, identity: Identity, changes: u64) -> Option<Result<T>> {
        let landed = self.0.as_ref()?;
        let current =
            landed.identity == identity && landed.changes.is_none_or(|started| started == changes);
        current.then(|| landed.outcome.clone())
    }

    /// Shares an outcome with the callers already waiting. The caller rechecks its
    /// own authorization first, so its revocation is not mistaken for a failure.
    pub(super) fn land(&mut self, identity: Identity, changes: u64, outcome: &Result<T>) {
        *self.0 = Some(Landed {
            identity,
            changes: outcome.is_ok().then_some(changes),
            outcome: outcome.clone(),
        });
    }
}
