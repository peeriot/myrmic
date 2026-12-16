use base64::Engine as _;
use cell_protocol::{
    DEADLETTER_TABLE, DeadLetter, DeadLetterError, DeadLetterType, Sri, scope_of_cell,
};
use db_commons::models::{Id, Value, tb_list};

use crate::args::Ctx;
use crate::cmd::subscribe::insertion_time;

#[derive(clap::Parser)]
pub struct DeadLetters {
    #[clap(subcommand)]
    cmd: Cmd,
}

#[derive(clap::Subcommand)]
enum Cmd {
    /// List the dead letters of a cell.
    ///
    /// One line per letter: id, time, kind (`command`, `event`, `payload` or
    /// `unreadable`), name and the reason it was dead-lettered.
    List {
        /// The SRI or SRN of the cell.
        #[clap(value_name = "SRI/SRN")]
        cell: String,
    },
    /// Show one dead letter of a cell with its sender and payload.
    Inspect {
        /// The SRI or SRN of the cell.
        #[clap(value_name = "SRI/SRN")]
        cell: String,
        /// The id of the dead letter, as shown by `list`.
        id: uuid::Uuid,
    },
}

pub async fn handle(ctx: Ctx, cmd: DeadLetters) -> anyhow::Result<()> {
    match cmd.cmd {
        Cmd::List { cell } => {
            for (id, value) in read_all(&ctx, &cell).await? {
                println!("{}", summary(&id, &value));
            }
        }
        Cmd::Inspect { cell, id } => {
            let rows = read_all(&ctx, &cell).await?;
            let (id, value) = rows
                .iter()
                .find(|(row, _)| row.as_slice() == id.as_bytes())
                .ok_or_else(|| anyhow::anyhow!("no dead letter {id} for '{cell}'"))?;

            println!("{}", details(id, value));
        }
    }

    Ok(())
}

async fn read_all(ctx: &Ctx, cell: &str) -> anyhow::Result<Vec<(Id, Value)>> {
    let sri =
        Sri::from_target(cell).map_err(|err| anyhow::anyhow!("invalid target '{cell}': {err}"))?;
    let scope = scope_of_cell(sri);
    let session = ctx.session().await?;
    let db = db_client::v1::Client::new(&session);
    let op = tb_list::Op {
        scope: scope.clone(),
        table: DEADLETTER_TABLE.into(),
        cursor: None,
        limit: None,
        order: None,
    };

    let response = db
        .read_tx_in(scope, async move |client, tx_id| {
            Ok(client
                .send(tb_list::Request { id: tx_id, op })
                .await?
                .map_err(|err| anyhow::anyhow!("{}", err.message))?)
        })
        .await
        .map_err(|err| anyhow::anyhow!("unable to read dead letters of '{cell}': {err}"))?;

    Ok(response.entities)
}

fn summary(id: &[u8], value: &[u8]) -> String {
    let (kind, name, reason) = match DeadLetter::decode(value) {
        Ok(letter) => {
            let (kind, name) = match &letter.ty {
                DeadLetterType::Command(msg) => ("command", msg.cmd.as_ref()),
                DeadLetterType::Event(msg) => ("event", msg.event.as_ref()),
                DeadLetterType::Payload(_) => ("payload", "-"),
            };

            (kind, name.to_owned(), letter.reason)
        }
        Err(DeadLetterError::Version(_)) => (
            "unreadable",
            String::from("-"),
            String::from("unversioned or newer row"),
        ),
        Err(err @ DeadLetterError::Serde(_)) => ("unreadable", String::from("-"), err.to_string()),
    };
    let uuid = uuid::Uuid::from_slice(id).map_or_else(|_| hex::encode(id), |uuid| uuid.to_string());
    let time = insertion_time(id).map_or_else(
        || String::from("-"),
        |time| humantime::format_rfc3339_millis(time).to_string(),
    );

    format!("{uuid}  {time}  {kind}  {name}  {reason}")
}

fn details(id: &[u8], value: &[u8]) -> String {
    let head = summary(id, value);
    let Ok(letter) = DeadLetter::decode(value) else {
        return head;
    };
    let (sender, payload) = match &letter.ty {
        DeadLetterType::Command(msg) => (msg.attachment.sender(), msg.payload.as_deref()),
        DeadLetterType::Event(msg) => (msg.attachment.sender(), Some(msg.payload.as_slice())),
        DeadLetterType::Payload(bytes) => (None, Some(bytes.as_slice())),
    };
    let sender = sender.map_or_else(
        || String::from("external"),
        |uuid| Sri::from(uuid).to_string(),
    );
    let payload = payload.map_or_else(
        || String::from("none"),
        |bytes| base64::engine::general_purpose::STANDARD.encode(bytes),
    );

    format!("{head}\nsender:  {sender}\npayload: {payload}")
}

#[cfg(test)]
mod tests {
    use cell_protocol::{CellAttachment, DeadLetter, DeadLetterType, MailboxCommand, MailboxEvent};
    use myrmic_common::cells::{Command, Event};

    use super::summary;

    #[test]
    fn a_command_letter_shows_kind_name_and_reason() -> anyhow::Result<()> {
        let letter = DeadLetter {
            reason: "attempt 3/3 failed: x".into(),
            ty: DeadLetterType::Command(MailboxCommand {
                cmd: Command::try_from("fail").map_err(anyhow::Error::msg)?,
                payload: None,
                attachment: CellAttachment::default(),
            }),
        };

        let line = summary(&[1; 16], &letter.encode()?);

        assert!(
            line.ends_with("command  fail  attempt 3/3 failed: x"),
            "{line}"
        );

        Ok(())
    }

    #[test]
    fn an_event_letter_shows_kind_and_name() -> anyhow::Result<()> {
        let letter = DeadLetter {
            reason: "boom".into(),
            ty: DeadLetterType::Event(MailboxEvent {
                event: Event::try_from("dl_fail").map_err(anyhow::Error::msg)?,
                payload: vec![],
                attachment: CellAttachment::default(),
            }),
        };

        let line = summary(&[1; 16], &letter.encode()?);

        assert!(line.ends_with("event  dl_fail  boom"), "{line}");

        Ok(())
    }

    #[test]
    fn unversioned_and_garbage_rows_are_unreadable() -> anyhow::Result<()> {
        let old = postcard::to_allocvec(&DeadLetter {
            reason: "x".into(),
            ty: DeadLetterType::Payload(vec![1]),
        })?;

        for bytes in [old.clone(), vec![0xff], vec![]] {
            let line = summary(&[1; 16], &bytes);

            assert!(line.contains("  unreadable  "), "{line}");
        }
        let line = summary(&[1; 16], &old);

        assert!(
            line.ends_with("unreadable  -  unversioned or newer row"),
            "{line}"
        );

        Ok(())
    }
}
