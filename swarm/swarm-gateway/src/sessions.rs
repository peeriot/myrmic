use crate::HTTP_SESSION_GRACE;

use std::borrow::Borrow;
use std::collections::HashMap;
use std::fmt::{self, Debug, Formatter};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use cell_protocol::Gen;
use myrmic_common::cells::Sri;
use openidconnect::CsrfToken;
use serde::{Serialize, Serializer};
use sorg_common::{Mailbox, remove_placement};

use tokio::sync::{Mutex as AsyncMutex, watch};
use tokio::time::Instant;
use uuid::Uuid;
use zenoh::Session;

/// Live HTTP sessions, keyed by their secret token; the session SRI lives in
/// the state. Shared between the request handlers, the per-stream drop guard,
/// and the reaper task. `WebSocket` sessions are not tracked here: a WS
/// connection owns its session for the socket's lifetime and tears it down
/// synchronously.
pub type Sessions = Arc<Mutex<SessionTable>>;

/// Most HTTP sessions one mount holds at a time; a request that would mint
/// another evicts the mount's oldest detached session, or is refused when every
/// session has a stream attached.
pub const MAX_HTTP_SESSIONS_PER_MOUNT: usize = 1024;

/// The session map plus side indexes of how many live sessions hold each
/// browser binding and each mount, so all change under one lock.
#[derive(Default)]
pub struct SessionTable {
    map: HashMap<Secret, SessionState>,
    bindings: HashMap<Secret, usize>,
    mounts: HashMap<String, usize>,
}

impl SessionTable {
    /// Detaches stream `generation` and arms the grace countdown, but only if
    /// it is still the session's current stream: a superseded stream going
    /// away must not detach the one that replaced it.
    pub fn release_stream(&mut self, token: &Secret, generation: u64) {
        if let Some(state) = self.map.get_mut(token)
            && *state.stream.borrow() == generation
        {
            state.attached = false;
            state.deadline = Instant::now() + HTTP_SESSION_GRACE;
        }
    }

    /// Removes the reapable sessions and returns the SRI and generation each
    /// one holds a placement under.
    pub fn take_expired(&mut self, now: Instant) -> Vec<(Sri, Gen)> {
        let expired: Vec<SessionState> = self
            .map
            .extract_if(|_, state| state.is_reapable(now))
            .map(|(_, state)| state)
            .collect();

        expired
            .into_iter()
            .map(|state| self.forget(&state))
            .collect()
    }

    /// Drops the index entries of a session already taken out of the map and
    /// returns the SRI and generation it holds a placement under.
    fn forget(&mut self, state: &SessionState) -> (Sri, Gen) {
        self.unbind(&state.binding);
        self.uncount_mount(&state.mount);

        (Sri::from_uuid(state.sri), state.gen_id)
    }

    /// Removes the session on `mount` with no attached stream and the earliest
    /// deadline, if there is one.
    fn evict_oldest_detached(&mut self, mount: &str) -> Option<(Sri, Gen)> {
        let token = self
            .map
            .iter()
            .filter(|(_, state)| !state.attached && state.mount == mount)
            .min_by_key(|(_, state)| state.deadline)
            .map(|(token, _)| token.clone())?;
        let state = self.map.remove(&token)?;

        Some(self.forget(&state))
    }

    fn insert(&mut self, token: Secret, state: SessionState) {
        *self.bindings.entry(state.binding.clone()).or_default() += 1;
        *self.mounts.entry(state.mount.clone()).or_default() += 1;
        if let Some(old) = self.map.insert(token, state) {
            self.unbind(&old.binding);
            self.uncount_mount(&old.mount);
        }
    }

    /// The first presented value that is the binding of a live session (any
    /// mount, any owner: the binding is per browser), so a browser keeps one
    /// binding across streams. `presented` is already capped, so this is at
    /// most that many hashed lookups, whatever the number of sessions.
    fn live_binding(&self, presented: &[String]) -> Option<Secret> {
        presented.iter().find_map(|value| {
            self.bindings
                .get_key_value(value.as_str())
                .map(|(binding, _)| binding.clone())
        })
    }

    fn unbind(&mut self, binding: &Secret) {
        if let Some(count) = self.bindings.get_mut(binding) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.bindings.remove(binding);
            }
        }
    }

    fn uncount_mount(&mut self, mount: &str) {
        if let Some(count) = self.mounts.get_mut(mount) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.mounts.remove(mount);
            }
        }
    }

    fn accepted(
        &mut self,
        token: &str,
        presented: &[String],
        mount: &str,
        owner: Sri,
    ) -> Option<&mut SessionState> {
        self.map
            .get_mut(token)
            .filter(|state| state.accepts(presented, mount, owner))
    }

    #[cfg(test)]
    pub fn get(&self, token: &str) -> Option<&SessionState> {
        self.map.get(token)
    }
}

/// What a stream gets when it registers or attaches to a session.
#[derive(Clone, Debug)]
pub struct Attachment {
    /// This stream's generation; it is current while `stop` still holds it.
    pub generation: u64,
    /// The session's current stream generation; changes when a newer stream
    /// attaches.
    pub stop: watch::Receiver<u64>,
    /// Held by the session's mailbox consumer while it runs; a new consumer
    /// waits for it.
    pub lease: Arc<AsyncMutex<()>>,
    /// Next SSE event id of the session, shared by all its streams.
    pub event_ids: Arc<AtomicU64>,
}

impl Attachment {
    /// Whether a newer stream took the session over.
    pub fn superseded(&self) -> bool {
        *self.stop.borrow() != self.generation
    }

    /// The next event id of the session, counting from 1.
    pub fn next_event_id(&self) -> u64 {
        self.event_ids.fetch_add(1, Ordering::Relaxed)
    }
}

/// Bookkeeping for one HTTP session.
pub struct SessionState {
    /// Whether a stream is attached. While it is, the session is never
    /// reaped; when the current stream goes away the grace countdown begins.
    pub attached: bool,
    /// The generation of the current stream; a new stream bumps it, which
    /// tells the previous one to stop.
    stream: watch::Sender<u64>,
    /// Held by the session's mailbox consumer while it runs.
    lease: Arc<AsyncMutex<()>>,
    /// Next SSE event id, shared by all streams of the session.
    event_ids: Arc<AtomicU64>,
    /// When to reap the session once no stream is attached.
    pub deadline: Instant,
    /// Generation of the session's placeholder placement, so the reaper
    /// releases the row it registered and nothing that reused the SRI since.
    pub gen_id: Gen,
    /// The session's SRI: what cells reply to and see as the sender.
    sri: Uuid,
    /// The mount the session was minted on.
    mount: String,
    /// The owner cell of that mount when the session was minted.
    owner: Sri,
    /// The browser binding; a request must present it as a `myrmic_gw` cookie.
    binding: Secret,
}

impl SessionState {
    /// Whether a session with no attached stream is past its grace deadline and
    /// so eligible for reaping.
    pub fn is_reapable(&self, now: Instant) -> bool {
        !self.attached && self.deadline <= now
    }

    fn attachment(&self) -> Attachment {
        let stop = self.stream.subscribe();
        let generation = *stop.borrow();

        Attachment {
            generation,
            stop,
            lease: self.lease.clone(),
            event_ids: self.event_ids.clone(),
        }
    }

    /// Whether a request on `mount` of `owner` presenting these cookie values
    /// (already capped at `MAX_PRESENTED_BINDINGS`) may use this session.
    fn accepts(&self, presented: &[String], mount: &str, owner: Sri) -> bool {
        presented
            .iter()
            .any(|value| ct_eq(value, self.binding.expose()))
            && self.mount == mount
            && self.owner == owner
    }
}

/// A session token or browser binding.
///
/// Has no `Display` and a redacting `Debug`, so it cannot end up in a log line
/// or error body by accident. [`Secret::expose`] is the only way to the value.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Secret(String);

impl Secret {
    /// A fresh 256-bit secret; the only source of tokens and bindings.
    pub fn random() -> Self {
        Self(CsrfToken::new_random_len(32).into_secret())
    }

    /// The value; only for the binding compare, the SSE `id:` and `Set-Cookie`.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl Borrow<str> for Secret {
    fn borrow(&self) -> &str {
        &self.0
    }
}

/// Exists only so `Ready.token` can carry the token on the wire.
impl Serialize for Secret {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.0)
    }
}

impl Debug for Secret {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}

/// Periodically evicts HTTP sessions whose grace window has elapsed, releasing
/// their cell registration and clearing any residual mailbox. This is the
/// deferred equivalent of the `WebSocket` teardown, which runs synchronously on
/// socket close.
pub fn spawn_session_reaper(session: &Session) -> (Sessions, tokio::task::JoinHandle<()>) {
    let sessions = Sessions::default();

    let handle = tokio::spawn({
        let session = session.clone();
        let sessions = sessions.clone();

        async move {
            let mut tick = tokio::time::interval(HTTP_SESSION_GRACE / 3);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            // Consume the immediate first tick so we do not scan before any session
            // could have expired.
            tick.tick().await;

            loop {
                tick.tick().await;
                let now = Instant::now();

                let expired = {
                    let Ok(mut table) = sessions.lock() else {
                        continue;
                    };
                    table.take_expired(now)
                };

                for (sri, gen_id) in expired {
                    release_session(&session, sri, gen_id).await;
                    tracing::debug!("http session reaped: {sri}");
                }
            }
        }
    });

    (sessions, handle)
}

/// Removes the placeholder placement and clears the mailbox of a session that left the table.
pub async fn release_session(session: &Session, sri: Sri, gen_id: Gen) {
    let _ = remove_placement(session, &sri, gen_id).await;
    let _ = Mailbox::new(session).drain_commands(sri).await;
}

/// A session [`register`] recorded.
#[derive(Debug)]
pub struct Registered {
    /// The session's secret token.
    pub token: Secret,
    /// The browser binding to set as the cookie.
    pub binding: Secret,
    /// The attachment of the session's first stream.
    pub attachment: Attachment,
    /// The detached session that made room at the cap; its placement and mailbox
    /// are still to be released with [`release_session`].
    pub evicted: Option<(Sri, Gen)>,
}

/// Records a brand-new HTTP session with one attached stream, minted on
/// `mount` of `owner`, and returns its token, browser binding and the stream's
/// [`Attachment`]; `gen_id` is the generation its placeholder placement was
/// claimed with. The binding is the first live one in `presented`, else a fresh
/// one, picked and stored under one lock. A mount already at
/// [`MAX_HTTP_SESSIONS_PER_MOUNT`] sessions gives up its oldest detached one;
/// `None` when every session on it has a stream attached.
pub fn register(
    sessions: &Sessions,
    sri: Uuid,
    gen_id: Gen,
    presented: &[String],
    mount: &str,
    owner: Sri,
) -> Option<Registered> {
    let token = Secret::random();
    let mut table = sessions.lock().ok()?;
    let at_cap =
        table.mounts.get(mount).copied().unwrap_or_default() >= MAX_HTTP_SESSIONS_PER_MOUNT;
    let evicted = if at_cap {
        Some(table.evict_oldest_detached(mount)?)
    } else {
        None
    };
    let binding = table.live_binding(presented).unwrap_or_else(Secret::random);
    let state = SessionState {
        attached: true,
        stream: watch::Sender::new(1),
        lease: Arc::default(),
        event_ids: Arc::new(AtomicU64::new(1)),
        deadline: Instant::now() + HTTP_SESSION_GRACE,
        gen_id,
        sri,
        mount: mount.to_owned(),
        owner,
        binding: binding.clone(),
    };
    let attachment = state.attachment();
    table.insert(token.clone(), state);

    Some(Registered {
        token,
        binding,
        attachment,
        evicted,
    })
}

/// Attaches a new stream to the session behind `token` if it accepts this
/// request, which ends the previous stream; returns its SRI, stored token and
/// the stream's [`Attachment`]. A refused check changes nothing.
pub fn attach_stream(
    sessions: &Sessions,
    token: &str,
    presented: &[String],
    mount: &str,
    owner: Sri,
) -> Option<(Uuid, Secret, Attachment)> {
    let mut table = sessions.lock().ok()?;
    let key = table.map.get_key_value(token)?.0.clone();
    let state = table.accepted(token, presented, mount, owner)?;
    state.stream.send_modify(|generation| *generation += 1);
    state.attached = true;
    state.deadline = Instant::now() + HTTP_SESSION_GRACE;

    Some((state.sri, key, state.attachment()))
}

/// Refreshes the deadline of the session behind `token` if it accepts this
/// request; returns its SRI. A refused check changes nothing.
pub fn touch(
    sessions: &Sessions,
    token: &str,
    presented: &[String],
    mount: &str,
    owner: Sri,
) -> Option<Uuid> {
    let mut table = sessions.lock().ok()?;
    let state = table.accepted(token, presented, mount, owner)?;
    state.deadline = Instant::now() + HTTP_SESSION_GRACE;

    Some(state.sri)
}

/// Compares without an early exit on the first differing byte.
fn ct_eq(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

#[cfg(test)]
mod tests {
    use std::slice;
    use std::time::Duration;

    use anyhow::anyhow;
    use serde_json::Value;

    use super::*;

    #[test]
    fn random_shape() {
        let secret = Secret::random();

        assert_eq!(secret.expose().len(), 43);
        assert!(
            secret
                .expose()
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        );
        assert!(Uuid::parse_str(secret.expose()).is_err());
        assert_ne!(secret, Secret::random());
    }

    #[test]
    fn secret_debug_redacts() {
        let secret = Secret::random();
        let debug = format!("{secret:?}");

        assert_eq!(debug, "Secret(..)");
        assert!(!debug.contains(secret.expose()));
    }

    #[test]
    fn secret_map_lookup_by_str() {
        let secret = Secret::random();
        let map = HashMap::from([(secret.clone(), 7)]);

        assert_eq!(map.get(secret.expose()), Some(&7));
        assert_eq!(map.get("not-a-token"), None);
    }

    #[test]
    fn secret_serializes_as_plain_string() -> Result<(), serde_json::Error> {
        let secret = Secret::random();

        assert_eq!(
            serde_json::to_value(&secret)?,
            Value::String(secret.expose().to_owned())
        );

        Ok(())
    }

    #[test]
    fn reapable_predicate() -> anyhow::Result<()> {
        let owner = owner()?;
        let now = Instant::now();
        let grace = Duration::from_secs(1);

        // No stream and the deadline has passed: reap.
        assert!(state(false, now, "/chat", owner).is_reapable(now));
        // An attached stream is never reaped, even past the deadline.
        assert!(!state(true, now, "/chat", owner).is_reapable(now));
        // No stream but still inside the grace window: keep.
        assert!(!state(false, now + grace, "/chat", owner).is_reapable(now));

        Ok(())
    }

    #[test]
    fn attach_supersedes_previous_generation() -> anyhow::Result<()> {
        let (_, _, first, second) = attached_pair()?;

        assert!(first.superseded());
        assert!(!second.superseded());
        assert!(second.generation > first.generation);

        Ok(())
    }

    #[test]
    fn stale_release_keeps_new_stream_attached() -> anyhow::Result<()> {
        let (sessions, token, first, second) = attached_pair()?;
        let past_grace = Instant::now() + HTTP_SESSION_GRACE + Duration::from_secs(1);
        let reapable = |generation: u64| -> anyhow::Result<bool> {
            let mut table = sessions.lock().map_err(|err| anyhow!("{err}"))?;
            table.release_stream(&token, generation);
            let session = table.get(token.expose()).ok_or_else(|| anyhow!("gone"))?;

            Ok(session.is_reapable(past_grace))
        };

        assert!(!reapable(first.generation)?);
        assert!(reapable(second.generation)?);

        Ok(())
    }

    #[test]
    fn event_ids_continue_across_attach() -> anyhow::Result<()> {
        let (_, _, first, second) = attached_pair()?;

        // The pair was built without taking ids; a stream takes 1 and 2.
        assert_eq!(first.next_event_id(), 1);
        assert_eq!(first.next_event_id(), 2);
        assert_eq!(second.next_event_id(), 3);

        Ok(())
    }

    #[test]
    fn mount_cap_refuses_and_frees() -> anyhow::Result<()> {
        let owner = owner()?;
        let sessions = Sessions::default();
        let mut first = None;
        for _ in 0..MAX_HTTP_SESSIONS_PER_MOUNT {
            first.get_or_insert(mint_on(&sessions, "/a", owner, &[])?);
        }
        let (token, _, attachment) = first.ok_or_else(|| anyhow!("no session"))?;

        assert!(mint_on(&sessions, "/a", owner, &[]).is_err());
        assert!(mint_on(&sessions, "/b", owner, &[]).is_ok());

        let mut table = sessions.lock().map_err(|err| anyhow!("{err}"))?;
        table.release_stream(&token, attachment.generation);
        let past_grace = Instant::now() + HTTP_SESSION_GRACE + Duration::from_secs(1);
        assert_eq!(table.take_expired(past_grace).len(), 1);
        drop(table);

        assert!(mint_on(&sessions, "/a", owner, &[]).is_ok());
        assert!(mint_on(&sessions, "/a", owner, &[]).is_err());

        Ok(())
    }

    #[test]
    fn full_mount_evicts_its_oldest_detached_session() -> anyhow::Result<()> {
        let owner = owner()?;
        let now = Instant::now();
        let mut table = SessionTable::default();
        let mut oldest = None;
        let other = state(false, now, "/b", owner);
        table.insert(Secret::random(), other);
        for index in 0..MAX_HTTP_SESSIONS_PER_MOUNT {
            let mut detached = state(
                false,
                now + Duration::from_secs(10 + index as u64),
                "/a",
                owner,
            );
            if index == 5 {
                detached.deadline = now + Duration::from_secs(1);
                oldest = Some((Sri::from_uuid(detached.sri), detached.gen_id));
            }
            table.insert(Secret::random(), detached);
        }
        let sessions = Arc::new(Mutex::new(table));
        let evicted = register(
            &sessions,
            Uuid::new_v4(),
            Gen::from_parts(1, 1),
            &[],
            "/a",
            owner,
        )
        .map(|registered| registered.evicted);

        assert_eq!(evicted, Some(oldest));
        let table = sessions.lock().map_err(|err| anyhow!("{err}"))?;
        assert_eq!(table.map.len(), MAX_HTTP_SESSIONS_PER_MOUNT + 1);
        assert_eq!(table.mounts.get("/a"), Some(&MAX_HTTP_SESSIONS_PER_MOUNT));
        assert_eq!(table.mounts.get("/b"), Some(&1));
        assert_eq!(
            table.bindings.values().sum::<usize>(),
            MAX_HTTP_SESSIONS_PER_MOUNT + 1
        );

        Ok(())
    }

    #[test]
    fn full_mount_of_attached_sessions_is_refused() -> anyhow::Result<()> {
        let owner = owner()?;
        let sessions = Sessions::default();
        for _ in 0..MAX_HTTP_SESSIONS_PER_MOUNT {
            mint_on(&sessions, "/a", owner, &[])?;
        }

        assert!(mint_on(&sessions, "/a", owner, &[]).is_err());
        let table = sessions.lock().map_err(|err| anyhow!("{err}"))?;
        assert_eq!(table.map.len(), MAX_HTTP_SESSIONS_PER_MOUNT);
        assert_eq!(table.mounts.get("/a"), Some(&MAX_HTTP_SESSIONS_PER_MOUNT));

        Ok(())
    }

    #[test]
    fn replaced_token_keeps_the_mount_count_exact() -> anyhow::Result<()> {
        let owner = owner()?;
        let token = Secret::random();
        let mut table = SessionTable::default();
        table.insert(token.clone(), state(true, Instant::now(), "/chat", owner));
        table.insert(token, state(true, Instant::now(), "/chat", owner));

        assert_eq!(table.mounts.get("/chat"), Some(&1));

        Ok(())
    }

    #[test]
    fn constant_time_eq() {
        assert!(ct_eq("abc", "abc"));
        assert!(!ct_eq("abc", "abd"));
        assert!(!ct_eq("abc", "ab"));
        assert!(ct_eq("", ""));
    }

    #[test]
    fn accepts_only_its_binding_mount_and_owner() -> anyhow::Result<()> {
        let owner = owner()?;
        let other = Sri::of_path("someone-else").map_err(|err| anyhow!("{err}"))?;
        let state = state(false, Instant::now(), "/chat", owner);
        let binding = state.binding.expose().to_owned();

        assert!(state.accepts(slice::from_ref(&binding), "/chat", owner));
        assert!(state.accepts(&["x".to_owned(), binding.clone()], "/chat", owner));
        assert!(!state.accepts(&["x".to_owned()], "/chat", owner));
        assert!(!state.accepts(&[], "/chat", owner));
        assert!(!state.accepts(slice::from_ref(&binding), "/secure", owner));
        assert!(!state.accepts(&[binding], "/chat", other));

        Ok(())
    }

    #[test]
    fn take_expired_returns_sri_and_gen() -> anyhow::Result<()> {
        let owner = owner()?;
        let now = Instant::now();
        let later = now + Duration::from_secs(1);
        let expired = state(false, now, "/chat", owner);
        let expired_sri = expired.sri;
        let mut table = SessionTable::default();
        table.insert(Secret::random(), expired);
        table.insert(Secret::random(), state(true, now, "/chat", owner));
        table.insert(Secret::random(), state(false, later, "/chat", owner));

        assert_eq!(
            table.take_expired(now),
            vec![(Sri::from_uuid(expired_sri), Gen::from_parts(1, 1))]
        );
        assert_eq!(table.map.len(), 2);

        Ok(())
    }

    #[test]
    fn register_takes_the_first_live_binding() -> anyhow::Result<()> {
        let owner = owner()?;
        let sessions = Sessions::default();
        let mint = |presented: &[String]| -> anyhow::Result<(Secret, Secret)> {
            let (token, binding, _) = mint_on(&sessions, "/chat", owner, presented)?;

            Ok((token, binding))
        };
        let (_, a) = mint(&[])?;
        let (_, b) = mint(&[])?;
        let value = |secret: &Secret| secret.expose().to_owned();
        let dead = "dead".to_owned();

        assert_ne!(a, b);
        assert_eq!(mint(&[dead.clone(), value(&b), value(&a)])?.1, b);
        assert_eq!(mint(&[value(&a), value(&b)])?.1, a);
        let (_, fresh) = mint(&[dead])?;
        assert_ne!(fresh, a);
        assert_ne!(fresh, b);
        assert_ne!(mint(&[])?.1, fresh);

        Ok(())
    }

    #[test]
    fn replaced_token_releases_its_binding() -> anyhow::Result<()> {
        let owner = owner()?;
        let token = Secret::random();
        let (first, second) = (
            state(true, Instant::now(), "/chat", owner),
            state(true, Instant::now(), "/chat", owner),
        );
        let (first_binding, second_binding) = (first.binding.clone(), second.binding.clone());
        let mut table = SessionTable::default();
        table.insert(token.clone(), first);
        table.insert(token, second);

        assert_eq!(table.bindings.get(&first_binding), None);
        assert_eq!(table.bindings.get(&second_binding), Some(&1));

        Ok(())
    }

    #[test]
    fn binding_index_follows_register_and_expiry() -> anyhow::Result<()> {
        let owner = owner()?;
        let sessions = Sessions::default();
        let mint = |presented: &[String]| mint_on(&sessions, "/chat", owner, presented);
        let (first, shared, first_attachment) = mint(&[])?;
        let (second, same, second_attachment) = mint(&[shared.expose().to_owned()])?;
        let (_, other, _) = mint(&[])?;
        assert_eq!(same, shared);
        let count = |binding: &Secret| {
            sessions
                .lock()
                .map(|table| table.bindings.get(binding).copied())
                .map_err(|err| anyhow!("{err}"))
        };
        let live = |binding: &Secret| {
            sessions
                .lock()
                .map(|table| table.live_binding(&[binding.expose().to_owned()]))
                .map_err(|err| anyhow!("{err}"))
        };
        let reap = |token: &Secret, attachment: &Attachment| {
            let mut table = sessions.lock().map_err(|err| anyhow!("{err}"))?;
            table.release_stream(token, attachment.generation);
            let past_grace = Instant::now() + HTTP_SESSION_GRACE + Duration::from_secs(1);

            anyhow::Ok(table.take_expired(past_grace).len())
        };

        assert_eq!(count(&shared)?, Some(2));
        assert_eq!(count(&other)?, Some(1));

        // One of two sessions sharing the binding goes away: the binding stays.
        assert_eq!(reap(&first, &first_attachment)?, 1);
        assert_eq!(count(&shared)?, Some(1));
        assert_eq!(live(&shared)?, Some(shared.clone()));

        // The last one goes away: the binding is dead and its entry is gone.
        assert_eq!(reap(&second, &second_attachment)?, 1);
        assert_eq!(count(&shared)?, None);
        assert_eq!(live(&shared)?, None);
        assert_eq!(live(&other)?, Some(other.clone()));

        Ok(())
    }

    /// Registers a session on `mount`; an error means the mount is at its cap.
    fn mint_on(
        sessions: &Sessions,
        mount: &str,
        owner: Sri,
        presented: &[String],
    ) -> anyhow::Result<(Secret, Secret, Attachment)> {
        let registered = register(
            sessions,
            Uuid::new_v4(),
            Gen::from_parts(1, 1),
            presented,
            mount,
            owner,
        )
        .ok_or_else(|| anyhow!("mount at its cap"))?;

        Ok((registered.token, registered.binding, registered.attachment))
    }

    /// A session with its first stream and the stream that then took it over.
    fn attached_pair() -> anyhow::Result<(Sessions, Secret, Attachment, Attachment)> {
        let owner = owner()?;
        let sessions = Sessions::default();
        let (token, binding, first) = mint_on(&sessions, "/chat", owner, &[])?;
        let (_, _, second) = attach_stream(
            &sessions,
            token.expose(),
            &[binding.expose().to_owned()],
            "/chat",
            owner,
        )
        .ok_or_else(|| anyhow!("attach refused"))?;

        Ok((sessions, token, first, second))
    }

    fn owner() -> anyhow::Result<Sri> {
        Sri::of_path("chat-owner").map_err(|err| anyhow!("{err}"))
    }

    fn state(attached: bool, deadline: Instant, mount: &str, owner: Sri) -> SessionState {
        SessionState {
            attached,
            stream: watch::Sender::new(1),
            lease: Arc::default(),
            event_ids: Arc::new(AtomicU64::new(1)),
            deadline,
            gen_id: Gen::from_parts(1, 1),
            sri: Uuid::new_v4(),
            mount: mount.to_owned(),
            owner,
            binding: Secret::random(),
        }
    }
}
