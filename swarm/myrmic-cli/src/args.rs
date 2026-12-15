use crate::cmd::*;

#[derive(clap::Parser)]
#[command(name = "myrmic", version = env!("MYRMIC_VERSION"))]
pub struct Args {
    #[clap(flatten)]
    pub ctx: Ctx,

    #[clap(subcommand)]
    pub command: Command,
}

#[derive(clap::Parser, Default, Clone)]
pub struct Ctx {
    /// Increase logging verbosity.
    #[clap(short = 'v', long, action = clap::ArgAction::Count, global = true)]
    pub verbose: u8,

    /// Defines how long we should wait before giving up, e.g. `2s`, `500ms`, `1m30s`.
    #[clap(long, alias = "network_timeout", global = true)]
    pub timeout: Option<humantime::Duration>,

    /// Connect directly to a runtime endpoint instead of using multicast
    /// discovery. May be supplied more than once for fallback endpoints.
    /// Without this flag or `--multicast-group`, `DEFAULT_MYRMIC_CONNECT` sets
    /// one endpoint.
    #[clap(long, value_name = "ENDPOINT", global = true)]
    pub connect: Vec<String>,

    /// Discover runtimes on this multicast group instead of the default
    /// `224.0.0.224:7446`, e.g. to keep a set of runtimes apart from the
    /// others on the host. The runtimes must scout on the same group
    /// (`zenoh.scouting.multicast.address` in their config). Without this
    /// flag, `DEFAULT_MYRMIC_MULTICAST_GROUP` sets the group.
    #[clap(
        long,
        value_name = "ADDRESS:PORT",
        conflicts_with = "connect",
        global = true
    )]
    pub multicast_group: Option<std::net::SocketAddr>,
}

impl Ctx {
    /// Returns true if the given level should be emitted at this verbosity.
    pub fn is_enabled(&self, level: crate::log::Level) -> bool {
        use crate::log::Level;
        match level {
            Level::Error | Level::Warn | Level::Info => true,
            Level::Debug => self.verbose >= 1,
            Level::Trace => self.verbose >= 2,
        }
    }

    pub fn sorg(&self, session: zenoh::Session) -> sorg_client::Client {
        let mut config = sorg_client::Config::default();

        if let Some(timeout) = self.timeout {
            config.set_query_timeout(timeout.into());
        }

        sorg_client::Client::new_with_config(session, config)
    }

    pub async fn introspection(&self, session: zenoh::Session) -> introspection_client::v1::Client {
        introspection_client::v1::Client::new(session).await
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;

    use super::Args;

    #[test]
    fn parses_multiple_explicit_connect_endpoints() {
        let args = Args::try_parse_from([
            "myrmic",
            "--connect",
            "tcp/192.0.2.10:7447",
            "--connect",
            "tcp/192.0.2.11:7447",
            "network",
        ])
        .unwrap();

        assert_eq!(
            args.ctx.connect,
            ["tcp/192.0.2.10:7447", "tcp/192.0.2.11:7447"]
        );
    }

    /// Writes the whole command tree, as clap sees it, to the JSON file named by
    /// `MYRMIC_CLI_JSON`, for `doc/tools/cli-reference-drift.py` to compare with the
    /// CLI reference pages. `MYRMIC_CLI_REV` is recorded as the revision it was built from.
    ///
    /// Ignored, so it only runs when asked for:
    /// `cargo test -p myrmic-cli --bin myrmic dump_cli_json -- --ignored`.
    #[test]
    #[ignore = "writes a file for the docs tools; run on request"]
    fn dump_cli_json() {
        use clap::CommandFactory as _;
        use serde_json::{Value, json};

        fn arg_json(cmd: &clap::Command, arg: &clap::Arg) -> Value {
            json!({
                "id": arg.get_id().as_str(),
                "long": arg.get_long(),
                "short": arg.get_short().map(String::from),
                "aliases": arg.get_all_aliases().unwrap_or_default(),
                "value_names": arg
                    .get_value_names()
                    .map(|names| names.iter().map(ToString::to_string).collect::<Vec<_>>()),
                "positional": arg.is_positional(),
                "required": arg.is_required_set(),
                "default": arg
                    .get_default_values()
                    .iter()
                    .map(|value| value.to_string_lossy().into_owned())
                    .collect::<Vec<_>>(),
                "global": arg.is_global_set(),
                "hide": arg.is_hide_set(),
                "conflicts": cmd
                    .get_arg_conflicts_with(arg)
                    .iter()
                    .map(|other| other.get_id().as_str())
                    .collect::<Vec<_>>(),
                "help": arg.get_help().map(ToString::to_string),
            })
        }

        fn command_json(cmd: &clap::Command) -> Value {
            json!({
                "name": cmd.get_name(),
                "about": cmd.get_about().map(ToString::to_string),
                "aliases": cmd.get_all_aliases().collect::<Vec<_>>(),
                "hide": cmd.is_hide_set(),
                "args": cmd
                    .get_arguments()
                    .filter(|arg| !matches!(arg.get_id().as_str(), "help" | "version"))
                    .map(|arg| arg_json(cmd, arg))
                    .collect::<Vec<_>>(),
                "subcommands": cmd
                    .get_subcommands()
                    .filter(|sub| sub.get_name() != "help")
                    .map(command_json)
                    .collect::<Vec<_>>(),
            })
        }

        let path =
            std::env::var("MYRMIC_CLI_JSON").expect("set MYRMIC_CLI_JSON to the output path");
        let mut cmd = Args::command();
        cmd.build();
        let mut tree = command_json(&cmd);
        tree["rev"] =
            json!(std::env::var("MYRMIC_CLI_REV").unwrap_or_else(|_| "unknown".to_owned()));
        std::fs::write(&path, serde_json::to_string_pretty(&tree).unwrap() + "\n").unwrap();
    }
}

#[derive(clap::Subcommand)]
pub enum Command {
    // Project
    /// Scaffold a new cell crate from a template.
    ///
    /// Creates a fresh Rust crate wired up against peeriot's `myrmic_sdk`, ready to build.
    New(new::New),
    /// Scaffold for the Signal Layer: a pipeline project, drivers and processing steps.
    ///
    /// `myrmic sl` is the short spelling.
    #[clap(visible_alias = "sl")]
    SignalLayer(signal_layer::SignalLayer),
    /// Build a cell, a firmware, or an application suite.
    ///
    /// Compiles the cell to the provided platform (default is `linux`)
    /// Can also be used to generate an api file to provide external parties your cell's API.
    ///
    /// A crate whose `[package.metadata.myrmic]` sets `firmware = "esp32"` is built
    /// as an ESP firmware image instead: the ELF plus the partition table it
    /// should be flashed with, which `myrmic flash` does in one go.
    ///
    /// If compiling an `app_specs.yml`, then all artifacts will be bundled into a `nest` archive.
    Build(build::Build),
    /// Build a firmware and flash it onto the attached board.
    ///
    /// Connects to the board before building, so the crate is laid out for the
    /// flash it actually has: without a `partitions.toml`, the firmware
    /// partition takes whatever the AOT region leaves of it. The image is
    /// written with the partition table that build generated, and the board
    /// resets into it. `--monitor` keeps streaming its serial output afterwards.
    Flash(flash::Flash),
    /// Watch a board's serial output with espflash's monitor.
    ///
    /// The port is picked as `flash` picks it. Ctrl+R resets the board, Ctrl+C
    /// quits; `--elf` names the firmware to resolve backtrace addresses against.
    Monitor(monitor::Monitor),

    // Management
    /// Import, export, and inspect the distributed database.
    ///
    /// Subcommands export and import database snapshots (to a path or S3),
    /// monitor replication, and show scope status.
    #[clap(alias = "db")]
    Database(database::Database),
    /// Configure which nodes replicate which data.
    ///
    /// An entry pairs something to replicate — an application, a cell, or a
    /// scope — with the tags of the nodes that should hold a replica. Nodes
    /// match those tags against their own, so configuration never names a node.
    ///
    /// With no arguments, lists every configured replication set.
    #[clap(alias = "replicas", alias = "replica", alias = "rep")]
    Replicate(replicate::Replicate),
    /// Add and remove tags on nodes.
    ///
    /// A node's tags decide both which cells it may run and which data it
    /// replicates. Its configuration supplies the tags it starts with; these
    /// are carried on top, and reach a running node without a restart.
    ///
    /// With no arguments, lists every node and its tags.
    #[clap(alias = "tag")]
    Tags(tags::Tags),
    /// Send a command to a running cell.
    ///
    /// Delivers a command to the cell addressed by the given SRI or SRN.
    #[clap(alias = "command", alias = "cmd")]
    Send(send::Send),
    /// Send an event into the myrmic network.
    #[clap(alias = "event", alias = "pub")]
    Publish(publish::Publish),
    /// Subscribe to events and log them as they arrive.
    ///
    /// With no arguments, logs every event on the network. Given one or more
    /// event names (space- or comma-separated), only those events are logged.
    /// Runs until interrupted.
    #[clap(alias = "sub")]
    Subscribe(subscribe::Subscribe),
    /// Deploy a built cell to myrmic.
    ///
    /// Uploads and starts a cell on the network.
    Deploy(deploy::Deploy),
    /// Run the socket gateway.
    ///
    /// Binds an HTTP/WebSocket entrypoint into the swarm on the given port,
    /// serving deployed web applications (static assets from the blob store
    /// plus a cell command/event API).
    Gateway(gateway::Gateway),
    /// Remove a deployed cell or application.
    ///
    /// Interactively asks what to delete — the app the target belongs to, just
    /// the cell, the cell with its descendants, or only the descendants —
    /// offering only the choices that make sense for the target (default:
    /// nothing). Pass --app / --cell / --branch / --children to choose
    /// non-interactively and skip the prompt. A bare UUID is always a cell.
    #[clap(alias = "rm", alias = "stop")]
    Delete(delete::Delete),
    /// Inspect and manage cells on myrmic.
    ///
    /// Subcommands manage cell classes, show cell status, and tear down cells.
    /// With no subcommand, lists registered cells, refreshing until
    /// interrupted when run in a terminal (`--once` prints a single listing).
    #[clap(alias = "cell")]
    Cells(cells::Cells),
    /// Manage local myrmic runtimes.
    ///
    /// Subcommands list, start, stop, and inspect runtime instances, and print
    /// their logs. With no subcommand, lists known runtimes; given only a
    /// runtime name, prints that runtime's info.
    #[clap(alias = "runtime", alias = "rt")]
    Runtimes(runtimes::Runtimes),
    /// Show the nodes on the myrmic network.
    ///
    /// Lists every node seen on the network with its registry name, kind and
    /// tags, refreshing until interrupted when run in a terminal (`--once`
    /// prints a single listing).
    #[clap(alias = "nodes")]
    Network(network::Network),

    /// Query telemetry data.
    ///
    /// Subcommands print logs, traces, and metrics, change the log filter, set
    /// or clear the database retention, and stream live debug output.
    #[cfg(feature = "telemetry")]
    Telemetry(telemetry::Telemetry),

    /// List the build platforms supported by this CLI.
    ///
    /// Prints each triple.
    Platforms(platforms::Platforms),
}
