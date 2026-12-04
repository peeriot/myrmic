//! Placement makes four reads - the cell-class registry, the exec registry, the
//! node leases and the placements - and each of them lives in its own DB
//! scope. A scope is resolved to a holder by its own locate round on its own
//! keyexpr, so a read addressed through some other scope's holder can be
//! answered by a node that does not have the rows.
//!
//! These tests watch and answer those locate rounds on the wire. The node runs
//! in-process, and zenoh delivers a session's own queries to its own queryables,
//! so a queryable declared on the node's session sits beside the real holder's
//! and takes part in the same round. That makes "which scope did
//! this read address?" observable from outside the orchestrator, on a single
//! real node, with no pinned node ids and no second db.
//!
//! A stand-in holder here holds exactly one scope and refuses any operation
//! naming another, which is what keeps these tests from proving each other's
//! property: an empty exec registry and an empty lease table both end a deploy
//! in `NoRuntimesAvailable`, so without that refusal a read that wandered into
//! the wrong stand-in would look like the outcome the test wants.
//!
//! The placements have a fifth reader on the same terms: the guard that
//! stops an instance removal from removing a live cell's row. That removal writes
//! in the instance registry's scope, so its placement read has to be located
//! on its own rather than ride the transaction doing the writing.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::Context as _;
use cell_protocol::generations::generation_key;
use cell_protocol::{
    ArtifactPlatform, BlobHash, CellInstance, ClassInfo, Gen, PlacementEntry, PlacementKind,
    SpawnLineage,
};
use claims::assert_err;
use db_commons::models::{
    self, DbRequest, Scope, TxOp, TxOpResponse, key_list, locate, tb_get, tb_list, tx_apply,
    tx_commit, tx_rollback,
};
use sorg_common::{
    DeploymentError, RejectionReason, RequirementTags, class_registry, exec_registry,
    get_placement, instance_registry, node_lease,
};
use test_framework::{setup::start_in_process_node, swarm::Swarm};
use tokio::sync::Mutex;
use zenoh::{Session, key_expr::OwnedKeyExpr};

use super::start_with_class;
use crate::integration::to_sri;

const PROBE_CELL_CRATE: &str = "../../tests/fixtures/dummy_cell";
const PROBE_CLASS_STEM: &str = "routing_probe";
const PROBE_SRI: &str = "routing_probe_cell";

/// A tag no runtime in the fixture carries, so a cell requiring it is rejected
/// while the placement decision is still being made.
const UNMET_TAG: &str = "fpga";

/// The cell whose instance row the removal test seeds, and the generation it
/// carries. The removal names that generation, and so does the placement row the
/// stand-in serves - a guard only refuses on a placement of the removal's own
/// incarnation.
const REMOVAL_SRI: &str = "instance_removal_probe";
const REMOVAL_GEN: Gen = Gen::from_parts(1, 1);

/// The stand-in holder's node id. Every byte is non-zero, so its `uhlc::ID`
/// renders in full and the store keyexpr derived from it is stable.
const STAND_IN_HOLDER: models::NodeId = [7u8; 16];

/// The transaction the stand-in holder hands out. Its third element must be the
/// holder's own id: that is what a client direct-routes later ops to.
const STAND_IN_TX: models::TxId = (1, 1, STAND_IN_HOLDER);

/// What placement sleeps in total before giving up on an artifact-blocked
/// outcome, mirroring the backoff it retries on. Deliberately restated rather
/// than imported - the constants are private to the orchestrator, and a test
/// that read them could not notice the backoff shrinking to nothing.
///
/// It is the only thing separating a retried outcome from one returned at once,
/// so the timed tests below assert both sides of it: an artifact-blocked deploy
/// takes at least this long, while an unheld tag and an unknown class come back
/// inside it. Nothing on the deploy path waits anywhere else, which is what the
/// fast side proves.
const RETRY_BUDGET: Duration = Duration::from_secs(3);

/// How long a declared queryable gets to take part in the rounds that follow.
const QUERYABLE_SETTLE: Duration = Duration::from_millis(10);

// Deciding a placement requires the class registry, and reading the class
// registry means locating it. Anything else is reading it through another
// scope's holder, which is only correct by accident.
#[test_framework::test(worker_threads = 1)]
async fn placement_locates_the_class_registry_scope() -> anyhow::Result<()> {
    // Arrange - one node running orchestration, execution and db, with the
    // probe class registered on it.
    // The class is registered before any stand-in or recorder: its name lives in
    // the class registry's scope too.
    let t = start_with_class(PROBE_CELL_CRATE, PROBE_CLASS_STEM).await?;

    // A recorder on the class registry's locate keyexpr. It never replies and
    // drops every query, so the real holder still wins the round untouched -
    // the only thing that changes is that the round becomes countable.
    let locate_topic = locate_topic_of(&cell_protocol::class_registry_scope());
    let recorded = record_queries(t.node.get_session(), locate_topic.clone()).await?;

    // Registering the class and starting the swarm located this scope already.
    // Drop those, so anything counted below belongs to the deploy.
    recorded.lock().await.clear();

    // Act - deploy the registered class demanding a tag no runtime has. The tag
    // is what keeps the deploy inside placement: on a deploy that gets through,
    // the exec's own module load reads the class registry too, and its locate
    // would be indistinguishable from placement's.
    let started = Instant::now();
    let result = deploy_probe(&t.swarm, t.class, RequirementTags::new(vec![UNMET_TAG])).await;
    let elapsed = started.elapsed();

    // Assert I - the deploy really did stop at the placement decision, on the
    // tag, with the class found. Anything else and the count below means
    // something other than what this test claims.
    let err = result.expect_err("a cell requiring an unheld tag must not be placed");
    let DeploymentError::Infeasible(cells) = &err else {
        panic!("expected the deploy to stop at placement with Infeasible, got: {err:?}");
    };
    assert!(
        cells
            .iter()
            .any(|cell| cell.rejections.iter().any(|r| matches!(
                &r.reason,
                RejectionReason::MissingTags(tags) if tags.iter().any(|t| t == UNMET_TAG)
            ))),
        "expected every rejection to be about the unheld tag '{UNMET_TAG}', got: {cells:?}"
    );

    // Assert II - and it came back at once. Waiting cannot grow a tag onto a
    // runtime, so an unheld tag is not an outcome placement retries; spending
    // the artifact budget on it would burn a caller's deadline for nothing.
    assert!(
        elapsed < RETRY_BUDGET,
        "an unplaceable tag came back after {elapsed:?}, past the {RETRY_BUDGET:?} \
         placement spends on an artifact - it was retried"
    );

    // Assert III - deciding that placement had to read the class registry, and
    // reading it has to address the class registry's own scope.
    let locates = std::mem::take(&mut *recorded.lock().await);
    assert!(
        !locates.is_empty(),
        "placement decided without a single locate on '{locate_topic}': \
         the class read was addressed through some other scope's holder"
    );
    Ok(())
}

// Locating the class registry is not enough - the read has to be answered by
// the holder that locate picked. A stand-in holder that wins the round and has
// no rows must make the deploy report the class as unknown.
#[test_framework::test(worker_threads = 1)]
async fn placement_class_read_follows_the_class_registry_holder() -> anyhow::Result<()> {
    // Arrange - the probe class registered on the one real node.
    // The class is registered before any stand-in or recorder: its name lives in
    // the class registry's scope too.
    let t = start_with_class(PROBE_CELL_CRATE, PROBE_CLASS_STEM).await?;

    // Guard against a vacuous pass: an unregistered class fails the same way
    // this test asserts. Read the class through its own scope while the real
    // holder is still the only answer, so the failure below can only come from
    // the stand-in.
    let registered = class_registry::get_class_info(t.node.get_session(), t.class).await?;
    assert!(
        registered.is_some(),
        "the probe class must be readable on the class registry's own holder \
         before the stand-in exists, otherwise this test proves nothing"
    );

    // Act - put an empty stand-in holder in front of the class registry and
    // deploy normally.
    declare_stand_in_holder(
        t.node.get_session(),
        &cell_protocol::class_registry_scope(),
        None,
    )
    .await?;

    let started = Instant::now();
    let result = deploy_probe(&t.swarm, t.class, RequirementTags::default()).await;
    let elapsed = started.elapsed();

    // Assert - placement consulted the holder its own locate picked, found no
    // row there, and said so.
    let err = result.expect_err("the class registry holder has no rows, so the deploy must fail");
    let DeploymentError::UnknownClass { class: unknown } = &err else {
        panic!("expected UnknownClass from the located class-registry holder, got: {err:?}");
    };
    assert_eq!(
        *unknown, t.class,
        "the error must name the class that was read"
    );

    // And it said so at once. An absent class is the diagnosis a user acts on,
    // so it must not be held back behind the artifact budget: waiting cannot
    // put a row on a holder that never had one, and past a caller's deadline
    // the wait replaces the name of the class with a timeout.
    assert!(
        elapsed < RETRY_BUDGET,
        "an unknown class came back after {elapsed:?}, past the {RETRY_BUDGET:?} \
         placement spends on an artifact - it was retried"
    );
    Ok(())
}

// The same property for the exec registry, which lives in a scope of its own
// and is read by the same placement decision.
#[test_framework::test(worker_threads = 1)]
async fn placement_exec_registry_read_follows_its_own_scope() -> anyhow::Result<()> {
    // Arrange - the probe class registered on the one real node.
    // The class is registered before any stand-in or recorder: its name lives in
    // the class registry's scope too.
    let t = start_with_class(PROBE_CELL_CRATE, PROBE_CLASS_STEM).await?;

    // Guard against a vacuous pass: a genuinely empty exec registry yields the
    // same error this test asserts. Wait for the node's own exec to register
    // and confirm the registry is non-empty while the real holder is still the
    // only answer.
    t.swarm
        .wait_for_runtime(&[], Duration::from_secs(3))
        .await?;
    let execs = exec_registry::list_registered_execs(t.node.get_session()).await?;
    assert!(
        !execs.is_empty(),
        "the exec registry must be non-empty on its own holder before the \
         stand-in exists, otherwise this test proves nothing"
    );

    // Act - put an empty stand-in holder in front of the exec registry and
    // deploy normally.
    declare_stand_in_holder(
        t.node.get_session(),
        &cell_protocol::scope_of_exec_registry(),
        None,
    )
    .await?;

    let result = deploy_probe(&t.swarm, t.class, RequirementTags::default()).await;

    // Assert - placement consulted the holder its own locate picked, found no
    // runtimes there, and said so. The lease read cannot be what produced this:
    // it names its own scope, and this stand-in refuses an op belonging to
    // another, so a lease read arriving here would have failed the deploy
    // internally instead.
    let err = result.expect_err("the exec registry holder has no rows, so the deploy must fail");
    assert!(
        matches!(err, DeploymentError::NoRuntimesAvailable),
        "expected NoRuntimesAvailable from the located exec-registry holder, got: {err:?}"
    );
    Ok(())
}

// The fourth read. Placement drops every exec with no lease row, so the node
// leases decide the fleet just as much as the exec registry does - and a lease
// scope answered by a holder without the rows must empty a fleet whose exec
// registry is intact.
#[test_framework::test(worker_threads = 1)]
async fn placement_node_lease_read_follows_its_own_scope() -> anyhow::Result<()> {
    // Arrange - the probe class registered on the one real node.
    // The class is registered before any stand-in or recorder: its name lives in
    // the class registry's scope too.
    let t = start_with_class(PROBE_CELL_CRATE, PROBE_CLASS_STEM).await?;

    // Guard against a vacuous pass twice over: a node that never leased, and a
    // node that never registered, both end the deploy the same way. Confirm
    // both rows on their real holders while those are still the only answer.
    t.swarm
        .wait_for_runtime(&[], Duration::from_secs(3))
        .await?;
    let leases = node_lease::list_leases(t.node.get_session()).await?;
    assert!(
        !leases.is_empty(),
        "the node must hold a lease on the lease scope's own holder before the \
         stand-in exists, otherwise this test proves nothing"
    );

    // Act - put a stand-in holder with no lease rows in front of the lease
    // scope and deploy normally. It swallows the node's own renewals too, which
    // costs nothing here: a renewal failure is logged and dropped, the row it
    // would have refreshed still sits on the real holder, and hygiene tears
    // down only nodes that are hosting cells - none are.
    declare_stand_in_holder(
        t.node.get_session(),
        &cell_protocol::node_lease_scope(),
        None,
    )
    .await?;

    let result = deploy_probe(&t.swarm, t.class, RequirementTags::default()).await;

    // Assert - the exec registry still lists the node, and placement dropped it
    // anyway, because the holder its lease locate picked had no lease for it.
    // Had that read gone anywhere else it would have found the real lease and
    // the deploy would have gone through; had the exec read landed here instead
    // it would have been refused as an op for another scope, not answered
    // empty.
    let err = result.expect_err("the lease holder has no rows, so every exec is dropped");
    assert!(
        matches!(err, DeploymentError::NoRuntimesAvailable),
        "expected NoRuntimesAvailable from the located lease holder, got: {err:?}"
    );
    Ok(())
}

// The retry is the one thing placement does with time, and it is worth its
// budget only if it runs. A class row that exists and carries no artifact at
// all holds the deploy in the single outcome a fresh read could change, so the
// deploy has to spend the whole budget before reporting it.
#[test_framework::test(worker_threads = 1)]
async fn placement_retries_while_only_an_artifact_is_missing() -> anyhow::Result<()> {
    // Arrange - the probe class registered on the one real node.
    // The class is registered before any stand-in or recorder: its name lives in
    // the class registry's scope too.
    let t = start_with_class(PROBE_CELL_CRATE, PROBE_CLASS_STEM).await?;

    // Guard against a vacuous pass: the class carries its wasm artifact on its
    // own holder before the stand-in exists, so the rejection below can only
    // come from the artifact-less row the stand-in serves.
    let registered = class_registry::get_class_info(t.node.get_session(), t.class)
        .await?
        .context("the probe class must be readable before the stand-in exists")?;
    assert!(
        matches!(registered, ClassInfo::Wasm { .. }),
        "the probe class must carry its wasm artifact on its own holder, \
         otherwise this test proves nothing"
    );

    // Act - a stand-in serving a class row the linux runtime cannot load: an
    // AOT-only class. The class is found, so this is not an unknown class; no
    // runtime can load it, so every rejection names the artifact; and nothing
    // will ever change that, so the deploy runs the retry to the end.
    declare_stand_in_holder(
        t.node.get_session(),
        &cell_protocol::class_registry_scope(),
        Some(StandInRow::Table(encode(&ClassInfo::Aot {
            platform: ArtifactPlatform::Riscv32imac,
            crc: 0,
        }))),
    )
    .await?;

    let started = Instant::now();
    let result = deploy_probe(&t.swarm, t.class, RequirementTags::default()).await;
    let elapsed = started.elapsed();

    // Assert - the outcome names the artifact, and getting it took the whole
    // backoff, which only a placement that tried again can spend. The unheld-tag
    // and unknown-class tests above take the same measurement on outcomes that
    // must not be retried, so this is the difference the retry makes and not the
    // cost of a deploy.
    let err = result.expect_err("a class carrying no artifact cannot be placed");
    let DeploymentError::Infeasible(cells) = &err else {
        panic!("expected Infeasible with a missing-artifact rejection, got: {err:?}");
    };
    assert!(
        cells.iter().all(|cell| cell
            .rejections
            .iter()
            .any(|r| matches!(r.reason, RejectionReason::MissingArtifact(_)))),
        "expected every cell to be blocked by a missing artifact, got: {cells:?}"
    );
    assert!(
        elapsed >= RETRY_BUDGET,
        "an artifact-blocked deploy came back after {elapsed:?}, inside the \
         {RETRY_BUDGET:?} placement spends on one - it was not retried"
    );
    Ok(())
}

// The instance removal writes in the instance registry's scope and reads the
// placement to refuse removing a live cell's row. An op carries its own scope
// wherever it lands, so a placement read riding that write transaction is
// answered by the node holding the instance registry - which can be a write
// behind on the placement scope. That read has to be located on its own.
#[test_framework::test(worker_threads = 1)]
async fn instance_removal_reads_the_placement_through_its_own_scope() -> anyhow::Result<()> {
    // Arrange - an instance row and no placement for it. No cell class and no
    // exec: nothing here deploys, the rows are seeded and read directly.
    let (_swarm, node) =
        start_in_process_node(|rt| rt.orchestration(Default::default()).db()).await?;
    let sri = to_sri(REMOVAL_SRI);
    let record = CellInstance {
        sri,
        class: BlobHash::of(b"removal_probe"),
        gen_id: REMOVAL_GEN,
        lineage: SpawnLineage::default(),
    };
    instance_registry::insert_registry_entry(node.get_session(), &record).await?;

    // Guard against a vacuous pass: the removal is refused only by a placement,
    // and there is none on the real holder, so a removal that reads the
    // placement anywhere else finds nothing in its way and goes through. The
    // refusal below can therefore only come from the stand-in.
    let placed = get_placement(node.get_session(), &sri).await?;
    assert!(
        placed.is_none(),
        "the cell must have no placement on the placement scope's own holder, \
         otherwise this test proves nothing"
    );

    // Act - a stand-in holder serving a placement of the removal's own
    // generation, which is what the guard refuses on.
    let placement = PlacementEntry {
        sri,
        kind: PlacementKind::Placeholder,
        app: None,
        gen_id: REMOVAL_GEN,
    };
    declare_stand_in_holder(
        node.get_session(),
        &cell_protocol::placement_scope(),
        Some(StandInRow::Key(
            generation_key(&sri, REMOVAL_GEN),
            encode(&placement.row()),
        )),
    )
    .await?;

    // Assert - the removal consulted the holder the placement scope resolves to,
    // found the cell deployed there, and refused. Had that read gone through
    // the instance registry's holder it would have found no placement and
    // removed a row that a live cell owns.
    assert_err!(
        instance_registry::remove_instance(node.get_session(), &sri, REMOVAL_GEN).await,
        "removing an instance the placement scope reports as deployed must fail"
    );
    let instances = instance_registry::list_instances(node.get_session()).await?;
    assert_eq!(
        instances.len(),
        1,
        "the refused removal must leave the instance row alone"
    );
    Ok(())
}

/// Deploys the probe cell through the swarm's client, which carries the client default deadline,
/// with `tags`.
async fn deploy_probe(
    swarm: &Swarm,
    class: BlobHash,
    tags: RequirementTags,
) -> Result<(), DeploymentError> {
    swarm
        .get_sorg()
        .deploy_wasm_cell(to_sri(PROBE_SRI), class, tags)
        .await
}

/// Declares a queryable on `topic` that never replies and records the payload of every query it
/// gets. Returns the recorded payloads, in arrival order.
async fn record_queries(
    session: &Session,
    topic: OwnedKeyExpr,
) -> anyhow::Result<Arc<Mutex<Vec<Vec<u8>>>>> {
    let queryable = session
        .declare_queryable(topic)
        .await
        .map_err(|err| anyhow::anyhow!("failed to declare a recording queryable: {err}"))?;
    let recorded = Arc::new(Mutex::new(vec![]));
    tokio::spawn({
        let recorded = recorded.clone();
        async move {
            while let Ok(query) = queryable.recv_async().await {
                let payload = query
                    .payload()
                    .map_or_else(Vec::new, |payload| payload.to_bytes().to_vec());
                recorded.lock().await.push(payload);
            }
        }
    });
    tokio::time::sleep(QUERYABLE_SETTLE).await;
    Ok(recorded)
}

/// Declares a queryable on `topic` that answers every query with `reply`, given the query's
/// payload: `Ok` as a reply, `Err` as an error reply.
async fn answer_queries<F>(session: &Session, topic: OwnedKeyExpr, reply: F) -> anyhow::Result<()>
where
    F: Fn(Vec<u8>) -> Result<Vec<u8>, Vec<u8>> + Send + Sync + 'static,
{
    let queryable = session
        .declare_queryable(topic)
        .await
        .map_err(|err| anyhow::anyhow!("failed to declare an answering queryable: {err}"))?;
    tokio::spawn(async move {
        while let Ok(query) = queryable.recv_async().await {
            let payload = query
                .payload()
                .map_or_else(Vec::new, |payload| payload.to_bytes().to_vec());
            match reply(payload) {
                Ok(answer) => query
                    .reply(query.key_expr(), answer)
                    .await
                    .expect("failed to reply to a query"),
                Err(refusal) => query
                    .reply_err(refusal)
                    .await
                    .expect("failed to reply to a query with an error"),
            }
        }
    });
    tokio::time::sleep(QUERYABLE_SETTLE).await;
    Ok(())
}

/// The keyexpr a scope's locate round runs on. Derived from the scope rather
/// than spelled out, so renaming either side breaks this loudly.
fn locate_topic_of(scope: &Scope) -> OwnedKeyExpr {
    OwnedKeyExpr::new(db_commons::topics::replica_query::format(
        &scope.namespace,
        &scope.database,
        &scope.schema,
    ))
    .expect("a scope's locate keyexpr is well formed")
}

/// The keyexpr a node serves its store on. A client that has located a node
/// sends every later request straight here.
fn store_topic_of(node: models::NodeId) -> OwnedKeyExpr {
    let id = uhlc::ID::try_from(&node).expect("a node id is a valid uhlc id");
    OwnedKeyExpr::new(db_commons::topics::format_query(id))
        .expect("a node's store keyexpr is well formed")
}

/// Answers `scope`'s locate round with a holder that holds `scope` and nothing
/// else. `row` is what its point reads return - `None` for a holder with no
/// rows at all, `Some(bytes)` for one serving a single canned value.
///
/// The answer claims the highest possible head and a non-draining state, which
/// is the top of the holder ranking for reads and writes alike - so it wins
/// every round for this scope without pinning a node id or leaning on the
/// tie-break draw.
///
/// Behind it sits a store that serves reads of `scope` - a point read answers
/// `row`, a list answers empty - and refuses everything else, an operation
/// naming a different scope included. That refusal is load-bearing: an op
/// carries its own scope whatever holder it reaches, so a read that belongs
/// elsewhere and lands here fails the deploy with an internal error instead of
/// passing for an empty registry and standing in for the property under test.
/// The one row a stand-in holder serves, in the shape its scope stores rows.
enum StandInRow {
    /// A table row's value, served to any table read.
    Table(Vec<u8>),
    /// A key-value row, served to a listing of a prefix of its key.
    Key(String, Vec<u8>),
}

async fn declare_stand_in_holder(
    session: &Session,
    scope: &Scope,
    row: Option<StandInRow>,
) -> anyhow::Result<()> {
    answer_queries(session, locate_topic_of(scope), |_| {
        Ok(encode(&locate::Response {
            id: STAND_IN_HOLDER,
            head: u64::MAX,
            peers: Vec::new(),
            state: locate::HolderState::Replica,
        }))
    })
    .await?;

    let held = scope.clone();
    answer_queries(session, store_topic_of(STAND_IN_HOLDER), move |payload| {
        stand_in_store_reply(&payload, &held, row.as_ref())
    })
    .await
}

/// The stand-in holder's store: transactions open and close, reads of the scope
/// it holds are answered from `row`, and everything else is refused. Each read
/// on these paths sends one op per request, so guarding the last one guards the
/// request.
fn stand_in_store_reply(
    payload: &[u8],
    held: &Scope,
    row: Option<&StandInRow>,
) -> Result<Vec<u8>, Vec<u8>> {
    let Ok(request) = postcard::from_bytes::<DbRequest>(payload) else {
        return Err(refusal("an unreadable db request", held));
    };

    match request {
        DbRequest::TxApply(application) => {
            let tx = match application.target {
                tx_apply::Target::New { .. } => STAND_IN_TX,
                tx_apply::Target::Existing(tx) => tx,
            };
            let last = match application.ops.last() {
                None => None,
                Some(TxOp::TbGet(op)) if op.scope == *held => {
                    let value = match row {
                        Some(StandInRow::Table(value)) => Some(value.clone()),
                        None => None,
                        Some(StandInRow::Key(..)) => {
                            panic!("a stand-in holding a key-value row got a table read")
                        }
                    };
                    Some(TxOpResponse::TbGet(tb_get::Response { value }))
                }
                Some(TxOp::TbList(op)) if op.scope == *held => {
                    Some(TxOpResponse::TbList(tb_list::Response {
                        entities: Vec::new(),
                    }))
                }
                Some(TxOp::KeyList(op)) if op.scope == *held => {
                    let entries = match row {
                        Some(StandInRow::Key(key, value)) if key.starts_with(&op.prefix) => {
                            vec![(key.clone(), value.clone())]
                        }
                        Some(StandInRow::Key(..)) | None => vec![],
                        Some(StandInRow::Table(_)) => {
                            panic!("a stand-in holding a table row got a key-value read")
                        }
                    };
                    Some(TxOpResponse::KeyList(key_list::Response { entries }))
                }
                Some(other) => return Err(refusal(other.name(), held)),
            };
            let open = match application.finish {
                tx_apply::Finish::KeepOpen => Some(tx),
                tx_apply::Finish::Commit | tx_apply::Finish::Rollback => None,
            };
            Ok(encode(&tx_apply::Response {
                tx: open,
                node: tx.2,
                last,
            }))
        }
        DbRequest::TxCommit(_) => Ok(encode(&tx_commit::Response {})),
        DbRequest::TxRollback(_) => Ok(encode(&tx_rollback::Response {})),
        other => Err(refusal(other.name(), held)),
    }
}

/// The error the stand-in store answers with. It holds one scope, so both an
/// operation it does not serve and a read belonging to another scope land here.
fn refusal(operation: &str, held: &Scope) -> Vec<u8> {
    encode(&tx_apply::Error {
        message: format!(
            "this store holds '{}' and serves reads of it only, not {operation}",
            held.database
        ),
        index: None,
    })
}

fn encode<T: serde::Serialize>(value: &T) -> Vec<u8> {
    postcard::to_allocvec(value).expect("the db wire encodes with postcard")
}
