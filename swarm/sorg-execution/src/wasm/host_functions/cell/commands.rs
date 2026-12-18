use crate::tri;
use crate::wasm::cell::state::CellState;
use crate::wasm::host_functions::decode;
use cell_protocol::CellCommandError;
use myrmic_common::cells::CommandRequest;
use myrmic_common::types::error::{GENERIC_ERROR, SUCCESS};
use sorg_common::{OutgoingMessage, ensure_placement_exists};
use tracing::error;
use wasmtime::Caller;

pub(crate) async fn send_command(
    mut caller: Caller<'_, CellState>,
    buffer_ptr: u32,
    length: u32,
) -> i32 {
    let req: CommandRequest = tri!(decode(
        &mut caller,
        buffer_ptr,
        length,
        "send command request"
    ));

    // The `__sys` command space is host-emitted only; a cell must not be
    // able to spoof system notifications like cell_lost.
    if req
        .command
        .as_ref()
        .starts_with(myrmic_common::cells::SYS_COMMAND_PREFIX)
    {
        error!("reserved system command name");
        return GENERIC_ERROR;
    }

    match send_command_impl(&mut caller, req).await {
        Ok(()) => SUCCESS,
        Err(err) => {
            error!("{err}");
            err.into()
        }
    }
}

pub(super) async fn send_command_impl(
    caller: &mut Caller<'_, CellState>,
    request: CommandRequest,
) -> Result<(), CellCommandError> {
    let sri = request.sri;
    let self_sri = *caller.data().sri();
    let session = caller.data().session().clone();

    // A cell can always address itself; its placement row is written by the
    // orchestrator (possibly on another node) and need not be visible in this
    // db view, so gating a self-send on it only ever false-negatives. Skipping
    // it also keeps a self-send free of reads.
    //
    // Read in a transaction of its own, not the handler's: the handler's is
    // placed on a holder of *this cell's* scope, and reading another scope
    // through it means reading whatever that node's replica of `sorg` happens
    // to hold. On the rack that was 7,190 spurious "cell not found" failures
    // in one pass — ~2.4 per success, each one a full command redelivery —
    // because spreading transactions across the mesh spreads them onto
    // replicas that have not caught up. A routed read picks the highest-head
    // holder instead, which is the freshest view available.
    // Verified once per target per cell instance: the routed read behind this
    // check was most of a sending cell's per-command wall clock at load — see
    // `CellState::verified_targets` for the measurements and the semantics.
    if sri != self_sri && !caller.data().target_verified(&sri) {
        if let Err(err) = ensure_placement_exists(&session, &sri).await {
            if matches!(err, CellCommandError::Internal) {
                caller.data_mut().note_unreadable_placement(&sri);
            }

            return Err(err);
        }

        caller.data_mut().mark_target_verified(sri);
    }

    tracing::debug!("sending command to {}", sri);

    let mut msg =
        OutgoingMessage::command(&sri, &request.command, request.payload).map_err(|e| {
            error!("failed to build outgoing message to {sri}: {e}");
            CellCommandError::Internal
        })?;
    caller.data().decorate_outgoing(&mut msg);

    msg.defer_into(caller.data_mut().application())
        .map_err(|e| {
            error!("cell-to-cell ff command to {sri} failed: {e}");
            CellCommandError::Internal
        })?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use cell_protocol::Sri;
    use myrmic_common::cells::Command;
    use wasmtime::{Engine, Func, Store, Val};

    use super::*;

    /// Nothing answers the placement read here, as no db node is on the session.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_send_that_cannot_read_the_placement_is_noted() -> zenoh::Result<()> {
        let target = Sri::from_target("cell_b")?;
        let state = CellState::for_test(Sri::from_target("cell_a")?).await?;
        let mut store = Store::new(&Engine::default(), state);
        let command = Command::try_from("increment")?;
        let send = Func::wrap_async(
            &mut store,
            move |mut caller: Caller<'_, CellState>, (): ()| {
                let request = CommandRequest {
                    sri: target,
                    command: command.clone(),
                    payload: None,
                };

                Box::new(async move {
                    let sent = send_command_impl(&mut caller, request).await;

                    i32::from(matches!(sent, Err(CellCommandError::Internal)))
                })
            },
        );

        let mut unreadable = [Val::I32(0)];
        send.call_async(&mut store, &[], &mut unreadable).await?;

        let noted = store.data_mut().take_placement_error();
        assert_eq!(unreadable[0].unwrap_i32(), 1);
        assert!(noted.is_some_and(|err| err.is_temporary()));

        Ok(())
    }
}
