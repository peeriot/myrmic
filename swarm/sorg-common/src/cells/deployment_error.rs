//! Structured error describing why a cell deployment did not succeed.
//!
//! Travels on the deploy/load query reply (postcard-serialized) so the client
//! can match on the failure instead of parsing a string. The orchestrator
//! decides placement first and only then attempts deployment, so a placement
//! failure ([`DeploymentError::Infeasible`] / [`DeploymentError::NoRuntimesAvailable`])
//! is mutually exclusive with a deploy-phase failure ([`DeploymentError::DeploymentFailed`]).

use std::fmt::{self, Display};

use cell_protocol::{ArtifactPlatform, BlobHash, RuntimeId, Sri};
use serde::{Deserialize, Serialize};

/// Why a cell deployment failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeploymentError {
    /// No execution runtimes are registered at all.
    NoRuntimesAvailable,
    /// Runtimes exist, but one or more cells could not be placed on any of them.
    /// Carries one entry per unplaceable cell.
    Infeasible(Vec<CellInfeasibility>),
    /// Every cell has at least one eligible runtime, but no valid joint assignment
    /// exists — the cells conflict with each other over shared constrained resources
    /// (e.g. capacity-1 embedded runtimes).
    PlacementConflicts,
    /// Every cell was placed, deployment was attempted, but one or more cells
    /// failed on their runtime.
    DeploymentFailed(Vec<CellFailure>),
    /// No orchestrator responded to the request.
    OrchestratorUnreachable,
    /// The deployment request carried no cells.
    EmptyDeployment,
    /// An application with this name is already deployed.
    DuplicateAppName { name: String },
    /// A cell with this SRI is already deployed.
    DuplicateSri { sri: Sri },
    /// The referenced cell class is not present in the class registry.
    UnknownClass { class: BlobHash },
    /// The Zenoh query to the orchestrator timed out before a reply arrived.
    QueryTimeout,
    /// An orchestrator-internal failure (datalayer error, serialization, …).
    Internal(String),
    /// The request couldn't be read: no payload, or one that doesn't decode.
    InvalidRequest(String),
}

/// Why a single cell could not be placed on any runtime.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CellInfeasibility {
    /// The cell that could not be placed.
    pub cell: Sri,
    /// One rejection per candidate runtime, explaining why it cannot host the cell.
    pub rejections: Vec<RuntimeRejection>,
}

/// A single runtime's reason for not being able to host a cell.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeRejection {
    /// The runtime that was rejected as a target.
    pub runtime: RuntimeId,
    /// Why this runtime cannot host the cell.
    pub reason: RejectionReason,
}

/// The reason a runtime was rejected as a placement target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RejectionReason {
    /// The runtime lacks one or more of the cell's required tags.
    MissingTags(Vec<String>),
    /// The artifact this runtime would need to load is not present in the datalayer.
    MissingArtifact(ArtifactKind),
    /// The runtime is already hosting a cell and cannot take another
    /// (embedded runtimes host a single cell at a time).
    AtCapacity,
    /// The runtime kind is not recognised — the orchestrator has no deploy path for it.
    UnsupportedRuntime,
}

/// Which artifact a runtime requires to load a cell.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ArtifactKind {
    /// A linux runtime loads the wasm blob.
    Wasm,
    /// An embedded runtime loads the AOT artifact for its target.
    Aot { target: ArtifactPlatform },
}

/// A single cell's failure during the deploy phase.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CellFailure {
    /// The cell that failed to deploy.
    pub cell: Sri,
    /// The runtime the cell was placed on.
    pub runtime: RuntimeId,
    /// How the deployment failed.
    pub kind: CellFailureKind,
}

/// How a cell's deployment failed on its runtime.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CellFailureKind {
    /// The runtime accepted the request but reported a failure.
    RuntimeReported(String),
    /// The runtime never confirmed the deployment within the deadline.
    Timeout,
    /// The cell loaded, but a concurrent undeploy or redeploy of the same SRI
    /// overtook this deployment before its placement could be committed. The
    /// loaded cell was torn down again; whatever holds the SRI now is untouched.
    Superseded,
}

impl DeploymentError {
    /// Whether every unplaceable cell has at least one runtime that was
    /// rejected for a missing artifact. That is the one placement outcome
    /// waiting can fix: such a runtime cleared the checks before it and merely
    /// could not see the class's artifacts yet. A cell no runtime has the tags
    /// for is a real configuration error - waiting cannot make a tag appear, so
    /// it must fail immediately, which is why *every* unplaceable cell has to
    /// carry an artifact rejection for this to hold.
    ///
    /// Per cell it is `any`, not `all`, and that is deliberate: a batch where
    /// one runtime lacks the tags and another lacks the artifact is still
    /// waiting on a write. The cost is that a rejection reason records only the
    /// first check that failed - tags, then artifact, then capacity - so a
    /// runtime that is both at capacity and short of the artifact is recorded
    /// as short of the artifact. A deploy onto a fleet that is full *and* has
    /// not replicated the artifact therefore spends the whole retry budget
    /// before failing. Distinguishing the two would mean recording every failed
    /// check rather than the first, which is a wider change than the retry
    /// needs. Nothing in the repo exercises that shape, but a live fleet
    /// reaches it whenever an embedded runtime at capacity is asked for a class
    /// with no AOT build.
    ///
    /// The shape this covers: a class with an AOT target is registered in two
    /// writes, the wasm blob and then the AOT pair, and the deploy query fires
    /// after both. The AOT write is therefore the last one before the deploy
    /// and the largest to replicate - the least slack and the most bytes. A
    /// holder that has applied the wasm write but not the AOT one answers with
    /// a class whose artifact list is empty, and a class-visible barrier that
    /// accepts the wasm row alone does not wait for the AOT write either.
    pub fn blocked_only_by_missing_artifacts(&self) -> bool {
        let Self::Infeasible(cells) = self else {
            return false;
        };

        !cells.is_empty()
            && cells.iter().all(|cell| {
                cell.rejections
                    .iter()
                    .any(|r| matches!(r.reason, RejectionReason::MissingArtifact(_)))
            })
    }
}

impl std::error::Error for DeploymentError {}

impl Display for DeploymentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoRuntimesAvailable => write!(f, "no runtimes available"),
            Self::OrchestratorUnreachable => {
                write!(f, "no response from an orchestration runtime")
            }
            Self::QueryTimeout => write!(f, "query to orchestrator timed out"),
            Self::EmptyDeployment => write!(f, "deployment request has an empty cells list"),
            Self::DuplicateAppName { name } => {
                write!(f, "application '{name}' is already deployed")
            }
            Self::DuplicateSri { sri } => write!(f, "cell '{sri}' is already deployed"),
            Self::UnknownClass { class } => write!(
                f,
                "class {} not found in the class registry (if it was just registered, retry)",
                class.to_hex()
            ),
            Self::Internal(msg) => write!(f, "{msg}"),
            Self::InvalidRequest(msg) => write!(f, "invalid deployment request: {msg}"),
            Self::PlacementConflicts => write!(
                f,
                "no valid placement exists: cells conflict over shared constrained resources"
            ),
            Self::Infeasible(cells) => {
                write!(f, "deployment infeasible:")?;
                for cell in cells {
                    write!(f, "\n  cell '{}' cannot be placed:", cell.cell)?;
                    for rejection in &cell.rejections {
                        write!(
                            f,
                            "\n    - runtime {}: {}",
                            rejection.runtime, rejection.reason
                        )?;
                    }
                }
                Ok(())
            }
            Self::DeploymentFailed(failures) => {
                write!(f, "deployment failed:")?;
                for failure in failures {
                    write!(
                        f,
                        "\n  cell '{}' failed on runtime {}: {}",
                        failure.cell, failure.runtime, failure.kind
                    )?;
                }
                Ok(())
            }
        }
    }
}

impl Display for RejectionReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingTags(tags) => {
                write!(f, "missing required tags [{}]", tags.join(", "))
            }
            Self::MissingArtifact(kind) => write!(f, "missing required artifact: {kind}"),
            Self::AtCapacity => write!(f, "runtime already at capacity"),
            Self::UnsupportedRuntime => write!(f, "runtime kind is not supported"),
        }
    }
}

impl Display for ArtifactKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Wasm => write!(f, "wasm"),
            Self::Aot { target } => write!(f, "aot for {target}"),
        }
    }
}

impl Display for CellFailureKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RuntimeReported(msg) => write!(f, "{msg}"),
            Self::Timeout => write!(f, "timed out waiting for deployment confirmation"),
            Self::Superseded => write!(
                f,
                "superseded by a concurrent lifecycle operation on the same cell"
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use cell_protocol::ArtifactPlatform;

    use super::*;

    /// What a partially replicated artifact set looks like: an embedded runtime
    /// rejected for the AOT artifact, and a linux one rejected on tags before
    /// the artifact check is ever reached. The replication can still land.
    #[test]
    fn every_cell_blocked_by_an_artifact_is_retryable() {
        let err = infeasible(vec![cell(
            "aot-pending",
            vec![
                (
                    rt(1),
                    RejectionReason::MissingArtifact(ArtifactKind::Aot {
                        target: ArtifactPlatform::Riscv32imac,
                    }),
                ),
                (
                    rt(2),
                    RejectionReason::MissingTags(vec!["linux".to_owned()]),
                ),
            ],
        )]);

        assert!(err.blocked_only_by_missing_artifacts());
    }

    /// A cell no runtime has the tags for is a configuration error, and no
    /// amount of waiting grows a tag onto a runtime.
    #[test]
    fn a_cell_blocked_only_by_tags_is_not_retryable() {
        let err = infeasible(vec![cell(
            "wrong-tags",
            vec![(rt(1), RejectionReason::MissingTags(vec!["fpga".to_owned()]))],
        )]);

        assert!(!err.blocked_only_by_missing_artifacts());
    }

    /// A deploy is all-or-nothing, so one cell nothing can fix blocks the whole
    /// batch: retrying could only ever fail on that cell again.
    #[test]
    fn one_unfixable_cell_blocks_the_whole_batch() {
        let err = infeasible(vec![
            cell(
                "aot-pending",
                vec![(rt(1), RejectionReason::MissingArtifact(ArtifactKind::Wasm))],
            ),
            cell(
                "wrong-tags",
                vec![(rt(1), RejectionReason::MissingTags(vec!["fpga".to_owned()]))],
            ),
        ]);

        assert!(!err.blocked_only_by_missing_artifacts());
    }

    /// "Every cell is artifact-blocked" is vacuously true of no cells at all,
    /// which would turn an empty rejection list into an unbounded wait.
    #[test]
    fn an_empty_infeasible_list_is_not_retryable() {
        assert!(!infeasible(vec![]).blocked_only_by_missing_artifacts());
    }

    /// A zero-filled byte array is not a valid id, so every test id needs a
    /// non-zero byte: `rt(0)` panics.
    fn rt(n: u8) -> RuntimeId {
        zenoh_protocol::core::ZenohIdProto::try_from(&[n; 8][..])
            .unwrap()
            .into()
    }

    fn cell(target: &str, rejections: Vec<(RuntimeId, RejectionReason)>) -> CellInfeasibility {
        CellInfeasibility {
            cell: Sri::from_target(target).unwrap(),
            rejections: rejections
                .into_iter()
                .map(|(runtime, reason)| RuntimeRejection { runtime, reason })
                .collect(),
        }
    }

    fn infeasible(cells: Vec<CellInfeasibility>) -> DeploymentError {
        DeploymentError::Infeasible(cells)
    }
}
