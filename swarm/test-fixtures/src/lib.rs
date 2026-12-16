//! The prebuilt cell fixtures (`tests/fixtures`) for tests: looking one up, and registering it as
//! a class.
#![allow(clippy::missing_panics_doc)]

mod wasm;

pub use wasm::{prebuilt_cell_wasm, register_fixture_class_with};
