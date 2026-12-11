//! Root restart across a runtime restart on a single-node swarm
//! (peeriot/myrmic#43): the exec's boot sweep has to report the roots of its
//! previous incarnation, or the orchestrator reads their absence as an
//! operator undeploy and drops the spec. Also what that sweep leaves alone.
//!
//! The test talks to the node through a bare zenoh session, like a client
//! would: a swarm node in the test process would observe the old incarnation
//! leave and deregister the exec row the new one has just written.

use std::time::Duration;

use anyhow::Context as _;
use cell_protocol::{BlobHash, CellInstance, Gen, PlacementEntry, RuntimeId, Sri, scope_of_cell};
use sorg_common::{
    CellConfig, CellDeployment, DbClient, DeployRequest, FenceOutcome, PlacementClaimOutcome,
    RestartPolicy, RestartType, claim_placement, commit_placement, instance_registry,
    list_placements, node_lease, remove_placement, root_death, root_restart,
};
use test_fixtures::register_fixture_class_with;
use test_framework::{
    myrmic,
    overlay::MulticastGroup,
    swarm::{
        self, SorgExt, Swarm,
        rt::{Running, Stopped},
    },
    wait::{DEFAULT_POLL_INTERVAL, check_throughout, wait_until},
};
use zenoh::{Session, config::ZenohId};

use super::lifecycle::{COUNT_KEY, COUNTER, COUNTER_SRI, incr_payload};
use crate::integration::to_sri;

/// How long the node gets to come up, sweep and lease.
const BOOT_WAIT: Duration = Duration::from_secs(20);
/// A restart takes up to two jittered supervision passes (10 s ±20 % each)
/// plus the redeploy: the boot sweep defers to the exec's per-pass sweep when
/// the db is not up yet, and that pass races the orchestrator's first one.
pub(super) const RESTART_WAIT: Duration = Duration::from_secs(60);

/// the only runtime of the swarm, a CLI runtime
type NodeRt = swarm::Rt<myrmic::RunningRt<myrmic::Local>>;

/// The clock the exec mints its lease `seq` from.
fn now_ms() -> u64 {
    u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
    )
    .unwrap_or(u64::MAX)
}

/// The lease sequence of the node `zid`, minted from the wall clock on every renewal.
async fn lease_seq(session: &Session, zid: ZenohId) -> Option<u64> {
    let id = RuntimeId::from(zid);
    node_lease::list_leases(session)
        .await
        .ok()?
        .into_iter()
        .filter(|(lease_id, _)| *lease_id == id)
        .map(|(_, lease)| lease.seq)
        .max()
}

pub(super) async fn placement_gen(session: &Session, sri: Sri) -> Option<Gen> {
    list_placements(session)
        .await
        .ok()?
        .into_iter()
        .find(|p| p.sri == sri)
        .map(|p| p.gen_id)
}

/// The generation of the cell's instance row, which its init writes.
async fn instance_gen(session: &Session, sri: Sri) -> Option<Gen> {
    instance_registry::get_instance(session, &sri)
        .await
        .ok()
        .flatten()
        .map(|instance| instance.gen_id)
}

/// Waits for a lease of `node` minted after `after`, a reading of [`now_ms`]. The exec leases
/// only after its boot sweep had its turn and its registration went through, so a newer lease
/// means this incarnation is up and reachable through the db.
async fn wait_for_lease(swarm: &Swarm, node: &NodeRt, after: Option<u64>) -> anyhow::Result<()> {
    let session = swarm.get_session();
    let zid = node.get_zid();
    anyhow::ensure!(
        wait_until(BOOT_WAIT, DEFAULT_POLL_INTERVAL, || async move {
            lease_seq(session, zid).await > after
        })
        .await,
        "node did not lease within {BOOT_WAIT:?}"
    );
    Ok(())
}

/// Starts a swarm of one CLI runtime (orchestration, execution and the db) whose db survives a
/// restart, and waits for its first lease.
async fn start_node() -> anyhow::Result<(Swarm, NodeRt)> {
    let group = MulticastGroup::new_local();
    let swarm = Swarm::new(&group).await;
    let node = swarm
        .add(swarm.get_myrmic().runtime().persistent(true))
        .start()
        .await?;
    wait_for_lease(&swarm, &node, None).await?;
    Ok((swarm, node))
}

/// SIGKILLs `node` and starts it again on the same db, as the same runtime; returns once the new
/// incarnation leased.
async fn restart(swarm: &Swarm, node: NodeRt) -> anyhow::Result<NodeRt> {
    let stopped = node.stop_with(|rt| rt.kill()).await?;
    let killed_at = now_ms();
    let node = stopped.start().await?;
    wait_for_lease(swarm, &node, Some(killed_at)).await?;
    Ok(node)
}

/// Deploys the counter of `class` as a root with `restart: always`.
async fn deploy_counter_root(swarm: &Swarm, class: BlobHash) -> anyhow::Result<()> {
    let restart = RestartPolicy {
        restart_type: RestartType::Always,
        delay_ms: 200,
        ..RestartPolicy::default()
    };
    let deployment =
        CellDeployment::new(to_sri(COUNTER_SRI), CellConfig::Wasm { class }).with_restart(restart);
    swarm
        .get_sorg()
        .deploy_cells(DeployRequest::new(vec![deployment]))
        .await
        .context("failed to deploy the counter root with restart: always")?;
    Ok(())
}

/// The count the counter root stored in its own KV space, once it has.
async fn stored_count(session: &Session) -> Option<i32> {
    let scope = scope_of_cell(to_sri(COUNTER_SRI));
    let key = COUNT_KEY.to_owned();
    let raw = DbClient::new(session)
        .read_tx_in(scope.clone(), async move |client, tx_id| {
            Ok(sorg_common::key_get(client.clone(), tx_id, scope, key).await)
        })
        .await
        .ok()?
        .ok()??;
    postcard::from_bytes(&raw).ok()
}

async fn count_reaches(session: &Session, want: i32) -> bool {
    wait_until(
        Duration::from_secs(5),
        DEFAULT_POLL_INTERVAL,
        || async move { stored_count(session).await == Some(want) },
    )
    .await
}

async fn restart_specs(session: &Session) -> anyhow::Result<Vec<Sri>> {
    Ok(root_restart::list_specs(session)
        .await
        .context("failed to list restart specs")?
        .into_iter()
        .map(|spec| spec.sri)
        .collect())
}

// The only runtime dies with a `restart: always` root on it and comes back:
// its boot sweep reports the root as crashed, so the orchestrator restarts it
// from the spec instead of reading the empty placement as an undeploy.
#[test_framework::test(worker_threads = 1)]
async fn restart_always_root_returns_after_single_node_restart() -> anyhow::Result<()> {
    // Arrange - one node on a persistent db, the counter deployed as a restartable root
    let (swarm, node) = start_node().await?;
    let session = swarm.get_session();
    let sorg = swarm.get_sorg();
    let sri = to_sri(COUNTER_SRI);

    let class = register_fixture_class_with(COUNTER.dir, COUNTER.name, session).await;
    deploy_counter_root(&swarm, class).await?;
    let first_gen = placement_gen(session, sri)
        .await
        .context("counter root is placed")?;
    sorg.send(COUNTER_SRI, "increment", Some(&incr_payload(1)))
        .await?;
    assert!(
        count_reaches(session, 1).await,
        "counter root should process the increment before the restart (count -> 1)"
    );

    // Act - SIGKILL the only runtime and start it again on the same db
    let _node = restart(&swarm, node).await?;

    // Assert I - the root is placed again, at a newer generation
    assert!(
        wait_until(RESTART_WAIT, DEFAULT_POLL_INTERVAL, || async move {
            placement_gen(session, sri)
                .await
                .is_some_and(|gen_id| gen_id > first_gen)
        })
        .await,
        "root with restart: always was not re-placed within {RESTART_WAIT:?}"
    );

    // Assert II - its spec survived the restart
    assert_eq!(restart_specs(session).await?, vec![sri]);

    // Assert III - the restarted root runs: once its init wrote the instance
    // row, a further increment lands
    assert!(
        wait_until(BOOT_WAIT, DEFAULT_POLL_INTERVAL, || async move {
            instance_gen(session, sri)
                .await
                .is_some_and(|gen_id| gen_id > first_gen)
        })
        .await,
        "restarted root did not initialise within {BOOT_WAIT:?}"
    );
    let before = stored_count(session)
        .await
        .context("initialised counter root has a count")?;
    sorg.send(COUNTER_SRI, "increment", Some(&incr_payload(1)))
        .await?;
    assert!(
        count_reaches(session, before + 1).await,
        "restarted counter root should process the increment (count -> {})",
        before + 1
    );
    Ok(())
}

// The sweep reads a remnant's placement row and its instance row separately, so
// the instance row it reads can belong to a newer deploy, one that took the cell
// over while this runtime was away. That instance is alive elsewhere: the sweep
// releases the remnant's placement and leaves the newer instance row alone.
#[test_framework::test(worker_threads = 1)]
async fn startup_sweep_leaves_a_newer_deploys_instance_alone() -> anyhow::Result<()> {
    // Arrange - the counter placed on the node, and a newer deploy's instance row
    // next to its placement row, as the sweep reads them after a takeover
    let (swarm, node) = start_node().await?;
    let session = swarm.get_session();
    let sri = to_sri(COUNTER_SRI);

    let class = register_fixture_class_with(COUNTER.dir, COUNTER.name, session).await;
    swarm
        .get_sorg()
        .deploy_cells(DeployRequest::new(vec![CellDeployment::new(
            sri,
            CellConfig::Wasm { class },
        )]))
        .await
        .context("failed to deploy the counter")?;
    let instance = instance_registry::get_instance(session, &sri)
        .await?
        .context("the deployed counter has an instance row")?;
    let newer = CellInstance {
        gen_id: Gen::from_timestamp(&session.new_timestamp()),
        ..instance
    };
    instance_registry::insert_registry_entry(session, &newer).await?;

    // Act - SIGKILL the runtime and start it again; its sweep releases the
    // counter's placement row
    let _node = restart(&swarm, node).await?;
    assert!(
        wait_until(RESTART_WAIT, DEFAULT_POLL_INTERVAL, || async move {
            placement_gen(session, sri).await.is_none()
        })
        .await,
        "the sweep did not release the counter's placement within {RESTART_WAIT:?}"
    );

    // Assert - the newer instance row stays; the sweep removes an instance row
    // right after the placement row, so a few seconds cover it
    check_throughout(Duration::from_secs(5), async || {
        let current = instance_registry::get_instance(session, &sri)
            .await?
            .map(|instance| instance.gen_id);
        anyhow::ensure!(
            current == Some(newer.gen_id),
            "the sweep removed the newer deploy's instance row: newest is now {current:?}"
        );
        tokio::time::sleep(DEFAULT_POLL_INTERVAL).await;
        Ok(())
    })
    .await
}

/// Bug reproduction and regression test: a restart whose new incarnation dies before its init
/// registers it leaves the old incarnation's instance row next to the new placement. The sweep took
/// that older row for a newer deploy's and reported no death, so the root was neither restarted
/// nor dropped. It reports the death, and the root comes back.
#[test_framework::test(worker_threads = 1)]
async fn startup_sweep_reports_a_remnant_whose_instance_row_is_older() -> anyhow::Result<()> {
    // Arrange - the counter root placed on the node, its placement row replaced
    // by a newer generation's, as a restart that never got to register leaves it
    let (swarm, node) = start_node().await?;
    let session = swarm.get_session();
    let sri = to_sri(COUNTER_SRI);

    let class = register_fixture_class_with(COUNTER.dir, COUNTER.name, session).await;
    deploy_counter_root(&swarm, class).await?;
    let placement = list_placements(session)
        .await?
        .into_iter()
        .find(|placement| placement.sri == sri)
        .context("the deployed counter root is placed")?;
    // the steps of a redeploy: release the old placement, claim the cell anew, commit the host
    let released = remove_placement(session, &sri, placement.gen_id).await?;
    anyhow::ensure!(
        released == FenceOutcome::Applied,
        "the deployed placement row was not released: {released:?}"
    );
    let unregistered = PlacementEntry {
        gen_id: Gen::from_timestamp(&session.new_timestamp()),
        ..placement
    };
    let claimed = claim_placement(session, unregistered.clone()).await?;
    anyhow::ensure!(
        claimed == PlacementClaimOutcome::Claimed,
        "the cell was not claimed anew: {claimed:?}"
    );
    let committed = commit_placement(session, unregistered.clone()).await?;
    anyhow::ensure!(
        committed == FenceOutcome::Applied,
        "the newer placement row was not committed: {committed:?}"
    );
    let unregistered = unregistered.gen_id;

    // Act - SIGKILL the runtime and start it again; its sweep finds the newer
    // placement row and the older instance row
    let _node = restart(&swarm, node).await?;

    // Assert - the root is placed again, past the unregistered generation
    assert!(
        wait_until(RESTART_WAIT, DEFAULT_POLL_INTERVAL, || async move {
            placement_gen(session, sri)
                .await
                .is_some_and(|gen_id| gen_id > unregistered)
        })
        .await,
        "the root was not restarted within {RESTART_WAIT:?}"
    );
    Ok(())
}

// An operator undeploy leaves nothing for the boot sweep to report, so the
// spec stays gone and the root stays down across the runtime restart.
#[test_framework::test(worker_threads = 1)]
async fn undeployed_root_stays_down_after_single_node_restart() -> anyhow::Result<()> {
    // Arrange - the same restartable root, undeployed before the restart
    let (swarm, node) = start_node().await?;
    let session = swarm.get_session();
    let sorg = swarm.get_sorg();

    let class = register_fixture_class_with(COUNTER.dir, COUNTER.name, session).await;
    deploy_counter_root(&swarm, class).await?;
    assert!(sorg.placement_exists(&to_sri(COUNTER_SRI)).await?);
    sorg.undeploy_cell(to_sri(COUNTER_SRI)).await?;
    assert!(
        restart_specs(session).await?.is_empty(),
        "undeploy should erase the restart spec"
    );

    // Act - SIGKILL the runtime and start it again
    let _node = restart(&swarm, node).await?;

    // Assert - nothing was reported and the root stays gone
    let deaths = root_death::list(session).await?;
    assert!(
        deaths.is_empty(),
        "boot sweep reported a death for an undeployed root: {deaths:?}"
    );
    assert!(restart_specs(session).await?.is_empty());
    assert!(!sorg.placement_exists(&to_sri(COUNTER_SRI)).await?);
    Ok(())
}
