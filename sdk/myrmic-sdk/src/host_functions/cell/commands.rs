use core::ffi::c_int;

use myrmic_common::cells::{
    CommandRequest, ERR_CELL_CMD_CELL_ERROR, ERR_CELL_CMD_CELL_NOT_PRESENT,
    ERR_CELL_CMD_COMMAND_NOT_PRESENT, ERR_CELL_CMD_INTERNAL, ERR_CELL_CMD_SMALL_BUFFER,
    ERR_CELL_CMD_TIMEOUT,
};
use myrmic_common::types::error::GENERIC_ERROR;

mod c_functions {
    use core::ffi::c_int;

    #[link(wasm_import_module = "cell")]
    unsafe extern "C" {

        /// Sending a command. The function is used to send a command to a cell, both specified via the payload
        /// which can be deserialized into a `CommandRequest`.
        ///
        /// # Arguments:
        /// - buffer: pointer to the memory where the module has the command request
        /// - length: length of the serialized command request
        ///
        /// # Returns:
        /// - [`crate::SUCCESS`] on success
        /// - one of the `ERR_CELL_CMD_*` codes when the host knows the cause,
        ///   e.g. the target cell has no placement
        /// - [`crate::GENERIC_ERROR`] on any other failure
        pub(super) fn send_command(buffer: *const u8, length: c_int) -> c_int;
    }
}

pub fn send_command(req: &CommandRequest) -> Result<(), CommandError> {
    crate::host_functions::call(req, c_functions::send_command).map_err(Into::into)
}

/// Why sending a command to a cell failed.
#[derive(Copy, Clone)]
pub enum CommandError {
    /// No response received within the timeout
    Timeout,
    /// The indicated cell is not present in the system (TODO we need some kind of cell registry for this)
    CellNotPresent,
    /// The cell exists, but either does not have the specified command or the provided arguments are invalid (e.g., arguments were provided to a cell not expecting input or vice versa)
    ApiError,
    /// The receiving cell crashed/errored out while processing the query
    CellError,
    /// Internal errors within the framework
    Internal,
    /// The provided buffer was too small for the response
    SmallBuffer,
    /// Any other error code, e.g. the host's generic error
    Other(i32),
}

impl CommandError {
    /// A short human-readable description of the error. Its
    /// [`Display`](core::fmt::Display) output adds the code of an
    /// [`Other`](Self::Other) error.
    pub fn describe(&self) -> &'static str {
        match self {
            CommandError::Timeout => "Command timed out",
            CommandError::CellNotPresent => "Target cell not present",
            CommandError::ApiError => "Command not present",
            CommandError::CellError => "Cell error",
            CommandError::Internal => "Internal error",
            CommandError::SmallBuffer => "Buffer too small",
            CommandError::Other(GENERIC_ERROR) => "Generic host error",
            CommandError::Other(_) => "Unknown error code",
        }
    }
}

impl From<c_int> for CommandError {
    fn from(value: c_int) -> Self {
        match value {
            ERR_CELL_CMD_TIMEOUT => Self::Timeout,
            ERR_CELL_CMD_CELL_NOT_PRESENT => Self::CellNotPresent,
            ERR_CELL_CMD_COMMAND_NOT_PRESENT => Self::ApiError,
            ERR_CELL_CMD_CELL_ERROR => Self::CellError,
            ERR_CELL_CMD_INTERNAL => Self::Internal,
            ERR_CELL_CMD_SMALL_BUFFER => Self::SmallBuffer,
            n => Self::Other(n),
        }
    }
}

impl core::fmt::Display for CommandError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            CommandError::Other(code) => write!(f, "{} ({code})", self.describe()),
            _ => f.write_str(self.describe()),
        }
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;

    use super::*;

    #[test]
    fn maps_a_missing_target_to_cell_not_present() {
        let err = CommandError::from(ERR_CELL_CMD_CELL_NOT_PRESENT);

        assert!(matches!(err, CommandError::CellNotPresent));
        assert_eq!(err.describe(), "Target cell not present");
    }

    #[test]
    fn names_the_generic_host_error() {
        let err = CommandError::from(GENERIC_ERROR);

        assert_eq!(err.describe(), "Generic host error");
    }

    #[test]
    fn names_an_unknown_code() {
        let unknown = ERR_CELL_CMD_TIMEOUT - 1;

        assert_eq!(CommandError::from(unknown).describe(), "Unknown error code");
    }

    #[test]
    fn displays_the_code_of_an_unmapped_error() {
        let unknown = ERR_CELL_CMD_TIMEOUT - 1;

        assert_eq!(
            CommandError::from(GENERIC_ERROR).to_string(),
            alloc::format!("Generic host error ({GENERIC_ERROR})")
        );
        assert_eq!(
            CommandError::from(unknown).to_string(),
            alloc::format!("Unknown error code ({unknown})")
        );
    }

    #[test]
    fn displays_a_mapped_error_without_a_code() {
        assert_eq!(CommandError::Timeout.to_string(), "Command timed out");
    }
}
