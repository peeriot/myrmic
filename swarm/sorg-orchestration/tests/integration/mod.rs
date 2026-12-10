use cell_protocol::Sri;

mod cells;
mod leader;

/// Resolves a test cell name (or UUID string) to its `Sri`, mirroring the
/// CLI/edge rule (`Sri::from_target`): a UUID literal is taken verbatim, any
/// other name is folded to its deterministic SRI.
pub fn to_sri(name: &str) -> Sri {
    Sri::from_target(name).expect("invalid cell SRI/name")
}
