//! Module for the structures required to deploy and run Wasm binaries using the Wasmtime runtime

use std::path::PathBuf;
use std::sync::Arc;

use cell_protocol::node_tags::LiveTags;
use sorg_common::custom_err;
use wasmtime::{Config, Engine, Linker};

use crate::{
    Result,
    wasm::{cell::state::CellState, host_functions::link_cell_functions},
};

pub(crate) mod cell;
mod host_functions;
pub(crate) mod module_load;

pub use host_functions::{
    CellIdentity, link_outlet_functions, link_tap_functions, release_sl_claim,
};

pub(crate) struct WasmEnvironment {
    pub(crate) engine: Engine,
    pub(crate) linker: Arc<Linker<CellState>>,
    pub(crate) runner_fuel: u64,
    pub(crate) fuel_yield_interval: u64,
    pub(crate) max_cell_memory: u64,
}

impl WasmEnvironment {
    pub(super) fn new(
        runner_fuel: u64,
        fuel_yield_interval: u64,
        max_cell_memory: u64,
        signal_layer_socket: Option<PathBuf>,
        live_tags: &LiveTags,
    ) -> Result<Self> {
        let mut config = Config::new();
        config.consume_fuel(true);

        let engine = Engine::new(&config)
            .map_err(|err| custom_err!("error creating wasmtime engine: {err}"))?;

        // One shared TapClient per environment, captured in the linker closures.
        // Resolve the tap socket path (explicit override, else
        // default_socket_path). If it cannot be determined — neither /run/peeriot
        // writable nor XDG_RUNTIME_DIR set — do NOT fail runtime setup: construct a
        // fail-closed client so cells that read taps see "unavailable" while
        // cells that never touch a tap still deploy and run. A missing tap socket
        // must not take down the whole cell host.
        let socket_path = signal_layer_socket.or_else(signal_layer_ipc::default_socket_path);
        let tap_client = Arc::new(match socket_path {
            Some(p) => signal_layer_ipc::TapClient::new(p),
            None => {
                tracing::warn!(
                    "signal-layer tap socket path unavailable \
                     (/run/peeriot not writable and XDG_RUNTIME_DIR not set); \
                     tap reads will report Unavailable until a socket is configured"
                );
                signal_layer_ipc::TapClient::unavailable()
            }
        });

        // One shared GpioTable per environment, captured in the linker closures the
        // same way tap_client is - opening the chip once and failing closed (every
        // pin reported unsupported) rather than the chip being unavailable taking
        // down the whole cell host.
        #[cfg(feature = "gpio-linux")]
        let gpio_table = Arc::new(host_functions::GpioTable::open());

        let linker_cells = linker_for_cells(
            &engine,
            tap_client,
            live_tags,
            #[cfg(feature = "gpio-linux")]
            &gpio_table,
        )?;

        Ok(Self {
            engine,
            linker: Arc::new(linker_cells),
            runner_fuel,
            fuel_yield_interval,
            max_cell_memory,
        })
    }
}

fn linker_for_cells(
    engine: &Engine,
    tap_client: Arc<signal_layer_ipc::TapClient>,
    live_tags: &LiveTags,
    #[cfg(feature = "gpio-linux")] gpio_table: &Arc<host_functions::GpioTable>,
) -> Result<Linker<CellState>> {
    let mut linker = Linker::new(engine);
    link_cell_functions(
        &mut linker,
        live_tags,
        #[cfg(feature = "gpio-linux")]
        gpio_table,
    )?;
    host_functions::link_tap_functions(&mut linker, Arc::clone(&tap_client))?;
    host_functions::link_outlet_functions(&mut linker, tap_client)?;
    Ok(linker)
}
