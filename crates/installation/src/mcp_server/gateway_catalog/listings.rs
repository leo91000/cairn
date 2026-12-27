//! Prompt and resource listings of granted connections. Claude Code reads them
//! from every server before it opens a session, so a slow remote server, or
//! another agent's long call on the same connection, delayed each first reply.
//! A listing confers no grant: every read repeats the caller's authorization.
use super::{
    Access, Arc, Authorization, CataloguePublication, Client, Duration, Error, HashMap, Identity,
    Instant, Mutex, Ordering, Result, Service, Value, encoded_size, flight::Flights, json,
};
use futures_util::StreamExt;

/// Remote changes made outside Cairn stay hidden for at most this long.
const SERVED_FOR: Duration = Duration::from_secs(60);
/// A launch renews older entries, so they last until its engine reads them.
const PREPARED_WITHIN: Duration = Duration::from_secs(30);
const MAX_ENTRIES: usize = 96;
const MAX_LISTING_BYTES: usize = 256 * 1024;
const PREPARED_CONNECTIONS: usize = 8;

type Key = (String, &'static str);

struct Entry {
    identity: Identity,
    listing: Arc<Value>,
    listed_at: Instant,
    credential_expires_at: Option<i64>,
}

#[derive(Default)]
struct State {
    entries: HashMap<Key, Entry>,
    /// Changes per connection. A listing read across a change is not kept.
    changes: HashMap<String, u64>,
}

#[derive(Default)]
pub(super) struct Listings {
    state: Mutex<State>,
    requests: Flights<Arc<Value>>,
}

impl Listings {
    pub(super) fn invalidate(&self, id: &str) {
        let mut state = self.state.lock().unwrap();
        *state.changes.entry(id.to_owned()).or_default() += 1;
        state.entries.retain(|(connection, _), _| connection != id);
    }

    pub(super) fn changes(&self, id: &str) -> u64 {
        let state = self.state.lock().unwrap();
        state.changes.get(id).copied().unwrap_or_default()
    }

    fn get(&self, key: &Key, identity: Identity, max_age: Duration) -> Option<Arc<Value>> {
        let state = self.state.lock().unwrap();
        let entry = state.entries.get(key)?;
        let current = entry.identity == identity
            && entry.listed_at.elapsed() < max_age
            && entry
                .credential_expires_at
                .is_none_or(|expires| expires > crate::config::now());
        current.then(|| entry.listing.clone())
    }

    fn insert(
        &self,
        method: &'static str,
        publication: CataloguePublication,
        changes: u64,
        listing: Arc<Value>,
    ) {
        let mut state = self.state.lock().unwrap();
        let changed = state
            .changes
            .get(&publication.id)
            .copied()
            .unwrap_or_default()
            != changes;
        if changed || publication.denied.load(Ordering::Relaxed) {
            return;
        }

        state
            .entries
            .retain(|_, entry| entry.listed_at.elapsed() < SERVED_FOR);
        let key = (publication.id, method);
        if state.entries.len() >= MAX_ENTRIES
            && !state.entries.contains_key(&key)
            && let Some(oldest) = state
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.listed_at)
                .map(|(key, _)| key.clone())
        {
            state.entries.remove(&oldest);
        }
        state.entries.insert(
            key,
            Entry {
                identity: publication.identity,
                listing,
                listed_at: Instant::now(),
                credential_expires_at: publication.expires_at,
            },
        );
    }
}

/// A tool call can change what its server lists, from its start until it ends.
pub(in crate::mcp_server) struct Change<'a> {
    listings: &'a Listings,
    id: &'a str,
}

impl<'a> Change<'a> {
    pub(in crate::mcp_server) fn begin(s: &'a Service, id: &'a str) -> Self {
        let listings = &s.mcps.gateway_catalogs.listings;
        listings.invalidate(id);
        Self { listings, id }
    }
}

impl Drop for Change<'_> {
    fn drop(&mut self) {
        self.listings.invalidate(self.id);
    }
}

/// The listing to serve from here. A later page needs the server's own cursor.
pub(in crate::mcp_server) fn first_page(method: &str, params: &Value) -> Option<&'static str> {
    let method = match method {
        "prompts/list" => "prompts/list",
        "resources/list" => "resources/list",
        "resources/templates/list" => "resources/templates/list",
        _ => return None,
    };
    let first = params.as_object().is_none_or(|params| {
        params
            .iter()
            .all(|(name, value)| name == "_meta" || value.is_null())
    });
    first.then_some(method)
}

pub(in crate::mcp_server) async fn list(
    s: &Arc<Service>,
    id: &str,
    bearer: &str,
    method: &'static str,
) -> Result<Value> {
    read(s, id, bearer, method, SERVED_FOR)
        .await
        .map(|listing| listing.as_ref().clone())
}

async fn read(
    s: &Arc<Service>,
    id: &str,
    bearer: &str,
    method: &'static str,
    max_age: Duration,
) -> Result<Arc<Value>> {
    let access = Access::for_grant(s, id, bearer).await?;
    if let (_, Some(listing)) = cached(s, &access, method, max_age).await? {
        return Ok(listing);
    }

    // This is not the connection's own lock, which an unrelated tool call can
    // hold for minutes.
    let listings = &s.mcps.gateway_catalogs.listings;
    let request = listings.requests.join(id, method);
    let mut turn = request.turn().await;
    let access = Access::for_grant(s, id, bearer).await?;
    let (identity, listing) = cached(s, &access, method, max_age).await?;
    if let Some(listing) = listing {
        return Ok(listing);
    }
    let changes = listings.changes(id);
    if let Some(outcome) = turn.landed(identity, changes) {
        return outcome;
    }
    let outcome = fetch(s, access, bearer, method, identity.credentials).await?;
    turn.land(identity, changes, &outcome);
    outcome
}

async fn cached(
    s: &Service,
    access: &Access,
    method: &'static str,
    max_age: Duration,
) -> Result<(Identity, Option<Arc<Value>>)> {
    access.authorize.recheck().await?;
    let key = (access.server.id.clone(), method);
    let revision = access.server.revision;
    let authorize = access.authorize.clone();
    let mcps = Arc::clone(&s.mcps);
    s.store
        .write(move |db| {
            authorize.authorize(db)?;
            let identity = Identity {
                revision,
                credentials: db
                    .mcp_credentials(&key.0)?
                    .map(|bytes| blake3::hash(&bytes)),
            };
            let listing = mcps.gateway_catalogs.listings.get(&key, identity, max_age);
            Ok((identity, listing))
        })
        .await
}

/// The inner result is the server's answer; the outer one, this caller's authorization.
async fn fetch(
    s: &Arc<Service>,
    mut access: Access,
    bearer: &str,
    method: &'static str,
    credentials: Option<blake3::Hash>,
) -> Result<Result<Arc<Value>>> {
    let connected = Client::connect_current(s, &access.server, access.authorize.clone()).await;
    // Only renewing OAuth credentials needs the connection's lock.
    let (renewal, connected) = match connected {
        Ok(Some(client)) => (None, Ok(client)),
        Ok(None) => {
            let guard = s.mcps.lock(&access.server.id).await;
            // The previous holder may have signed in or tested the connection.
            access = Access::for_grant(s, &access.server.id, bearer).await?;
            let authority = access.authority.clone();
            let client = Client::connect_server_live(s, &access.server, authority, &guard).await;
            (Some(guard), client)
        }
        Err(error) => (None, Err(error)),
    };
    let reached = connected.is_ok();
    let result = match connected {
        Ok(client) => request(s, &access, method, client).await,
        Err(error) => Err(error),
    };
    access.authorize.recheck().await?;

    let error = match result {
        Ok(listing) => return Ok(Ok(listing)),
        Err(error) => error,
    };
    if crate::mcp_server::connection_failed(reached, &error) {
        let (server, authorize) = (access.server, access.authorize);
        if renewal.is_some() {
            s.mcps
                .record_discovery_live(s, server, Err(error.clone()), authorize)
                .await?;
        } else {
            s.mcps
                .record_unlocked_failure(s, server, credentials, &error, authorize)
                .await?;
        }
    }
    Ok(Err(error))
}

async fn request(
    s: &Arc<Service>,
    access: &Access,
    method: &'static str,
    mut client: Client,
) -> Result<Arc<Value>> {
    let server = &access.server;
    // Connecting can renew credentials, which itself invalidates listings.
    let changes = s.mcps.gateway_catalogs.listings.changes(&server.id);
    let publication = client.catalogue_publication(s, server);
    let capability = if method == "prompts/list" {
        "prompts"
    } else {
        "resources"
    };
    let listing = if client.capabilities.get(capability).is_some() {
        client.request(method, json!({})).await
    } else {
        Ok(crate::mcp_server::empty_listing(method).unwrap_or_default())
    };
    client.close().await;

    let listing = Arc::new(listing?);
    let complete = listing.is_object()
        && listing["nextCursor"].is_null()
        && encoded_size(listing.as_ref()).is_ok_and(|bytes| bytes <= MAX_LISTING_BYTES);
    if let Some(publication) = publication.filter(|_| complete) {
        publish(s, &access.authorize, method, publication, changes, &listing).await?;
    }
    Ok(listing)
}

async fn publish(
    s: &Service,
    authorize: &Authorization,
    method: &'static str,
    publication: CataloguePublication,
    changes: u64,
    listing: &Arc<Value>,
) -> Result<()> {
    let (authorize, listing) = (authorize.clone(), listing.clone());
    let mcps = Arc::clone(&s.mcps);
    s.store
        .write(move |db| {
            authorize.authorize(db)?;
            let credentials = db.mcp_credentials(&publication.id)?;
            if publication.matches_credentials(credentials.as_deref().map(blake3::hash)) {
                mcps.gateway_catalogs
                    .listings
                    .insert(method, publication, changes, listing);
            }
            Ok(())
        })
        .await
}

/// Reads what the engine will list while its environment is still being
/// prepared. The engine's own requests report failures to it.
pub(crate) fn prepare(s: &Arc<Service>, bearer: &str, prompts_and_resources: bool) {
    let (s, bearer) = (s.clone(), bearer.to_owned());
    tokio::spawn(async move {
        let shutdown = s.shutdown.clone();
        let work = async {
            let grant = s
                .store
                .mcp_run_grant(&crate::mcps::grant_key(&bearer))
                .await?;
            let connections = grant
                .into_iter()
                .flat_map(|grant| grant.servers.into_keys());
            futures_util::stream::iter(connections)
                .for_each_concurrent(PREPARED_CONNECTIONS, |id| {
                    prepare_connection(&s, id, &bearer, prompts_and_resources)
                })
                .await;
            Ok::<_, Error>(())
        };
        tokio::select! {
            () = shutdown.cancelled() => {}
            _ = work => {}
        }
    });
}

async fn prepare_connection(s: &Arc<Service>, id: String, bearer: &str, all: bool) {
    let listing = |method| {
        let id = &id;
        async move {
            if all {
                let _ = read(s, id, bearer, method, PREPARED_WITHIN).await;
            }
        }
    };
    let _ = tokio::join!(
        super::list(s, &id, bearer),
        listing("prompts/list"),
        listing("resources/list"),
    );
}

#[cfg(test)]
mod tests;
