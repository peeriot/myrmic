mod inspect;
mod list;
mod remove;

use cell_protocol::{BlobHash, Gen, Sri};

pub const INSTANCE_SRI: &str = "test-instance";
/// The generation [`seed_instance`] stamps on its rows.
pub const SEEDED_GEN: Gen = Gen::from_parts(1, 1);

/// The class [`seed_instance`] records its rows as created from.
pub fn seeded_class() -> BlobHash {
    BlobHash::of(b"test-class")
}

/// Seeds a bare instance-registry entry the way a deployment would, so tests that only
/// need an instance to *exist* stay lightweight (no full swarm).
pub async fn seed_instance(session: &zenoh::Session, sri: &Sri) -> anyhow::Result<()> {
    let record = cell_protocol::CellInstance {
        sri: *sri,
        class: seeded_class(),
        gen_id: SEEDED_GEN,
        lineage: cell_protocol::SpawnLineage::default(),
    };
    sorg_common::instance_registry::insert_registry_entry(session, &record).await?;
    Ok(())
}
