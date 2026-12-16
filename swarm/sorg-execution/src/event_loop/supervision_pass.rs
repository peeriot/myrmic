//! The event loop's supervision arms: crash observation and the
//! child-side fencing verification pass.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use cell_protocol::{Gen, RuntimeId, Sri};
use sorg_common::supervision::{ClockSkewWatch, LeaseTracker};
use sorg_common::{LostReason, node_lease, report_cell_death};
use tracing::{debug, warn};

use crate::event_loop::{CleanupAction, Runtime};
use crate::supervision::fencing::{Evidence, RowFacts, RowRead, Verdict, WatchedCell};

/// Whether a cell task's exit is a crash of the incarnation this exec hosts
/// under its sri. A deploy over a still-hosted sri replaces the map entry
/// with the successor's, so the predecessor's exit arrives while the sri is
/// registered — but for a different generation.
fn exit_is_crash(hosted: Option<Gen>, exited: Gen) -> bool {
    hosted.is_none_or(|hosted| hosted == exited)
}

impl Runtime {
    /// A hosted cell's task ended. Deliberate kills remove the map entry
    /// before the task terminates, so a still-registered sri at this
    /// generation is a crash: the cell is reaped, its rows are queued for
    /// release, and its death is reported — a `cell_lost` to its parent, or
    /// (for a root) a root-death signal that drives its restart policy.
    /// Detached edges report nothing.
    pub(in crate::event_loop) fn handle_cell_exited(&mut self, sri: Sri, gen_id: Gen) {
        if !self.cells.contains_key(&sri) {
            return;
        }
        let meta = self.meta.get(&sri).cloned();
        let hosted = meta.as_ref().map(|m| m.gen_id);
        if !exit_is_crash(hosted, gen_id) {
            debug!(sri = %sri, exited = ?gen_id, hosted = ?hosted, "replaced incarnation exited");
            return;
        }
        warn!(sri = %sri, instance = ?hosted, "cell crashed");
        self.kill_local(&sri);

        let Some(meta) = meta else { return };
        self.cleanup
            .push(CleanupAction::ReleaseCell(sri, meta.gen_id));
        self.cleanup
            .push(CleanupAction::RemoveInstance(sri, meta.gen_id));
        let session = self.session.clone();
        tokio::spawn(async move {
            if let Err(err) = report_cell_death(
                &session,
                sri,
                meta.gen_id,
                meta.lineage.parent,
                meta.lineage.detached,
                meta.lineage.local_name,
                LostReason::Crashed,
            )
            .await
            {
                warn!("cell death report (crashed) for '{sri}' failed: {err}");
            }
        });
    }

    /// Local kill: dropping the `CellHandle` closes the poison channel and
    /// terminates the cell task. The watcher's later `CellExited` finds the
    /// map entry gone and is ignored.
    pub(in crate::event_loop) fn kill_local(&mut self, sri: &Sri) {
        self.cells.remove(sri);
        self.meta.remove(sri);
        self.fencing.forget(sri);
    }

    pub(in crate::event_loop) async fn verify_pass(&mut self) {
        if !self.sweep_done {
            self.sweep_done = self.startup_sweep().await;
        }
        self.drain_cleanup().await;

        let my_exec = self.info.id();
        let local_now_ms = ClockSkewWatch::local_now_ms();
        let scan_at = Instant::now();
        let scan = node_lease::list_leases(&self.session).await;
        let scanned_at = Instant::now();
        match scan {
            Ok(leases) => {
                self.lease_tracker.observe_scan(&leases, scanned_at);
                if let Some(report) = self.skew.sample(
                    my_exec,
                    local_now_ms,
                    scan_at,
                    leases
                        .iter()
                        .map(|(id, lease)| (*id, lease.seq, lease.ttl_ms)),
                ) {
                    let offset_ms = report.offset_ms;
                    warn!(
                        offset_ms,
                        peers = report.peers,
                        tracked = report.tracked,
                        "this node's clock disagrees with its peers; the largest confirmed disagreement is {offset_ms} ms - check time synchronisation on this node and on its peers"
                    );
                }
            }
            Err(err) => {
                // the parents' leases are judged below even without a fresh scan
                self.lease_tracker.forget_if_frozen(scanned_at);
                debug!("fencing: lease scan failed: {err}");
            }
        }

        let now = Instant::now();
        let watched: Vec<WatchedCell> = self.meta.values().cloned().collect();
        let mut row_cache: HashMap<Sri, RowRead<RowFacts>> = HashMap::new();

        for cell in watched {
            let self_row = self.read_row(&mut row_cache, &cell.sri, my_exec).await;
            let (parent_row, parent_lease_expired) =
                match (cell.lineage.parent, cell.lineage.detached) {
                    (Some(parent), false) => {
                        let row = self.read_row(&mut row_cache, &parent, my_exec).await;
                        let expired = match row {
                            RowRead::Ok((node, _)) => Some(parent_lease_expired(
                                &self.lease_tracker,
                                node,
                                cell.lineage.grace_ms.map(Duration::from_millis),
                                self.timing.ttl,
                                now,
                            )),
                            _ => None,
                        };
                        (row, expired)
                    }
                    _ => (RowRead::Failed, None),
                };
            let evidence = Evidence {
                self_row,
                parent_row,
                parent_lease_expired,
            };
            if let Verdict::Kill(why) = self.fencing.evaluate(my_exec, &cell, &evidence) {
                warn!(
                    sri = %cell.sri,
                    instance = ?cell.gen_id,
                    why = ?why,
                    "fencing: killing cell"
                );
                self.kill_local(&cell.sri);
                self.cleanup
                    .push(CleanupAction::ReleaseCell(cell.sri, cell.gen_id));
                self.cleanup
                    .push(CleanupAction::RemoveInstance(cell.sri, cell.gen_id));
            }
        }
    }

    /// Sweeps placement rows naming this node from a previous incarnation.
    /// Node ids are stable across restarts and this exec starts empty, so a
    /// placement naming it that it is not hosting is a remnant whose body
    /// died with the old process: the death is reported (crashed) and the
    /// rows are released. Retried every pass until it completes cleanly;
    /// returns whether it did. Actively hosted cells are skipped, so a
    /// deploy racing the sweep is never touched.
    async fn startup_sweep(&mut self) -> bool {
        let my_exec: RuntimeId = self.info.id();
        let cells = match sorg_common::list_placements(&self.session).await {
            Ok(cells) => cells,
            Err(err) => {
                debug!("startup sweep: cell scan failed: {err}");
                return false;
            }
        };
        let hosted: HashSet<Sri> = self.cells.keys().copied().collect();
        let remnants = crate::supervision::startup::select_remnants(&cells, my_exec, &hosted);
        if remnants.is_empty() {
            return true;
        }
        warn!(
            count = remnants.len(),
            "startup sweep: releasing cells of a previous incarnation"
        );

        let mut done = true;
        for (sri, gen_id) in remnants {
            let reported_instance =
                match sorg_common::instance_registry::get_instance(&self.session, &sri).await {
                    // The remnant's own instance, or, when the remnant's deploy never
                    // registered (a restart whose init didn't finish), the row of the
                    // incarnation before it: the cell died here either way, and the
                    // report is what makes the orchestrator restart a root.
                    Ok(Some(instance)) if instance.gen_id <= gen_id => {
                        // Report precedes cleanup: an unsent report is retried next
                        // pass while the rows still exist. Roots record a root-death
                        // signal; parented cells notify the parent; detached: none.
                        if let Err(err) = report_cell_death(
                            &self.session,
                            sri,
                            instance.gen_id,
                            instance.lineage.parent,
                            instance.lineage.detached,
                            instance.lineage.local_name.clone(),
                            LostReason::Crashed,
                        )
                        .await
                        {
                            warn!("startup sweep: death report for '{sri}' failed: {err}");
                            done = false;
                            continue;
                        }
                        Some(instance.gen_id)
                    }
                    // No incarnation of the cell ever registered, or the instance row
                    // read is a newer deploy's, one that took the cell over and runs
                    // elsewhere (the placement read before didn't see it yet): either
                    // way, no death to report and no row to remove.
                    Ok(Some(_) | None) => None,
                    Err(err) => {
                        warn!("startup sweep: instance read for '{sri}' failed: {err}");
                        done = false;
                        continue;
                    }
                };
            self.cleanup.push(CleanupAction::ReleaseCell(sri, gen_id));
            if let Some(instance_gen) = reported_instance {
                self.cleanup
                    .push(CleanupAction::RemoveInstance(sri, instance_gen));
            }
        }
        done
    }

    /// Attempts every owed row cleanup, keeping what still fails —
    /// a partitioned exec retries until the db is reachable again, so a
    /// stale row can never block its SRI forever.
    async fn drain_cleanup(&mut self) {
        if self.cleanup.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.cleanup);
        for action in pending {
            // Every fence outcome counts as done: an absent row was released by
            // someone else, a superseded one belongs to a successor.
            let result = match &action {
                CleanupAction::ReleaseCell(sri, gen_id) => {
                    sorg_common::remove_placement(&self.session, sri, *gen_id)
                        .await
                        .map(|_| ())
                }
                CleanupAction::RemoveInstance(sri, gen_id) => {
                    sorg_common::instance_registry::remove_instance(&self.session, sri, *gen_id)
                        .await
                        .map(|_| ())
                }
            };
            if let Err(err) = result {
                debug!("cleanup {action:?} pending: {err}");
                self.cleanup.push(action);
            }
        }
    }

    async fn read_row(
        &self,
        cache: &mut HashMap<Sri, RowRead<RowFacts>>,
        sri: &Sri,
        my_exec: cell_protocol::RuntimeId,
    ) -> RowRead<RowFacts> {
        if let Some(hit) = cache.get(sri) {
            return *hit;
        }
        let read = match sorg_common::get_placement(&self.session, sri).await {
            Ok(Some(entry)) => {
                // Placeholder rows (mid-deploy) and bridge rows carry no
                // exec placement; the self-exec check cannot refute them, so
                // this exec's own id stands in and only the incarnation is
                // compared.
                let node = entry.kind.host().unwrap_or(my_exec);
                RowRead::Ok((node, entry.gen_id))
            }
            Ok(None) => RowRead::Absent,
            Err(_) => RowRead::Failed,
        };
        cache.insert(*sri, read);
        read
    }
}

/// Whether the lease of `node`, which hosts a cell's parent, is stale past that cell's tolerance
/// for parent silence at `now`. The edge's `grace` overrides the node's declared ttl, which
/// overrides `default_ttl`.
fn parent_lease_expired(
    tracker: &LeaseTracker,
    node: RuntimeId,
    grace: Option<Duration>,
    default_ttl: Duration,
    now: Instant,
) -> bool {
    let tolerance = grace
        .or_else(|| tracker.ttl_of(node))
        .unwrap_or(default_ttl);
    tracker
        .stale_for(node, now)
        .is_some_and(|stale| stale > tolerance)
}

#[cfg(test)]
mod tests {
    use cell_protocol::{NodeLease, SpawnLineage};
    use sorg_common::supervision::{FreezeWatch, SupervisionTiming};

    use super::*;
    use crate::supervision::fencing::FencingState;

    fn g(time: u64) -> Gen {
        Gen::from_parts(time, 1)
    }

    fn rt(n: u8) -> RuntimeId {
        zenoh_protocol::core::ZenohIdProto::try_from(&[n; 8][..])
            .unwrap()
            .into()
    }

    fn sri(name: &str) -> Sri {
        cell_protocol::sri_of_path(name).unwrap().into()
    }

    /// Bug reproduction and regression test: an exec that resumed from a freeze used to judge the
    /// lease of a parent's node across its own freeze, so its first pass killed a child whose
    /// parent's node kept renewing its lease all along. Keep it.
    ///
    /// Two passes of one exec hosting the child: the first sees the parent node's lease, the
    /// second runs 50 s later (past the lease's 45 s ttl) with no sign of life of the exec in
    /// between (it was frozen) and reads the same lease, as an exec that hasn't received the
    /// renewals of its freeze yet does. The second pass keeps the child.
    #[tokio::test]
    async fn a_pass_after_the_execs_own_freeze_keeps_a_live_parents_child() {
        let (me, parent_node) = (rt(1), rt(2));
        let ttl = SupervisionTiming::DEFAULT.ttl;
        let child = WatchedCell {
            sri: sri("child"),
            gen_id: g(1),
            lineage: SpawnLineage {
                parent: Some(sri("parent")),
                parent_gen_id: Some(g(2)),
                ..Default::default()
            },
        };
        let leases = vec![(
            parent_node,
            NodeLease {
                device_id: "parent".into(),
                seq: 7,
                ttl_ms: 45_000,
            },
        )];
        let mut tracker = LeaseTracker::new(FreezeWatch::start());
        let mut fencing = FencingState::new();

        let before_freeze = Instant::now();
        tracker.observe_scan(&leases, before_freeze);

        let after_freeze = before_freeze + Duration::from_secs(50);
        tracker.observe_scan(&leases, after_freeze);
        let evidence = Evidence {
            self_row: RowRead::Ok((me, g(1))),
            parent_row: RowRead::Ok((parent_node, g(2))),
            parent_lease_expired: Some(parent_lease_expired(
                &tracker,
                parent_node,
                None,
                ttl,
                after_freeze,
            )),
        };
        assert_eq!(fencing.evaluate(me, &child, &evidence), Verdict::Keep);
    }

    #[test]
    fn exit_of_the_hosted_incarnation_is_a_crash() {
        assert!(exit_is_crash(Some(g(2)), g(2)));
    }

    #[test]
    fn exit_of_a_replaced_incarnation_is_ignored() {
        assert!(!exit_is_crash(Some(g(3)), g(2)));
    }

    #[test]
    fn exit_without_a_watched_incarnation_is_a_crash() {
        assert!(exit_is_crash(None, g(2)));
    }
}
