use std::future::Future;

use cell_protocol::Sri;
use sorg_client::EventQueue;
use sorg_common::{DeploymentError, RequirementTags};

/// Shortcuts for tests on top of a swarm's sorg client ([`super::Swarm::get_sorg`]): cells by
/// name or UUID, classes by name, no tags and no trace context.
///
/// A cell `sri` is resolved the way the CLI resolves a target: a UUID is taken as it is, a name is
/// folded into its SRI. A test passes a valid target and a class it registered, so an invalid one
/// is a bug in the test, and the methods panic on it.
pub trait SorgExt {
    /// Deploy a cell of the class registered as `class_name` under `sri`, on any runtime.
    fn deploy_by_name(
        &self,
        class_name: &str,
        sri: &str,
    ) -> impl Future<Output = Result<(), DeploymentError>> + Send;

    /// Send `command` with `payload` to the cell `sri`; the cell handles it later (see
    /// [`crate::myrmic::Myrmic::send`] for the same through the CLI).
    fn send(
        &self,
        sri: &str,
        command: &str,
        payload: Option<&[u8]>,
    ) -> impl Future<Output = Result<(), sorg_client::Error>> + Send;

    /// Subscribe to the cell event `event`.
    fn subscribe(
        &self,
        event: &str,
    ) -> impl Future<Output = Result<EventQueue, sorg_client::Error>> + Send;
}

impl SorgExt for sorg_client::Client {
    async fn deploy_by_name(&self, class_name: &str, sri: &str) -> Result<(), DeploymentError> {
        let class = self
            .resolve_class_name(class_name)
            .await
            .unwrap_or_else(|err| panic!("failed to look up the class `{class_name}`: {err}"))
            .unwrap_or_else(|| panic!("no class is registered as `{class_name}`"));
        self.deploy_wasm_cell(to_sri(sri), class, RequirementTags::default())
            .await
    }

    async fn send(
        &self,
        sri: &str,
        command: &str,
        payload: Option<&[u8]>,
    ) -> Result<(), sorg_client::Error> {
        self.command_send(to_sri(sri), command, payload.map(<[u8]>::to_vec), None)
            .await
    }

    async fn subscribe(&self, event: &str) -> Result<EventQueue, sorg_client::Error> {
        // subscribing takes the client mutably, though it only uses its session
        self.clone().subscribe_cell_event(event).await
    }
}

/// the SRI of the cell target `sri`, a name or a UUID
fn to_sri(sri: &str) -> Sri {
    Sri::from_target(sri).unwrap_or_else(|err| panic!("`{sri}` is not a cell target: {err}"))
}
