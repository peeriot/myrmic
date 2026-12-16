mod cell_classes;
mod cell_deployments;
mod cell_instances;
mod timeout;

use test_framework::setup::Fixture;

/// the dummy cell, which writes a marker to its KV store on `output`
const DUMMY_CELL: Fixture = Fixture {
    dir: "../../tests/fixtures/dummy_cell",
    name: "dummy",
};
