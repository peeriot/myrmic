use std::time::Duration;

use super::Plugin;
use crate::plugins::MyrmicCtx;
use cell_protocol::node_tags::LiveTags;
use cell_protocol::replication::{
    CUSTODY_TABLE, CustodyRow, REPLICATION_TABLE, ReplicaEntry, ReplicaSelector, replication_scope,
    runtime_tag,
};
use db_client::application::Application;
use db_client::v1::Client;
use db_commons::models::events::TableEvent;
use db_commons::models::{self, Scope, Subject};
use test_framework::{wait_for_value, wait_until};

mod handoff_timing;
mod partition;
#[cfg(feature = "test-hooks")]
mod replication_delay;
mod replication_speed;

const TABLE: &str = "letters";

async fn open_session() -> zenoh::Session {
    open_session_with(|_| {}).await
}

/// Multicast scouting is off, so a node only ever sees the peers a test wires
/// it to through `configure`.
async fn open_session_with(configure: impl FnOnce(&mut zenoh::Config)) -> zenoh::Session {
    let mut config = zenoh::Config::default();
    config
        .insert_json5("timestamping/enabled", "{ peer: true }")
        .unwrap();
    config
        .insert_json5("scouting/multicast/enabled", "false")
        .unwrap();
    configure(&mut config);

    zenoh::open(config).await.expect("unable to open session")
}

/// Two nodes connected over loopback — the first listens, the second connects
/// to it — so a test can watch one node's view of the other.
async fn start_connected_pair() -> (
    (zenoh::Session, swarm_api::DropSender),
    (zenoh::Session, swarm_api::DropSender),
) {
    start_connected_pair_with(&Default::default()).await
}

/// [`start_connected_pair`], both nodes running `config`.
async fn start_connected_pair_with(
    config: &super::config::Config,
) -> (
    (zenoh::Session, swarm_api::DropSender),
    (zenoh::Session, swarm_api::DropSender),
) {
    // Bound and released to find a free port; a bind racing another process
    // for it is accepted for a test.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .expect("unable to bind a loopback port")
        .local_addr()
        .expect("no local address")
        .port();
    let endpoints = format!(r#"["tcp/127.0.0.1:{port}"]"#);

    let listener = start_node_on(
        |zenoh| {
            zenoh.insert_json5("listen/endpoints", &endpoints).unwrap();
        },
        config.clone(),
    )
    .await;
    let connector = start_node_on(
        |zenoh| {
            zenoh.insert_json5("connect/endpoints", &endpoints).unwrap();
        },
        config.clone(),
    )
    .await;

    (listener, connector)
}

/// This node's id as the store keys peers.
fn node_id(session: &zenoh::Session) -> models::NodeId {
    let id: uhlc::ID = session.zid().into();
    id.to_le_bytes()
}

/// A plugin context for one node, tagged the way the host tags it at boot —
/// tests pin replicas by runtime tag, which lives in that set.
fn ctx(
    session: &zenoh::Session,
    drop_rx: swarm_api::DropNotifier,
    ready: swarm_api::Ready,
) -> MyrmicCtx {
    let tags = LiveTags::new(crate::node_tags::effective_at_boot(session, &[]));

    MyrmicCtx::new(
        session.clone(),
        tokio::runtime::Handle::current(),
        Default::default(),
        tags,
        drop_rx,
        ready,
    )
}

/// Runs the plugin's `main` as a task and returns once it signalled ready.
async fn boot(
    session: &zenoh::Session,
    drop_rx: swarm_api::DropNotifier,
    config: super::config::Config,
) {
    let ready = swarm_api::Ready::default();

    Plugin::run_until_ready(ctx(session, drop_rx, ready.clone()), ready, config).await;
}

async fn start_node() -> (zenoh::Session, swarm_api::DropSender) {
    start_node_on(|_| {}, Default::default()).await
}

/// [`start_node`] running `config`, on a session configured by `configure`.
async fn start_node_on(
    configure: impl FnOnce(&mut zenoh::Config),
    config: super::config::Config,
) -> (zenoh::Session, swarm_api::DropSender) {
    let session = open_session_with(configure).await;

    let (drop_tx, drop_rx) = flume::bounded(1);

    boot(&session, drop_rx, config).await;

    (session, drop_tx)
}

/// Like [`start_node`], but with a short offload-escalation timeout so a test
/// can observe an uncovered offloader escalating to a replica without waiting
/// out the production default.
async fn start_node_with_escalation(
    escalation: Duration,
) -> (zenoh::Session, swarm_api::DropSender) {
    let session = open_session().await;

    let (drop_tx, drop_rx) = flume::bounded(1);

    let config = super::config::Config {
        store: super::config::StoreConfig {
            offload_escalation_timeout: Some(escalation),
            ..Default::default()
        },
        ..Default::default()
    };

    boot(&session, drop_rx, config).await;

    (session, drop_tx)
}

async fn read_row(client: &Client, table: &str, key: &str) -> Option<Vec<u8>> {
    let tx = client
        .send(models::tx_begin::Request::default())
        .await
        .expect("send failed")
        .expect("tx begin failed");

    let row = client
        .send(models::tb_get::Request {
            id: tx.id,
            op: models::tb_get::Op {
                scope: replication_scope(),
                table: table.into(),
                eid: key.as_bytes().to_vec(),
            },
        })
        .await
        .expect("send failed")
        .expect("get failed");

    client
        .send(models::tx_rollback::Request { id: tx.id })
        .await
        .expect("send failed")
        .expect("rollback failed");

    row.value
}

async fn read_replica_entry(client: &Client, key: &str) -> Option<ReplicaEntry> {
    read_row(client, REPLICATION_TABLE, key)
        .await
        .and_then(|value| postcard::from_bytes::<ReplicaEntry>(&value).ok())
}

async fn read_custody_row(client: &Client, key: &str) -> Option<CustodyRow> {
    read_row(client, CUSTODY_TABLE, key)
        .await
        .and_then(|value| postcard::from_bytes::<CustodyRow>(&value).ok())
}

/// This node's custody-row key for `scope`.
fn custody_key(session: &zenoh::Session, scope: &Scope) -> String {
    let id: uhlc::ID = session.zid().into();
    CustodyRow::new(scope.clone(), id.to_le_bytes()).key()
}

fn scope() -> Scope {
    Scope::new("testing", "events", "public")
}

async fn insert_one(client: &Client, tx_id: models::TxId, scope: &Scope) {
    client
        .send(models::tb_insert::Request {
            id: tx_id,
            op: models::tb_insert::Op {
                scope: scope.clone(),
                table: TABLE.into(),
                eid: None,
                value: b"a".to_vec(),
            },
        })
        .await
        .expect("send failed")
        .expect("insert failed");
}

#[tokio::test(flavor = "multi_thread")]
async fn commit_publishes_insert_event() {
    let (session, _drop_tx) = start_node().await;
    let client = Client::new(&session);

    let (events_tx, events_rx) = flume::unbounded();
    let _sub = client
        .subscribe(Subject::Scope(scope()), TABLE, move |notification| {
            let _ = events_tx.send(notification);
        })
        .await
        .expect("unable to subscribe");

    let tx = client
        .send(models::tx_begin::Request::default())
        .await
        .expect("send failed")
        .expect("tx begin failed");

    insert_one(&client, tx.id, &scope()).await;
    insert_one(&client, tx.id, &scope()).await;

    client
        .send(models::tx_commit::Request { id: tx.id })
        .await
        .expect("send failed")
        .expect("commit failed");

    let notification = tokio::time::timeout(Duration::from_secs(10), events_rx.recv_async())
        .await
        .expect("no event within 10s")
        .expect("event channel closed");

    assert_eq!(notification.scope, scope());
    assert_eq!(notification.table, TABLE);

    assert!(matches!(notification.event, TableEvent::Inserted(_)));

    // Both inserts landed in one commit, so there is exactly one poke.
    let extra = tokio::time::timeout(Duration::from_millis(500), events_rx.recv_async()).await;
    assert!(
        extra.is_err(),
        "expected a single event per table per commit"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn commit_publishes_a_key_event() {
    let (session, _drop_tx) = start_node().await;
    let client = Client::new(&session);

    let (events_tx, events_rx) = flume::unbounded();
    let _sub = client
        .subscribe(
            Subject::Scope(scope()),
            models::events::KEY_EVENTS,
            move |notification| {
                if events_tx.send(notification).is_err() {
                    // the test has stopped listening
                }
            },
        )
        .await
        .expect("unable to subscribe");

    let tx = client
        .send(models::tx_begin::Request::default())
        .await
        .expect("send failed")
        .expect("tx begin failed");

    for key in ["a", "b"] {
        client
            .send(models::key_put::Request {
                id: tx.id,
                op: models::key_put::Op {
                    scope: scope(),
                    key: String::from(key),
                    value: b"1".to_vec(),
                },
            })
            .await
            .expect("send failed")
            .expect("put failed");
    }

    client
        .send(models::tx_commit::Request { id: tx.id })
        .await
        .expect("send failed")
        .expect("commit failed");

    let notification = tokio::time::timeout(Duration::from_secs(10), events_rx.recv_async())
        .await
        .expect("no event within 10s")
        .expect("event channel closed");

    assert_eq!(notification.scope, scope());
    assert_eq!(notification.table, models::events::KEY_EVENTS);
    assert!(matches!(notification.event, TableEvent::Inserted(_)));

    // Both puts landed in one commit, so there is exactly one poke.
    let extra = tokio::time::timeout(Duration::from_millis(500), events_rx.recv_async()).await;
    assert!(
        extra.is_err(),
        "expected a single key event per scope per commit"
    );
}

/// Configures a replication set pinning `subject` to the node (via its runtime
/// tag), so a locate queryable covering it is declared (a routed `tx_begin`
/// finds a holder via locate over replicating nodes). The watcher applies the
/// entry asynchronously — callers needing a holder poll via [`locate_eventually`].
async fn replicate(client: &Client, session: &zenoh::Session, subject: Subject) {
    let selector = ReplicaSelector::Subject(subject);
    let label = selector.to_string();
    let entry = ReplicaEntry::new(selector, vec![runtime_tag(session.zid().into())], &label);

    let tx = client
        .send(models::tx_begin::Request::default())
        .await
        .expect("send failed")
        .expect("tx begin failed");

    client
        .send(models::tb_insert::Request {
            id: tx.id,
            op: models::tb_insert::Op {
                scope: replication_scope(),
                table: REPLICATION_TABLE.into(),
                eid: Some(entry.key().into_bytes()),
                value: postcard::to_allocvec(&entry).expect("entry should serialise"),
            },
        })
        .await
        .expect("send failed")
        .expect("insert failed");

    client
        .send(models::tx_commit::Request { id: tx.id })
        .await
        .expect("send failed")
        .expect("commit failed");
}

/// Configures `scope` onto exactly the nodes behind `sessions`.
async fn replicate_onto(client: &Client, scope: &Scope, sessions: &[&zenoh::Session]) {
    let selector = ReplicaSelector::Subject(Subject::Scope(scope.clone()));
    let label = selector.to_string();
    let tags = sessions
        .iter()
        .map(|session| runtime_tag(session.zid().into()))
        .collect();
    let entry = ReplicaEntry::new(selector, tags, &label);
    let value = postcard::to_allocvec(&entry).expect("entry should serialise");

    client
        .write_tx_in(replication_scope(), async move |client, tx_id| {
            client
                .send(models::tb_insert::Request {
                    id: tx_id,
                    op: models::tb_insert::Op {
                        scope: replication_scope(),
                        table: REPLICATION_TABLE.into(),
                        eid: Some(entry.key().into_bytes()),
                        value,
                    },
                })
                .await?
                .map_err(|err| format!("insert failed: {}", err.message))?;
            Ok(())
        })
        .await
        .expect("unable to write the replication entry");
}

/// The nodes that hold `version` of `scope` right now.
async fn holding(
    replica: &db_client::replica_v1::Client,
    scope: &Scope,
    version: models::Version,
) -> Vec<models::NodeId> {
    replica
        .locate(scope, Some(version))
        .await
        .map(|holders| holders.into_iter().map(|holder| holder.id).collect())
        .unwrap_or_default()
}

/// Polls locate until a holder of `scope` at `min_version` answers, so a test
/// only proceeds once the replication watcher has applied the configuration.
async fn locate_eventually(
    replica: &db_client::replica_v1::Client,
    scope: &Scope,
    min_version: Option<models::Version>,
) -> anyhow::Result<Vec<db_client::replica_v1::Located>> {
    let holders = wait_for_value! { what: "a replicating holder to answer";
        let holders = replica
            .locate(scope, min_version)
            .await
            .map_err(|err| anyhow::anyhow!("locate failed: {err}"))?;
        (!holders.is_empty()).then_some(holders)
    }?;
    Ok(holders)
}

async fn commit_and_await_version(
    client: &Client,
    events_rx: &flume::Receiver<models::events::Notification>,
) -> models::Version {
    let tx = client
        .send(models::tx_begin::Request::default())
        .await
        .expect("send failed")
        .expect("tx begin failed");

    insert_one(client, tx.id, &scope()).await;

    client
        .send(models::tx_commit::Request { id: tx.id })
        .await
        .expect("send failed")
        .expect("commit failed");

    let notification = tokio::time::timeout(Duration::from_secs(10), events_rx.recv_async())
        .await
        .expect("no event within 10s")
        .expect("event channel closed");

    notification.version()
}

#[tokio::test(flavor = "multi_thread")]
async fn locate_finds_a_replicating_holder_at_version() -> anyhow::Result<()> {
    let (session, _drop_tx) = start_node().await;
    let client = Client::new(&session);

    replicate(&client, &session, Subject::Scope(scope())).await;

    let (events_tx, events_rx) = flume::unbounded();
    let _sub = client
        .subscribe(Subject::Scope(scope()), TABLE, move |notification| {
            let _ = events_tx.send(notification);
        })
        .await
        .expect("unable to subscribe");

    let version = commit_and_await_version(&client, &events_rx).await;

    let replica = db_client::replica_v1::Client::new(&session, &Subject::Scope(scope()))
        .expect("unable to create replica client");

    // At the head version, the sole replicating node answers.
    let holders = locate_eventually(&replica, &scope(), Some(version)).await?;
    assert_eq!(holders.len(), 1, "the replicating holder should answer");
    assert!(holders[0].head >= version);

    // Far past the head, nobody is caught up, so nobody answers.
    let unreached = replica
        .locate(&scope(), Some(version + (1 << 40)))
        .await
        .expect("locate failed");
    assert!(
        unreached.is_empty(),
        "no node should claim a version it has not reached"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn locate_hears_a_replica_holding_no_data() -> anyhow::Result<()> {
    let (session, _drop_tx) = start_node().await;
    let client = Client::new(&session);

    replicate(&client, &session, Subject::Scope(scope())).await;

    // Nothing was ever committed to the scope. The configured replica still
    // answers (at head 0), so a first write routes to it instead of falling
    // back and promoting some unrelated node.
    let replica = db_client::replica_v1::Client::new(&session, &Subject::Scope(scope()))
        .expect("unable to create replica client");

    let holders = locate_eventually(&replica, &scope(), None).await?;
    assert_eq!(holders.len(), 1, "the empty replica should answer");
    assert_eq!(holders[0].head, 0, "an empty replica has no head yet");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn tx_begin_resumes_from_an_event_version() -> anyhow::Result<()> {
    let (session, _drop_tx) = start_node().await;
    let client = Client::new(&session);

    replicate(
        &client,
        &session,
        Subject::Namespace(String::from("testing")),
    )
    .await;

    let (events_tx, events_rx) = flume::unbounded();
    let _sub = client
        .subscribe(Subject::Scope(scope()), TABLE, move |notification| {
            let _ = events_tx.send(notification);
        })
        .await
        .expect("unable to subscribe");

    let version = commit_and_await_version(&client, &events_rx).await;

    // Wait until the node answers locate for the scope at the version, so the
    // routed_at below deterministically finds it.
    let replica = db_client::replica_v1::Client::new(&session, &Subject::Scope(scope()))
        .expect("unable to create replica client");
    locate_eventually(&replica, &scope(), Some(version)).await?;

    // A replicating node holds the scope at the version, so the resumed tx begins.
    let resumed = client
        .send(models::tx_begin::Request::routed_at(scope(), version))
        .await
        .expect("send failed")
        .expect("resumed tx begin failed");

    client
        .send(models::tx_rollback::Request { id: resumed.id })
        .await
        .expect("send failed")
        .expect("rollback failed");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn tx_begin_rejects_a_version_no_node_has_reached() {
    let (session, _drop_tx) = start_node().await;
    let client = Client::new(&session);

    replicate(
        &client,
        &session,
        Subject::Namespace(String::from("testing")),
    )
    .await;

    let (events_tx, events_rx) = flume::unbounded();
    let _sub = client
        .subscribe(Subject::Scope(scope()), TABLE, move |notification| {
            let _ = events_tx.send(notification);
        })
        .await
        .expect("unable to subscribe");

    let version = commit_and_await_version(&client, &events_rx).await;

    // A version far past what the (only) node has committed cannot be served.
    let result = client
        .send(models::tx_begin::Request::routed_at(
            scope(),
            version + (1 << 40),
        ))
        .await
        .expect("send failed");

    assert!(
        result.is_err(),
        "tx_begin must reject a version no node has reached"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_routed_fallback_makes_the_scope_locatable() -> anyhow::Result<()> {
    let (session, _drop_tx) = start_node().await;
    let client = Client::new(&session);

    // Nothing replicates the scope, so the routed begin falls back to this node.
    let tx = client
        .send(models::tx_begin::Request::routed(scope()))
        .await
        .expect("send failed")
        .expect("tx begin failed");

    client
        .send(models::tx_rollback::Request { id: tx.id })
        .await
        .expect("send failed")
        .expect("rollback failed");

    // The fallback holds the scope as a findable provisional offloader, so it
    // answers locate — no durable promotion on a single miss.
    let replica = db_client::replica_v1::Client::new(&session, &Subject::Scope(scope()))
        .expect("unable to create replica client");
    let holders = locate_eventually(&replica, &scope(), None).await?;
    assert!(
        matches!(holders[0].state, models::locate::HolderState::Draining),
        "a fallback sink answers locate as draining, so writes prefer real replicas",
    );
    Ok(())
}

/// Escalates an uncovered fallback: a routed write begins (and rolls back) on
/// a node nothing replicates the scope on, then the provisional offloader
/// promotes itself once the (shortened) escalation window lapses.
async fn escalate(session: &zenoh::Session, client: &Client) -> anyhow::Result<()> {
    let tx = client
        .send(models::tx_begin::Request::routed(scope()))
        .await
        .expect("send failed")
        .expect("tx begin failed");

    client
        .send(models::tx_rollback::Request { id: tx.id })
        .await
        .expect("send failed")
        .expect("rollback failed");

    let key = custody_key(session, &scope());

    anyhow::ensure!(
        wait_until! { read_custody_row(client, &key).await.is_some() },
        "an uncovered offloader must escalate to a custody-backed replica",
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_uncovered_fallback_escalates_to_a_custody_row() -> anyhow::Result<()> {
    // A short escalation window so the uncovered offloader promotes itself
    // within the test rather than after the production default.
    let (session, _drop_tx) = start_node_with_escalation(Duration::from_millis(300)).await;
    let client = Client::new(&session);

    // Nothing replicates the scope, so the routed begin falls back here, is
    // held as a provisional offloader, and escalates into a custody row.
    escalate(&session, &client).await?;

    // Intent stays human-only: promotion must not touch the configured sets.
    let entry_key = ReplicaSelector::Subject(Subject::Scope(scope())).to_string();
    assert!(
        read_replica_entry(&client, &entry_key).await.is_none(),
        "promotion must never write into the configured replication sets",
    );

    // The promoted node is a full replica in every functional sense.
    let replica = db_client::replica_v1::Client::new(&session, &Subject::Scope(scope()))
        .expect("unable to create replica client");
    let holders = locate_eventually(&replica, &scope(), None).await?;
    assert!(
        matches!(holders[0].state, models::locate::HolderState::Replica),
        "a promoted custodian answers locate as a replica",
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pinned_custodian_deletes_its_own_row() -> anyhow::Result<()> {
    let (session, _drop_tx) = start_node_with_escalation(Duration::from_millis(300)).await;
    let client = Client::new(&session);

    escalate(&session, &client).await?;

    // A human pins the scope to this node: the provisional sees itself
    // configured and converts, deleting its own custody row. Replication
    // continues under the configured entry.
    replicate(&client, &session, Subject::Scope(scope())).await;

    let key = custody_key(&session, &scope());
    assert!(
        wait_until! { read_custody_row(&client, &key).await.is_none() },
        "a pinned custodian must delete its own custody row",
    );

    let replica = db_client::replica_v1::Client::new(&session, &Subject::Scope(scope()))
        .expect("unable to create replica client");
    let holders = locate_eventually(&replica, &scope(), None).await?;
    assert!(
        matches!(holders[0].state, models::locate::HolderState::Replica),
        "the converted node keeps replicating under the configured entry",
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_routed_read_fallback_leaves_no_trace() {
    // Short escalation window: were a read fallback wrongly held like a write
    // sink, it would escalate within the test and the assertions would see it.
    let (session, _drop_tx) = start_node_with_escalation(Duration::from_millis(300)).await;
    let client = Client::new(&session);

    // Nothing replicates the scope; the routed read falls back to this node.
    client
        .read_tx_in(scope(), async |_, _| Ok(()))
        .await
        .expect("routed read failed");

    // Past the escalation window: a read that located nobody must not have
    // made this node hold the scope, let alone promote itself for it.
    tokio::time::sleep(Duration::from_millis(1500)).await;

    let replica = db_client::replica_v1::Client::new(&session, &Subject::Scope(scope()))
        .expect("unable to create replica client");
    let holders = replica.locate(&scope(), None).await.expect("locate failed");
    assert!(
        holders.is_empty(),
        "a read fallback must not make the scope locatable",
    );

    let key = custody_key(&session, &scope());
    assert!(
        read_custody_row(&client, &key).await.is_none(),
        "a read fallback must not escalate into custody",
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rolled_back_routed_write_leaves_no_trace() {
    let (session, _drop_tx) = start_node_with_escalation(Duration::from_millis(300)).await;
    let client = Client::new(&session);

    client
        .send(models::tx_apply::Request {
            target: models::tx_apply::Target::New {
                constraint: models::tx_begin::Constraint::Routed(scope()),
                access: models::tx_begin::Access::Write,
                retention_period: None,
            },
            ops: vec![append(b"1", b"a")],
            finish: models::tx_apply::Finish::Rollback,
        })
        .await
        .expect("send failed")
        .expect("apply failed");

    // Past the escalation window: nothing landed, so nothing is held.
    tokio::time::sleep(Duration::from_millis(1500)).await;

    let replica = db_client::replica_v1::Client::new(&session, &Subject::Scope(scope()))
        .expect("unable to create replica client");
    let holders = replica.locate(&scope(), None).await.expect("locate failed");
    assert!(
        holders.is_empty(),
        "a rolled-back write must not make the scope locatable",
    );

    let key = custody_key(&session, &scope());
    assert!(
        read_custody_row(&client, &key).await.is_none(),
        "a rolled-back write must not escalate into custody",
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_commit_to_an_unreplicated_scope_starts_offloading() {
    let (session, _drop_tx) = start_node().await;
    let client = Client::new(&session);

    // Watch the scope's replica channel raw: the replica client filters out
    // its own session's messages, and the node under test shares this one.
    let s = scope();
    let ke =
        db_commons::topics::replica::format_replica(&s.namespace, &s.database, &s.schema, "*", "*");

    let (announce_tx, announce_rx) = flume::unbounded();
    let _sub = session
        .declare_subscriber(ke)
        .callback(move |sample| {
            let payload = sample.payload().to_bytes();
            if let Ok(models::ReplicaMessage::Announce(announce)) = postcard::from_bytes(&payload) {
                let _ = announce_tx.send(announce);
            }
        })
        .await
        .expect("unable to subscribe to the replica channel");

    // An unconstrained commit: nothing was located or promoted, so the data
    // lands on a node that does not replicate its scope.
    let tx = client
        .send(models::tx_begin::Request::default())
        .await
        .expect("send failed")
        .expect("tx begin failed");

    insert_one(&client, tx.id, &scope()).await;

    client
        .send(models::tx_commit::Request { id: tx.id })
        .await
        .expect("send failed")
        .expect("commit failed");

    // The node must offer the stray data up so a replica can pull it off.
    loop {
        let announce = tokio::time::timeout(Duration::from_secs(10), announce_rx.recv_async())
            .await
            .expect("no offload announce within 10s")
            .expect("announce channel closed");

        if announce.known.contains_key(&scope()) {
            break;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn dropping_replication_stops_locate_and_starts_offloading() -> anyhow::Result<()> {
    let (session, _drop_tx) = start_node().await;
    let client = Client::new(&session);

    replicate(&client, &session, Subject::Scope(scope())).await;

    let (events_tx, events_rx) = flume::unbounded();
    let _sub = client
        .subscribe(Subject::Scope(scope()), TABLE, move |notification| {
            let _ = events_tx.send(notification);
        })
        .await
        .expect("unable to subscribe");

    // Replicating before the commit: a commit landing first would start a
    // stray drain of its own, still running when the replica is dropped.
    let replica = db_client::replica_v1::Client::new(&session, &Subject::Scope(scope()))
        .expect("unable to create replica client");
    locate_eventually(&replica, &scope(), None).await?;

    commit_and_await_version(&client, &events_rx).await;

    // Watch the scope's replica channel raw, as in the offload test above.
    let s = scope();
    let ke =
        db_commons::topics::replica::format_replica(&s.namespace, &s.database, &s.schema, "*", "*");

    let (announce_tx, announce_rx) = flume::unbounded();
    let _raw = session
        .declare_subscriber(ke)
        .callback(move |sample| {
            let payload = sample.payload().to_bytes();
            if let Ok(models::ReplicaMessage::Announce(announce)) = postcard::from_bytes(&payload) {
                let _ = announce_tx.send(announce);
            }
        })
        .await
        .expect("unable to subscribe to the replica channel");

    // Drop this node from the entry by re-tagging it to nobody. An insert
    // wakes the watcher via the table event; a delete would wait out the poll.
    let selector = ReplicaSelector::Subject(Subject::Scope(scope()));
    let label = selector.to_string();
    let entry = ReplicaEntry::new(selector, vec![String::from("tag:nobody")], &label);

    let tx = client
        .send(models::tx_begin::Request::default())
        .await
        .expect("send failed")
        .expect("tx begin failed");

    client
        .send(models::tb_insert::Request {
            id: tx.id,
            op: models::tb_insert::Op {
                scope: replication_scope(),
                table: REPLICATION_TABLE.into(),
                eid: Some(entry.key().into_bytes()),
                value: postcard::to_allocvec(&entry).expect("entry should serialise"),
            },
        })
        .await
        .expect("send failed")
        .expect("insert failed");

    client
        .send(models::tx_commit::Request { id: tx.id })
        .await
        .expect("send failed")
        .expect("commit failed");

    // The replicator winds down, but the full copy stays findable as a drain
    // until a successor holds it — never as a replica, so writes pass it by.
    assert!(
        wait_until! {
            matches!(
                replica.locate(&scope(), None).await.expect("locate failed").as_slice(),
                [holder] if matches!(holder.state, models::locate::HolderState::Draining)
            )
        },
        "a dropped replica must answer locate as a drain, not a replica"
    );

    // The data it still holds is offered up for the remaining replicas to
    // pull. A stopped replicator can have at most one announce in flight, so
    // a second one proves an offloader is running.
    announce_rx.drain();
    let mut announces = 0;
    while announces < 2 {
        let announce = tokio::time::timeout(Duration::from_secs(10), announce_rx.recv_async())
            .await
            .expect("no offload announce within 10s")
            .expect("announce channel closed");

        if announce.known.contains_key(&scope()) {
            announces += 1;
        }
    }
    Ok(())
}

/// Rows committed before a node replicates their scope start a hidden drain,
/// which only stands down on its next tick. A replica dropped inside that
/// window must still leave its full copy findable.
#[tokio::test(flavor = "multi_thread")]
async fn a_replica_dropped_beside_a_leftover_hidden_drain_stays_findable() -> anyhow::Result<()> {
    let (session, _drop_tx) = start_node().await;
    let client = Client::new(&session);

    let tx = client
        .send(models::tx_begin::Request::default())
        .await
        .expect("send failed")
        .expect("tx begin failed");
    insert_one(&client, tx.id, &scope()).await;
    client
        .send(models::tx_commit::Request { id: tx.id })
        .await
        .expect("send failed")
        .expect("commit failed");

    replicate(&client, &session, Subject::Scope(scope())).await;
    let replica = db_client::replica_v1::Client::new(&session, &Subject::Scope(scope()))
        .expect("unable to create replica client");
    locate_eventually(&replica, &scope(), None).await?;

    // Dropped straight away, while the stray drain is likely still running.
    let selector = ReplicaSelector::Subject(Subject::Scope(scope()));
    let label = selector.to_string();
    let entry = ReplicaEntry::new(selector, vec![String::from("tag:nobody")], &label);
    let tx = client
        .send(models::tx_begin::Request::default())
        .await
        .expect("send failed")
        .expect("tx begin failed");
    client
        .send(models::tb_insert::Request {
            id: tx.id,
            op: models::tb_insert::Op {
                scope: replication_scope(),
                table: REPLICATION_TABLE.into(),
                eid: Some(entry.key().into_bytes()),
                value: postcard::to_allocvec(&entry).expect("entry should serialise"),
            },
        })
        .await
        .expect("send failed")
        .expect("insert failed");
    client
        .send(models::tx_commit::Request { id: tx.id })
        .await
        .expect("send failed")
        .expect("commit failed");

    assert!(
        wait_until! { timeout: 5 s;
            matches!(
                replica.locate(&scope(), None).await.expect("locate failed").as_slice(),
                [holder] if matches!(holder.state, models::locate::HolderState::Draining)
            )
        },
        "the dropped replica's copy must stay findable as a drain"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn rollback_publishes_nothing() {
    let (session, _drop_tx) = start_node().await;
    let client = Client::new(&session);

    let (events_tx, events_rx) = flume::unbounded();
    let _sub = client
        .subscribe(Subject::Scope(scope()), TABLE, move |notification| {
            let _ = events_tx.send(notification);
        })
        .await
        .expect("unable to subscribe");

    let tx = client
        .send(models::tx_begin::Request::default())
        .await
        .expect("send failed")
        .expect("tx begin failed");

    insert_one(&client, tx.id, &scope()).await;

    client
        .send(models::tx_rollback::Request { id: tx.id })
        .await
        .expect("send failed")
        .expect("rollback failed");

    let event = tokio::time::timeout(Duration::from_secs(1), events_rx.recv_async()).await;
    assert!(event.is_err(), "rollback must not publish events");
}

#[tokio::test(flavor = "multi_thread")]
async fn namespace_subject_hears_every_scope_underneath() {
    let (session, _drop_tx) = start_node().await;
    let client = Client::new(&session);

    let (events_tx, events_rx) = flume::unbounded();
    let _sub = client
        .subscribe(
            Subject::Namespace(String::from("testing")),
            TABLE,
            move |notification| {
                let _ = events_tx.send(notification);
            },
        )
        .await
        .expect("unable to subscribe");

    let other = Scope::new("testing", "other", "private");

    let tx = client
        .send(models::tx_begin::Request::default())
        .await
        .expect("send failed")
        .expect("tx begin failed");

    insert_one(&client, tx.id, &scope()).await;
    insert_one(&client, tx.id, &other).await;

    client
        .send(models::tx_commit::Request { id: tx.id })
        .await
        .expect("send failed")
        .expect("commit failed");

    let mut seen = vec![];
    for _ in 0..2 {
        let notification = tokio::time::timeout(Duration::from_secs(10), events_rx.recv_async())
            .await
            .expect("no event within 10s")
            .expect("event channel closed");

        assert_eq!(notification.table, TABLE);
        seen.push(notification.scope);
    }

    seen.sort_by(|a, b| a.database.cmp(&b.database));
    assert_eq!(seen, vec![Scope::new("testing", "events", "public"), other]);
}

/// Reads one row of the test scope's table back, in a throwaway transaction.
async fn read_letter(client: &Client, eid: &[u8]) -> Option<Vec<u8>> {
    let tx = client
        .send(models::tx_begin::Request::default())
        .await
        .expect("send failed")
        .expect("tx begin failed");

    let row = client
        .send(models::tb_get::Request {
            id: tx.id,
            op: models::tb_get::Op {
                scope: scope(),
                table: TABLE.into(),
                eid: eid.to_vec(),
            },
        })
        .await
        .expect("send failed")
        .expect("get failed");

    client
        .send(models::tx_rollback::Request { id: tx.id })
        .await
        .expect("send failed")
        .expect("rollback failed");

    row.value
}

#[tokio::test(flavor = "multi_thread")]
async fn application_commits_ops_in_one_round_trip_and_publishes_one_event() {
    let (session, _drop_tx) = start_node().await;
    let client = Client::new(&session);

    let (events_tx, events_rx) = flume::unbounded();
    let _sub = client
        .subscribe(Subject::Scope(scope()), TABLE, move |notification| {
            let _ = events_tx.send(notification);
        })
        .await
        .expect("unable to subscribe");

    client
        .send(models::tx_apply::Request::commit_new(
            models::tx_begin::Constraint::Routed(scope()),
            vec![append(b"1", b"a"), append(b"2", b"b")],
        ))
        .await
        .expect("send failed")
        .expect("apply failed");

    assert_eq!(
        read_letter(&client, b"1").await.as_deref(),
        Some(b"a".as_slice())
    );
    assert_eq!(
        read_letter(&client, b"2").await.as_deref(),
        Some(b"b".as_slice())
    );

    let notification = tokio::time::timeout(Duration::from_secs(10), events_rx.recv_async())
        .await
        .expect("no event within 10s")
        .expect("event channel closed");

    assert_eq!(notification.scope, scope());
    assert_eq!(notification.table, TABLE);
    assert!(matches!(notification.event, TableEvent::Inserted(_)));

    // Both inserts landed in one commit, so there is exactly one poke.
    let extra = tokio::time::timeout(Duration::from_millis(500), events_rx.recv_async()).await;
    assert!(
        extra.is_err(),
        "expected a single event per table per commit"
    );
}

/// A rolled-back application answers from what it applied — its own writes
/// included — and leaves nothing behind: no rows, no open transaction.
#[tokio::test(flavor = "multi_thread")]
async fn a_rolled_back_application_answers_and_keeps_nothing() {
    let (session, _drop_tx) = start_node().await;
    let client = Client::new(&session);

    client
        .send(models::tx_apply::Request::commit_new(
            models::tx_begin::Constraint::Routed(scope()),
            vec![append(b"1", b"a")],
        ))
        .await
        .expect("send failed")
        .expect("apply failed");

    let applied = client
        .send(models::tx_apply::Request {
            target: models::tx_apply::Target::New {
                constraint: models::tx_begin::Constraint::Routed(scope()),
                access: models::tx_begin::Access::Write,
                retention_period: None,
            },
            ops: vec![
                append(b"2", b"b"),
                models::TxOp::from(models::tb_count::Op {
                    scope: scope(),
                    table: TABLE.into(),
                }),
            ],
            finish: models::tx_apply::Finish::Rollback,
        })
        .await
        .expect("send failed")
        .expect("apply failed");
    assert!(applied.tx.is_none(), "nothing is left open to close");
    assert_eq!(applied.node, node_id(&session), "it says where it ran");
    let counted = applied
        .last
        .map(models::tb_count::Response::try_from)
        .expect("the count answered")
        .expect("a count response");
    assert_eq!(
        counted.count, 2,
        "the count sees the application's own write"
    );

    assert_eq!(
        read_letter(&client, b"2").await,
        None,
        "the write was rolled back"
    );
    assert_eq!(
        read_letter(&client, b"1").await.as_deref(),
        Some(b"a".as_slice()),
        "what was committed before is untouched"
    );
}

/// The tail rule end to end: deferred writes, a read that flushes them, then a
/// commit — all one transaction, and the read sees what has not committed yet.
#[tokio::test(flavor = "multi_thread")]
async fn a_kept_open_chain_reads_its_own_writes_and_commits_atomically() {
    let (session, _drop_tx) = start_node().await;
    let client = Client::new(&session);

    let opened = client
        .send(models::tx_apply::Request {
            target: models::tx_apply::Target::New {
                constraint: models::tx_begin::Constraint::Routed(scope()),
                access: models::tx_begin::Access::Write,
                retention_period: None,
            },
            ops: vec![append(b"1", b"a"), append(b"2", b"b")],
            finish: models::tx_apply::Finish::KeepOpen,
        })
        .await
        .expect("send failed")
        .expect("apply failed");

    let tx = opened.tx.expect("a kept-open application returns its tx");
    assert!(
        matches!(opened.last, Some(models::TxOpResponse::TbAppend(_))),
        "the reply carries the final op's response, whatever it is"
    );

    // Read-your-writes inside the chain, before anything committed.
    let read = client
        .send(models::tx_apply::Request {
            target: models::tx_apply::Target::Existing(tx),
            ops: vec![
                append(b"3", b"c"),
                models::TxOp::from(models::tb_count::Op {
                    scope: scope(),
                    table: TABLE.into(),
                }),
            ],
            finish: models::tx_apply::Finish::KeepOpen,
        })
        .await
        .expect("send failed")
        .expect("apply failed");

    let Some(models::TxOpResponse::TbCount(counted)) = read.last else {
        panic!("expected the tail count back");
    };
    assert_eq!(
        counted.count, 3,
        "the chain sees its own uncommitted writes"
    );

    // Nothing is visible outside the transaction until it commits.
    assert!(read_letter(&client, b"1").await.is_none());

    client
        .send(models::tx_apply::Request {
            target: models::tx_apply::Target::Existing(tx),
            ops: vec![],
            finish: models::tx_apply::Finish::Commit,
        })
        .await
        .expect("send failed")
        .expect("commit failed");

    for (eid, value) in [(b"1", b"a"), (b"2", b"b"), (b"3", b"c")] {
        assert_eq!(
            read_letter(&client, eid).await.as_deref(),
            Some(value.as_slice()),
            "every op in the chain committed together"
        );
    }
}

/// A failed op takes the whole transaction with it — there are no savepoints,
/// so a chain cannot be left half applied.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_op_rolls_back_the_whole_chain() {
    let (session, _drop_tx) = start_node().await;
    let client = Client::new(&session);

    let opened = client
        .send(models::tx_apply::Request {
            target: models::tx_apply::Target::New {
                constraint: models::tx_begin::Constraint::Routed(scope()),
                access: models::tx_begin::Access::Write,
                retention_period: None,
            },
            ops: vec![append(b"1", b"a")],
            finish: models::tx_apply::Finish::KeepOpen,
        })
        .await
        .expect("send failed")
        .expect("apply failed");

    let tx = opened.tx.expect("a kept-open application returns its tx");

    // A malformed SPARQL update is refused by the store, mid-batch.
    let err = client
        .send(models::tx_apply::Request {
            target: models::tx_apply::Target::Existing(tx),
            ops: vec![
                append(b"2", b"b"),
                models::TxOp::from(models::sem_update::Op {
                    scope: scope(),
                    query: String::from("this is not sparql"),
                    base_iri: None,
                }),
                append(b"3", b"c"),
            ],
            finish: models::tx_apply::Finish::Commit,
        })
        .await
        .expect("send failed")
        .expect_err("a malformed update must fail the application");

    assert_eq!(err.index, Some(1), "the error names the op that failed");

    // The transaction is gone, so a later application against it is refused.
    let orphaned = client
        .send(models::tx_apply::Request {
            target: models::tx_apply::Target::Existing(tx),
            ops: vec![append(b"4", b"d")],
            finish: models::tx_apply::Finish::Commit,
        })
        .await
        .expect("send failed");
    assert!(
        orphaned.is_err(),
        "the transaction was rolled back and unregistered"
    );

    for eid in [b"1", b"2", b"3"] {
        assert!(
            read_letter(&client, eid).await.is_none(),
            "no op of a rolled-back chain survives"
        );
    }
}

/// One application may write several scopes; each committed scope pokes its own
/// subscribers exactly once.
#[tokio::test(flavor = "multi_thread")]
async fn one_application_writes_several_scopes() {
    let (session, _drop_tx) = start_node().await;
    let client = Client::new(&session);
    let other = Scope::new("testing", "events-other", "public");

    let (events_tx, events_rx) = flume::unbounded();
    let _sub = client
        .subscribe(
            Subject::Database("testing".into(), "events".into()),
            TABLE,
            {
                let events_tx = events_tx.clone();
                move |notification| {
                    let _ = events_tx.send(notification);
                }
            },
        )
        .await
        .expect("unable to subscribe");
    let _other_sub = client
        .subscribe(
            Subject::Database("testing".into(), "events-other".into()),
            TABLE,
            move |notification| {
                let _ = events_tx.send(notification);
            },
        )
        .await
        .expect("unable to subscribe");

    client
        .send(models::tx_apply::Request::commit_new(
            models::tx_begin::Constraint::Routed(scope()),
            vec![
                append(b"1", b"a"),
                models::TxOp::from(models::tb_append::Op {
                    scope: other.clone(),
                    table: TABLE.into(),
                    eid: Some(b"1".to_vec()),
                    value: b"z".to_vec(),
                }),
            ],
        ))
        .await
        .expect("send failed")
        .expect("apply failed");

    let mut seen = vec![];
    for _ in 0..2 {
        let notification = tokio::time::timeout(Duration::from_secs(10), events_rx.recv_async())
            .await
            .expect("no event within 10s")
            .expect("event channel closed");

        assert_eq!(notification.table, TABLE);
        seen.push(notification.scope);
    }

    seen.sort_by(|a, b| a.database.cmp(&b.database));
    assert_eq!(seen, vec![scope(), other]);
}

/// The client-side builder: deferred writes cost nothing until something needs
/// a value or the transaction commits.
#[tokio::test(flavor = "multi_thread")]
async fn an_application_defers_writes_until_it_commits() {
    let (session, _drop_tx) = start_node().await;
    let client = Client::new(&session);

    let mut application = Application::routed(Client::new(&session), scope());

    application
        .defer(models::tb_append::Op {
            scope: scope(),
            table: TABLE.into(),
            eid: Some(b"1".to_vec()),
            value: b"a".to_vec(),
        })
        .expect("defer failed");
    application
        .defer(models::tb_delete::Op {
            scope: scope(),
            table: TABLE.into(),
            eid: b"absent".to_vec(),
        })
        .expect("defer failed");

    // Nothing has been sent, so there is no transaction yet.
    assert!(application.tx().is_none(), "deferring opens no transaction");

    application.commit().await.expect("commit failed");

    assert_eq!(
        read_letter(&client, b"1").await.as_deref(),
        Some(b"a".as_slice())
    );
}

/// A read flushes what was deferred before it, in order, and sees it.
#[tokio::test(flavor = "multi_thread")]
async fn an_application_flushes_deferred_writes_before_a_read() {
    let (session, _drop_tx) = start_node().await;
    let client = Client::new(&session);

    let mut application = Application::routed(Client::new(&session), scope());

    application
        .defer(models::tb_append::Op {
            scope: scope(),
            table: TABLE.into(),
            eid: Some(b"1".to_vec()),
            value: b"a".to_vec(),
        })
        .expect("defer failed");

    let got = application
        .apply(models::tb_get::Op {
            scope: scope(),
            table: TABLE.into(),
            eid: b"1".to_vec(),
        })
        .await
        .expect("read failed");

    assert_eq!(
        got.value.as_deref(),
        Some(b"a".as_slice()),
        "the read sees the write deferred before it"
    );
    assert!(
        application.tx().is_some(),
        "the flush left the transaction open"
    );

    // Still uncommitted for everyone else.
    assert!(read_letter(&client, b"1").await.is_none());

    application.commit().await.expect("commit failed");

    assert_eq!(
        read_letter(&client, b"1").await.as_deref(),
        Some(b"a".as_slice())
    );
}

/// An application that never flushed has nothing to roll back, so abandoning it
/// touches the mesh not at all.
#[tokio::test(flavor = "multi_thread")]
async fn abandoning_an_unflushed_application_reaches_no_node() {
    let (session, _drop_tx) = start_node().await;
    let client = Client::new(&session);

    let mut application = Application::routed(Client::new(&session), scope());

    application
        .defer(models::tb_append::Op {
            scope: scope(),
            table: TABLE.into(),
            eid: Some(b"1".to_vec()),
            value: b"a".to_vec(),
        })
        .expect("defer failed");

    application.rollback().await.expect("rollback failed");

    assert!(read_letter(&client, b"1").await.is_none());
}

/// An insert whose id the caller supplies, as the deferrable form uses.
fn append(eid: &[u8], value: &[u8]) -> models::TxOp {
    models::TxOp::from(models::tb_append::Op {
        scope: scope(),
        table: TABLE.into(),
        eid: Some(eid.to_vec()),
        value: value.to_vec(),
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn one_shot_deletes_and_tb_peek_read_without_a_client_transaction() {
    let (session, _drop_tx) = start_node().await;
    let client = Client::new(&session);

    let eids: Vec<Vec<u8>> = (b'a'..=b'c').map(|letter| vec![letter]).collect();

    client
        .send(models::tx_apply::Request::commit_new(
            models::tx_begin::Constraint::Routed(scope()),
            eids.iter().map(|eid| append(eid, eid.as_slice())).collect(),
        ))
        .await
        .expect("send failed")
        .expect("apply failed");

    // A limited peek returns the head and the full count.
    let peeked = client
        .send(models::tb_peek::Request {
            scope: scope(),
            table: TABLE.into(),
            cursor: None,
            limit: Some(2),
            order: None,
            count: true,
        })
        .await
        .expect("send failed")
        .expect("peek failed");

    assert_eq!(peeked.count, Some(3));
    let head: Vec<_> = peeked.entities.iter().map(|(id, _)| id.clone()).collect();
    assert_eq!(head, eids[..2], "ascending id order from the head");

    // A cursor continues past what was already seen.
    let continued = client
        .send(models::tb_peek::Request {
            scope: scope(),
            table: TABLE.into(),
            cursor: Some(models::Cursor::After(eids[1].clone())),
            limit: None,
            order: None,
            count: false,
        })
        .await
        .expect("send failed")
        .expect("peek failed");

    assert_eq!(continued.count, None, "count only when asked for");
    assert_eq!(
        continued
            .entities
            .iter()
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>(),
        eids[2..],
    );

    // A one-shot delete is visible to the next peek.
    client
        .send(models::tx_apply::Request::commit_new(
            models::tx_begin::Constraint::Routed(scope()),
            vec![models::TxOp::from(models::tb_delete::Op {
                scope: scope(),
                table: TABLE.into(),
                eid: eids[0].clone(),
            })],
        ))
        .await
        .expect("send failed")
        .expect("apply failed");

    let after = client
        .send(models::tb_peek::Request {
            scope: scope(),
            table: TABLE.into(),
            cursor: None,
            limit: None,
            order: None,
            count: true,
        })
        .await
        .expect("send failed")
        .expect("peek failed");

    assert_eq!(after.count, Some(2));
    assert_eq!(
        after
            .entities
            .iter()
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>(),
        eids[1..],
    );
    assert!(read_letter(&client, &eids[0]).await.is_none());
}

/// `session`'s own locate reply for `scope`: what that node vouches for.
async fn own_locate_reply(
    session: &zenoh::Session,
    scope: &Scope,
) -> Option<models::locate::Response> {
    let replica = db_client::replica_v1::Client::new(session, &Subject::Scope(scope.clone()))
        .expect("unable to create replica client");
    let me = node_id(session);

    replica
        .locate(scope, None)
        .await
        .expect("locate failed")
        .into_iter()
        .find(|reply| reply.id == me)
}

/// Whether `session`'s node currently vouches for `peer` holding `scope`.
async fn vouches_for(session: &zenoh::Session, scope: &Scope, peer: models::NodeId) -> bool {
    own_locate_reply(session, scope)
        .await
        .is_some_and(|reply| reply.peers.iter().any(|p| p.id == peer))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_departed_peer_stops_being_vouched_for_within_seconds() -> anyhow::Result<()> {
    let ((session_a, _drop_a), (session_b, drop_b)) = start_connected_pair().await;
    let b = node_id(&session_b);

    // Every node replicates `sys`, so the pair vouch for each other there
    // without configuration — once the scope holds data, as a peer is only
    // vouched for at a head.
    let scope = replication_scope();
    let client = Client::new(&session_a);
    let tx = client
        .send(models::tx_begin::Request::default())
        .await
        .expect("send failed")
        .expect("tx begin failed");
    insert_one(&client, tx.id, &scope).await;
    client
        .send(models::tx_commit::Request { id: tx.id })
        .await
        .expect("send failed")
        .expect("commit failed");

    assert!(
        wait_until! { timeout: 30 s; vouches_for(&session_a, &scope, b).await },
        "a never vouched for b within 30s"
    );

    // `b` leaves the way a stopped runtime does: plugin torn down, session
    // closed.
    drop(drop_b);
    session_b
        .close()
        .await
        .expect("unable to close b's session");

    // Well within PEER_TTL (42 s): until `a` stops vouching, every locate for
    // a scope whose draw `b` won routes at a node that no longer answers.
    assert!(
        wait_until! { timeout: 5 s; !vouches_for(&session_a, &scope, b).await },
        "a still vouched for the departed b after 5s"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_scope_zenoh_refuses_is_refused_before_anything_registers() {
    let session = open_session().await;
    let context = store_context(&session);
    let over_long = "s".repeat(models::MAX_SEGMENT_LEN + 1);

    for schema in ["x?", "x#", "**", "$*", over_long.as_str()] {
        let scope = Scope::new("testing", "events", schema);
        let subject = Subject::Scope(scope.clone());

        // Zenoh itself takes an over-long chunk; only the db refuses it.
        if schema != over_long {
            assert!(
                db_client::replica_v1::Client::new(&session, &subject).is_err(),
                "replica client for {schema:?} must be refused",
            );
        }
        assert!(
            context
                .start_offload(scope.clone(), super::OffloadKind::Sink)
                .is_err(),
            "offload of {schema:?} must be refused",
        );

        let unheld = context
            .place_routed_write(&scope)
            .expect_err("a write to the scope must be refused");
        assert_eq!(unheld.kind, models::tx_apply::ErrorKind::Other);

        assert!(
            context.start_replication(subject).await.is_err(),
            "replication of {schema:?} must be refused",
        );
        assert!(
            !context.store.is_offloading(&scope),
            "{schema:?} left an offloader behind"
        );
        assert!(
            !context.store.is_replicating(&scope),
            "{schema:?} left a replicator behind"
        );
    }

    // A valid scope still starts.
    context
        .start_replication(Subject::Scope(scope()))
        .await
        .expect("a valid scope replicates");
    assert!(context.store.is_replicating(&scope()));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_scope_segment_is_refused() {
    use db_commons::query::Handler;

    let session = open_session().await;
    let context = store_context(&session);
    let bad = Scope::new("testing", "events", "");

    // No client sends this (it cannot form the key expression), so the
    // request goes straight to the handler.
    let err = context
        .handle(models::tx_apply::Request::commit_new(
            models::tx_begin::Constraint::Routed(bad),
            vec![models::TxOp::TbInsertBatched(
                models::tb_insert_batched::Op {
                    scope: scope(),
                    table: String::from(TABLE),
                    entries: Vec::new(),
                },
            )],
        ))
        .await
        .expect_err("an empty segment must be refused")
        .expect("with a message");
    assert_eq!(err.message, "schema is empty");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_replication_start_leaves_no_replicator_behind() {
    let session = open_session().await;
    let context = store_context(&session);
    session.close().await.expect("unable to close the session");

    assert!(
        context
            .start_replication(Subject::Scope(scope()))
            .await
            .is_err(),
        "a closed session cannot declare",
    );
    assert!(!context.store.is_replicating(&scope()));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_offload_declaration_releases_the_drain() {
    let session = open_session().await;
    let context = store_context(&session);
    session.close().await.expect("unable to close the session");

    context
        .start_offload(scope(), super::OffloadKind::Sink)
        .expect("the key expressions are valid");

    // The signals are registered before the spawned declarations fail; only
    // that failure takes them out again.
    tokio::time::timeout(Duration::from_secs(10), async {
        while !context.offload_signals.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the failed offload kept its drain signals");
    assert!(!context.store.is_offloading(&scope()));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_over_long_name_is_refused_not_a_panic() {
    let (session, _drop_tx) = start_node().await;
    let client = Client::new(&session);

    // No wasm in between: a direct request, as the esp runtime or any zenoh
    // client sends it.
    let cases = [
        (
            scope(),
            "k".repeat(usize::from(u16::MAX)),
            "key longer than",
        ),
        (
            Scope::new("testing", "events", "s".repeat(models::MAX_SEGMENT_LEN + 1)),
            String::from("k"),
            "schema is longer than",
        ),
    ];

    for (scope, key, expected) in cases {
        let tx = client
            .send(models::tx_begin::Request::default())
            .await
            .expect("send failed")
            .expect("tx begin failed");

        let err = client
            .send(models::key_put::Request {
                id: tx.id,
                op: models::key_put::Op {
                    scope,
                    key,
                    value: b"v".to_vec(),
                },
            })
            .await
            .expect("send failed")
            .expect_err("an over-long name must be refused");
        assert!(err.message.contains(expected), "{}", err.message);
    }

    // The db worker is still serving.
    let tx = client
        .send(models::tx_begin::Request::default())
        .await
        .expect("send failed")
        .expect("tx begin failed");
    insert_one(&client, tx.id, &scope()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_batch_to_a_bad_scope_is_refused() {
    let (session, _drop_tx) = start_node().await;
    let client = Client::new(&session);
    let bad = Scope::new("testing", "d".repeat(usize::from(u16::MAX) + 1), "s");

    // A batch without entries has no per-row check to trip, but still opens
    // the scope for write and starts an offload for it on commit.
    let batch = |scope: &Scope| {
        models::TxOp::TbInsertBatched(models::tb_insert_batched::Op {
            scope: scope.clone(),
            table: String::from(TABLE),
            entries: Vec::new(),
        })
    };

    let err = client
        .send(models::tx_apply::Request::commit_new(
            models::tx_begin::Constraint::Routed(scope()),
            vec![batch(&bad)],
        ))
        .await
        .expect("send failed")
        .expect_err("a bad scope must be refused");
    assert_eq!(err.index, Some(0));
    assert!(
        err.message.contains("database is longer than"),
        "{}",
        err.message
    );
}

/// Two applications that read a key and then write it cannot both commit: the
/// second is refused, and the refusal names the conflict so the caller can tell
/// it from an error that would come back every time.
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_commit_is_refused_as_a_conflict() {
    let (session, _drop_tx) = start_node().await;
    let client = Client::new(&session);

    let mut first = Application::routed(client.clone(), scope());
    let mut second = Application::routed(client, scope());

    for application in [&mut first, &mut second] {
        application
            .apply(models::key_get::Op {
                scope: scope(),
                key: String::from("count"),
            })
            .await
            .expect("the read failed");

        application
            .defer(models::key_put::Op {
                scope: scope(),
                key: String::from("count"),
                value: b"1".to_vec(),
            })
            .expect("defer failed");
    }

    first.commit().await.expect("the first commit must win");

    let err = second
        .commit()
        .await
        .expect_err("the second commit must lose");

    assert_eq!(err.kind(), models::tx_apply::ErrorKind::Conflict);
    assert!(err.to_string().starts_with("Conflict: "), "{err}");
}

/// A transaction the node does not hold - it expired, or never was - is refused with a reason,
/// not left unanswered, whether the application keeps it open or closes it.
#[tokio::test(flavor = "multi_thread")]
async fn an_application_on_an_unknown_transaction_is_refused() {
    let (session, _drop_tx) = start_node().await;
    let client = Client::new(&session);
    let unknown = (1, 2, node_id(&session));

    for finish in [
        models::tx_apply::Finish::KeepOpen,
        models::tx_apply::Finish::Commit,
    ] {
        let err = client
            .send(models::tx_apply::Request {
                target: models::tx_apply::Target::Existing(unknown),
                ops: vec![append(b"1", b"a")],
                finish,
            })
            .await
            .expect("the node must answer")
            .expect_err("an unknown transaction must be refused");

        assert_eq!(err.kind, models::tx_apply::ErrorKind::Other);
        assert_eq!(err.message, "the transaction expired or is unknown");
    }
}

/// A store context on `session` over a default store, for driving
/// replication and offload setup directly.
fn store_context(session: &zenoh::Session) -> super::StoreContext {
    let hlc = session.hlc().expect("HLC enabled");
    let store = super::build_store(Default::default(), hlc);

    super::StoreContext::new(
        session.clone(),
        tokio::runtime::Handle::current(),
        store,
        Duration::from_secs(60),
        Duration::from_secs(60),
    )
}
