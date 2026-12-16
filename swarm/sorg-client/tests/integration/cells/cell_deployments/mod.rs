mod deploy;
mod fencing;
mod undeploy;

use cell_protocol::{Sri, scope_of_cell};
use test_framework::{swarm::Swarm, wait_for_value};

const CELL_SRI: &str = "test-deploy-cell";

/// Full stored key for the marker `dummy_cell`'s `output` command writes:
/// `Kv::new("dummy")` + relative key `"output"`.
const DUMMY_MARKER_KEY: &str = "dummy/output";

/// Wait until the deployed cell `sri` has written the marker of its `output` command. `output` is
/// fire-and-forget, so the write lands some time after the send.
async fn wait_for_output_marker(swarm: &Swarm, sri: &Sri) -> anyhow::Result<()> {
    wait_for_value! { what: "the deployed cell's output marker", timeout: 2500 ms;
        swarm.get_db().get(scope_of_cell(sri), DUMMY_MARKER_KEY).await?
    }?;
    Ok(())
}
