//! Leadership among the orchestrators: the orchestrator with the lowest zid by `ZenohId`'s order
//! leads. Each test watches one node, `b`, and the others are an orchestrator `c` that can never
//! lead over it and a node `a` that would lead over it, if it is an orchestrator.
//!
//! Leadership shows only in the orchestrator's own log: an `orch_lead` field, `elected` or
//! `resigned`, on the lines about itself. So `b` is a CLI runtime, whose log the test reads. `a`
//! and `c` are in-process nodes, whose zids the test picks: the lowest and the highest there are,
//! which puts `b`'s zid in the middle.

use std::time::Duration;

use anyhow::Context as _;
use swarm_telemetry::TelemetryConfig;
use test_framework::{
    World, in_process,
    myrmic::{self, log},
    overlay::Overlay,
    start_runtimes,
    swarm::{
        self, Swarm,
        rt::{Running, Stopped},
    },
};
use zenoh::config::ZenohId;

/// the zid of `a`, below every other
const ID_LOWEST: &str = "1";
/// the zid of `c`, above every other
const ID_HIGHEST: &str = "ffffffffffffffffffffffffffffffff";

/// How long a change of leadership gets to show in `b`'s log.
const LEADERSHIP_WAIT: Duration = Duration::from_secs(10);

/// The swarm of [`three_nodes`], none of its nodes started.
struct ThreeNodes {
    swarm: Swarm,
    a: swarm::Rt<in_process::StoppedRt>,
    b: swarm::Rt<myrmic::StoppedRt<myrmic::Local>>,
    c: swarm::Rt<in_process::StoppedRt>,
}

/// A swarm of three nodes `a`, `b`, `c`: `b` a CLI runtime (every plugin) that logs its
/// leadership, `c` an in-process orchestrator, and `a` an in-process node with whatever
/// `a_plugins` adds. By `ZenohId`'s order, `a < b < c`.
async fn three_nodes(a_plugins: fn(in_process::StoppedRt) -> in_process::StoppedRt) -> ThreeNodes {
    let group = Overlay::new(&World::local()).new_multicast_group();
    let swarm = Swarm::new(&group).await;
    let a = swarm.add(a_plugins(in_process::StoppedRt::new(&group)).zid(zid(ID_LOWEST)));
    let mut telemetry = TelemetryConfig::default();
    // the leadership lines are debug lines of the orchestration
    telemetry.logs.env_filter = Some("info,sorg_orchestration=debug".to_owned());
    let b = swarm.add(swarm.get_myrmic().runtime().telemetry(telemetry));
    let c = swarm.add(
        in_process::StoppedRt::new(&group)
            .orchestration(Default::default())
            .zid(zid(ID_HIGHEST)),
    );
    ThreeNodes { swarm, a, b, c }
}

/// one of the test's zids
fn zid(id: &str) -> ZenohId {
    id.parse().expect("the test's zids are valid")
}

/// Whether `b` leads, as its log says so far.
struct Leadership {
    /// follows `b`'s log
    cursor: log::Cursor<myrmic::Local>,
    leading: bool,
}

impl Leadership {
    /// Follow `b`'s log from now on: start it before `b`, so its election is seen.
    async fn start(b: &swarm::Rt<myrmic::StoppedRt<myrmic::Local>>) -> Self {
        Self {
            cursor: log::Cursor::start([b.get_log()]).await,
            leading: false,
        }
    }

    /// Waits until `b` leads if `want`, or doesn't lead if not. Everything `b` logged so far counts
    /// first, so if that already settles it, this returns at once.
    async fn wait_for(&mut self, want: bool) -> anyhow::Result<()> {
        while let Some(line) = self.cursor.get_next_timeout(Duration::ZERO).await {
            self.apply(&line)?;
        }
        while self.leading != want {
            let line = self
                .cursor
                .get_next_timeout(LEADERSHIP_WAIT)
                .await
                .with_context(|| format!("b's leadership did not become {want}"))?;
            self.apply(&line)?;
        }
        Ok(())
    }

    /// Take a leadership change from `line`; a line without one leaves it as it is.
    fn apply(&mut self, line: &log::Line) -> anyhow::Result<()> {
        match line.get_field::<String>("orch_lead") {
            Ok(change) if change == "elected" => self.leading = true,
            Ok(change) if change == "resigned" => self.leading = false,
            Ok(change) => anyhow::bail!("unknown leadership change `{change}`"),
            Err(log::FieldError::Missing(_)) => {}
            Err(err) => return Err(err.into()),
        }
        Ok(())
    }
}

/// Asserts that `b` sits between `a` and `c` by `ZenohId`'s order, which the tests rely on.
fn assert_b_in_the_middle(b: &impl Running) {
    assert!(
        zid(ID_LOWEST) < b.get_zid() && b.get_zid() < zid(ID_HIGHEST),
        "b's zid {} is not between {ID_LOWEST} and {ID_HIGHEST}",
        b.get_zid()
    );
}

#[test_framework::test]
async fn correct_leadership_handoff() -> anyhow::Result<()> {
    // Arrange - start the orch with middle prio and follow its leadership
    let ThreeNodes { swarm, a, b, c } =
        three_nodes(|rt| rt.orchestration(Default::default())).await;
    let mut leadership = Leadership::start(&b).await;
    let b = b.start().await?;
    assert_b_in_the_middle(&b);

    // Assert I - when nobody is around, we are the leader
    leadership.wait_for(true).await?;

    // Act I - spin up two other orchs, one of them with a higher prio
    start_runtimes!(swarm; a, c);

    // Assert II - we should not be leader any more
    leadership.wait_for(false).await?;

    // Act II - remove the current leader
    let a = a.delete().await?;

    // Assert III - we should be leader again
    leadership.wait_for(true).await?;

    // Act III - remove the other orch
    let c = c.delete().await?;

    // Assert IV - we should still be leader
    leadership.wait_for(true).await?;

    // Act IV - bring the low prio orch back
    let _c = c.start().await?;

    // Assert V - we should still be leader
    leadership.wait_for(true).await?;

    // Act V - bring the high prio orch back
    let _a = a.start().await?;

    // Assert VI - we should not be leader any more
    leadership.wait_for(false).await?;
    Ok(())
}

#[test_framework::test]
async fn non_orch_nodes_ignored_for_leader_selection() -> anyhow::Result<()> {
    // Arrange - start the orch with middle prio and follow its leadership
    let ThreeNodes { swarm, a, b, c } = three_nodes(|rt| rt.execution(Default::default())).await;
    let mut leadership = Leadership::start(&b).await;
    let b = b.start().await?;
    assert_b_in_the_middle(&b);

    // Assert I - when nobody is around, we are the leader
    leadership.wait_for(true).await?;

    // Act I - spin up two other nodes (the exec has a "higher" ID)
    start_runtimes!(swarm; a, c);

    // Assert II - we should still be leader
    leadership.wait_for(true).await?;

    // Act II - remove the exec
    a.delete().await?;

    // Assert III - we should still be leader
    leadership.wait_for(true).await?;
    Ok(())
}
