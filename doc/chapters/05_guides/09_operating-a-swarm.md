# Operating a swarm

Once your cells are built and deployed, you are operating a swarm: one or more runtimes on a network, joining into a single system, running your cells and holding their data. This guide covers what that looks like in practice - how to tell a runtime is ready, how nodes find each other and where cells land, how the swarm behaves when a node pauses or a clock drifts, what it costs to run, and the rough edges to plan around.

This guide is about operating Linux nodes. The figures here are lab measurements on small cloud instances (2 to 4 vCPU, Debian 12 and Ubuntu 24.04); treat them as what to expect on comparable hardware, not as guarantees, and measure your own workload.

## Knowing a runtime is ready

`myrmic runtimes start` does not return: it runs the runtime in the foreground until you stop it. The runtime is ready to take deployments once it logs its readiness line, about two seconds after you start it:

```text
INFO  runtime "default" ready (<id>)
```

On the first start you may also see one or two `WARN` lines about missing prior state - these are normal and can be ignored.

From another terminal, `myrmic runtimes list` confirms it independently: a runtime it reports as `running` is one you can deploy to. See the [`myrmic runtimes start`](../10_reference/02_myrmic-cli/04_runtimes/01_start.md) and [`myrmic runtimes list`](../10_reference/02_myrmic-cli/04_runtimes/02_list.md) references for synopsis, options and examples.

## Discovery, identity, and placement

Runtimes find each other on their own. Every runtime that can reach the others on the network joins one swarm, with no explicit join step, so two machines on the same segment form a swarm whether or not you intended it. `myrmic network status` shows the nodes a runtime currently sees. See the [`myrmic network status` reference](../10_reference/02_myrmic-cli/07_network/01_status.md) for synopsis, options and examples.

On a host where multicast is blocked, point the CLI at a Zenoh listener on a runtime instead. This skips multicast discovery for that invocation; repeat `--connect` to provide fallback endpoints:

```bash
myrmic --connect tcp/192.0.2.10:7447 cells status
```

The runtime must be configured to listen on that reachable endpoint under its `zenoh` configuration.

To keep a set of runtimes on one host apart from the others, for example for testing, give them their own multicast group under `zenoh.scouting.multicast.address` in their configuration, and point the CLI at it with `--multicast-group` (or `DEFAULT_MYRMIC_MULTICAST_GROUP`):

```bash
myrmic --multicast-group 239.1.2.3:7446 cells status
```

A separate group only keeps discovery apart; it is not a security boundary.

A runtime whose IP address changes rejoins by itself, with no restart, as long as it listens on an unspecified address - `tcp/0.0.0.0:7447` or `tcp/[::]:7447`, and the same under `tls/`. A listen endpoint that carries a host name or a concrete address is resolved once at startup and bound to the address that came back, so after the move it accepts nothing and only a restart clears it. Check which of the two your `zenoh` configuration declares before relying on this.

A runtime that qualifies checks the host's addresses on a timer - every ten seconds, unless [`zenoh.scouting.interface_poll_interval`](../10_reference/01_configuration/01_runtime-configuration.md#zenoh-advanced) says otherwise - and once they have moved it re-publishes the addresses it can be reached at, pushes the change to the peers it is still connected to, and rebuilds its discovery sockets. The push and the socket rebuild are independent: a host with no multicast interface at all still re-publishes its addresses. Expect the swarm to settle within a minute of the move: the poll has to notice it, the links to the old address have to expire, and the peers have to find each other again.

The runtime reports the outcome at `info`:

```text
INFO  Zenoh can be reached at: tcp/192.0.2.25:7447
```

That line is only visible where the log level lets it through, and so is everything else about the move. With neither `telemetry.logs.env_filter` nor `RUST_LOG` set, a runtime logs errors only - nothing about an address change reaches that level, including what goes wrong on the way, which is logged at `warn`: the host offering no usable interface, an address set that came back empty, a discovery socket that could not be rebound. On nodes whose address can move, set the filter to at least `info`, and wherever you narrow it keep these two targets carved out:

```text
info,zenoh::net::runtime::interface_monitor=debug,zenoh::net::runtime::orchestrator=info
```

If you silence the transport library with `zenoh=off`, put those two carve-outs after it - `zenoh=off` on its own drops the move entirely. The filter shipped in `swarm/configs/myrmic.jsonnet` and the one the CLI builds for `myrmic runtimes start` both already carry them.

Several shapes do not get the full effect, and a node in one of them gives no sign of that:

- A listen endpoint declared with a host name or a concrete address, as above, whatever the transport.
- Mutual TLS with certificates issued for IP addresses. See [Addresses that change](../11_security.md#addresses-that-change).
- A node with gossip scouting turned off (`zenoh.scouting.gossip.enabled: false`), on peers and routers alike. Such a node adopts its new addresses but announces them to nobody, so a peer it is still connected to is never told and has to rediscover it. Gossip is on by default and the shipped configurations leave it on.
- Any node running a release that predates the host interface poll, including 0.6.1.

A cell's SRN is swarm-wide. The same SRN names the same cell everywhere, so deploying a name that already exists addresses the existing cell rather than creating a second copy. Give distinct cells distinct names.

When you deploy, the swarm places the cell on a node that can run it, which is not necessarily the machine you ran the CLI on. `myrmic cells status` shows each deployed cell and the runtime it runs on, so you can see where a deploy landed. See the [`myrmic cells status` reference](../10_reference/02_myrmic-cli/06_cells/01_status.md) for synopsis, options and examples.

To constrain where a cell runs, tag the nodes that may host it and require those tags at deploy time with `--tag`. A cell that requires a tag is placed only on a node carrying it. See the [`myrmic deploy` reference](../10_reference/02_myrmic-cli/05_deploy.md) and the [`myrmic tags` reference](../10_reference/02_myrmic-cli/14_tags.md) for details.

To keep separate groups of machines from merging into one swarm, put them on separate network segments. Any runtime on the same segment joins, and this preview has no authentication between nodes, so the segment is the trust boundary. See the [Security](../11_security.md) page for the trust assumptions.

## Where a runtime listens

Runtimes find each other by multicast over UDP, on `224.0.0.224:7446`, and then connect over TCP to the endpoint each one listens on. Without `--listen`, and without `zenoh.listen.endpoints` in its configuration, a runtime listens on all interfaces on TCP port 7447 (`tcp/[::]:7447`). If that port is in use, for example by another runtime on the same machine, it warns and listens on a random port instead. Discovery tells the other runtimes which port it took, so on an open network nothing needs to be set.

Pin the port, so it has no such fallback, when:

- a firewall sits between the machines: open that TCP port, and allow UDP from the local network for discovery;
- the CLI or another host reaches the runtime with `--connect`, which needs the port in advance.

```bash
myrmic runtimes start --listen tcp/[::]:7447
```

Use the same port on every machine. `--listen` can be given more than once, and is merged with `zenoh.listen.endpoints` from the configuration file. To set the port in the runtime's configuration file instead of with the flag, see [`zenoh` in Runtime configuration](../10_reference/01_configuration/01_runtime-configuration.md#zenoh-advanced). Keep the address unspecified (`[::]` or `0.0.0.0`) rather than a host name or a concrete address, so the runtime survives a change of IP address (see [Discovery, identity, and placement](#discovery-identity-and-placement)). See the [`myrmic runtimes start` reference](../10_reference/02_myrmic-cli/04_runtimes/01_start.md).

## Timing and liveness

A node that goes silent is declared lost after roughly 60 to 70 seconds. A shorter pause, under about 45 seconds, is not treated as a loss, so a node that is briefly busy or paused stays in the swarm.

Two views update at different speeds. `network status` reflects transport liveness within seconds, while the cell view from `cells status` changes only after the swarm runs its periodic hygiene, so it lags behind. A node can already be gone from `network status` while it still appears under `cells status` for a short while.

Messages to an unreachable node are not dropped. Commands wait in the node's mailbox and are delivered once it reconnects. In our tests a healed partition delivered each command exactly once, but deduplication is not yet guaranteed - see [Guarantees](../08_guarantees.md) and write handlers that are safe to run twice.

If the node that holds one of the swarm's internal tables (the shared records that track what is deployed and where) disappears, operations that need it - `cells`, `send`, `network status` - can fail for up to a minute while the swarm moves that table to another node. This clears by itself; retrying after a few seconds succeeds.

## Durability and recovery

Cell state is durable across a process restart. In 0.4.0, state durability was verified against `kill -9`, power loss, and a full disk: acknowledged writes survived and the database recovered on the next start.

By default a cell's state is held as a single copy, so it is durable across a restart of its node but not across the loss of that node. Configure [replication](../10_reference/02_myrmic-cli/15_replicate.md) for a scope if you need state to outlive a node. See the [Guarantees](../08_guarantees.md) page for the exact durability contract.

After a hard stop, `myrmic runtimes list` may show a runtime as `stale`: its PID file outlived the process. Starting a runtime of the same name reclaims the entry. Note also that after a hard reset, runtime log lines can lag behind the state that was actually persisted, so trust the recovered database over the tail of the log.

## Clock synchronization

Runtimes stamp messages with a hybrid logical clock. A timestamp more than 500 ms ahead of the receiver's own is not dropped: the receiver swaps in its own and forwards the message. Run NTP or PTP on every node and target a second or two rather than milliseconds - real trouble starts around a minute of disagreement.

A runtime's clock only moves forward, so a forward jump lasts until the process restarts and re-seeds it, and correcting a large one can cost the node its running cells while the swarm briefly treats it as having gone away. After correcting a clock that had jumped forward, restart the runtime on that node; rows already written keep their future dates.

A node that can run cells also watches its peers' liveness leases and warns when its own clock looks out of step by more than a few seconds in either direction. Only such nodes report or are observed - routers, db-only, mqtt-only and gateway-only nodes do neither.

To check that your machines agree, and to keep them in step on a network without internet access, see the [Clock synchronization](./08_clock-synchronization.md) guide.

### Start runtimes after the clock is set

Because a runtime's clock only moves forward, start it only once its machine's clock is right. With chrony:

```bash
chronyc waitsync 30 0.5 && myrmic runtimes start
```

This waits until the clock is within half a second, trying up to 30 times about ten seconds apart. For a runtime [running as a service](#running-as-a-service), enable `chrony-wait.service` and add `time-sync.target` to the unit's `After=` and `Wants=` lines.

## Disk and storage

A runtime keeps its database, identity and logs under its data directory. See [what Myrmic writes to your machine](../01_quickstart/01_installation.md#what-myrmic-writes-to-your-machine) for the exact locations.

Watch free space. If the disk fills, the database enters a state it does not recover from on its own: the runtime keeps reporting success while writes no longer persist, and it must be restarted after space is freed. Monitor free space on nodes that hold data rather than relying on write calls to report the problem.

Retained telemetry is the main driver of database growth over time, and retention is off by default. See [Telemetry retention](./10_observability.md#telemetry-retention) for how to set a retention period and what it costs.

## Running in containers

A runtime in a container is invisible to the LAN unless it shares the host's network, because swarm discovery relies on reaching peers on the local segment. Run the container with host networking:

```bash
docker run --network host <image>
```

Without it, the runtime starts and looks healthy but never joins the swarm on the host's network.

## Running as a service

To keep a runtime up across reboots, run it under systemd. Because `myrmic runtimes start` stays in the foreground, a plain service type works:

```ini
[Unit]
Description=Myrmic runtime
After=network-online.target
Wants=network-online.target

[Service]
ExecStart=/usr/bin/myrmic runtimes start
Restart=on-failure
User=myrmic

[Install]
WantedBy=multi-user.target
```

Two things differ from an interactive start:

- **PID file and data locations.** A service usually runs without `$XDG_RUNTIME_DIR`, so its PID file goes to `$TMPDIR/myrmic-<user>/` instead, and its data directory is that of the service user. See [what Myrmic writes to your machine](../01_quickstart/01_installation.md#what-myrmic-writes-to-your-machine).
- **CLI visibility.** `myrmic runtimes list` and `myrmic runtimes stop` only see runtimes started by the same user. A runtime running as another service user is managed with `systemctl`, not with the CLI.

For cells to come back when the service restarts, deploy them with a restart policy (`--policy on-error` or `--policy always`) rather than the default `never`. See the [`myrmic deploy` reference](../10_reference/02_myrmic-cli/05_deploy.md) for the policy options.

## Resource footprint

A runtime doing nothing but holding one deployed cell is small. Measured on a 4 vCPU instance:

| Metric | Idle runtime, one cell |
|---|---|
| Resident memory (RSS) | ~49 MB |
| CPU | ~0.7 % |
| Data directory on disk | ~164 KB |

Memory grows once the runtime is doing real work, and telemetry retention is the main driver: retained logs and traces are kept for querying rather than dropped. In one three-hour soak with retention enabled, resident memory reached about 84 MB. That is a single sample taken at the end of the run, so read it as an indication that retention pushes memory into the tens of megabytes over hours, not as a precise growth curve. If a runtime's memory matters to you, keep telemetry retention modest and measure it under your own workload.

## Current limitations

Three operational states in this preview need a manual restart to clear:

- A full disk requires a runtime restart after space is freed (see [Disk and storage](#disk-and-storage)).
- A forward clock jump requires a runtime restart after the clock is corrected (see [Clock synchronization](#clock-synchronization)).
- An IP address change requires a restart on a node that listens on a named or concrete endpoint rather than an unspecified one, and on a node running mutual TLS with certificates issued for IP addresses, which also needs a re-issued certificate (see [Addresses that change](../11_security.md#addresses-that-change)). A node that listens on `0.0.0.0` or `[::]` rejoins without one; with gossip scouting off it rejoins but tells nobody, so its peers have to rediscover it. See [Discovery, identity, and placement](#discovery-identity-and-placement) for the full list.

Runtimes find each other only by multicast. Where multicast does not pass - between subnets or VLANs, over most VPNs and cloud networks, on Wi-Fi with client isolation - they do not find each other, and nothing reports it. There, give each runtime a fixed port and point the others at it with `--connect`, a global flag that goes before `runtimes start`: `myrmic --connect tcp/192.0.2.10:7447 runtimes start --listen tcp/[::]:7447`. See [Where a runtime listens](#where-a-runtime-listens).

## See also

- [Observability](./10_observability.md)
- [Guarantees](../08_guarantees.md)
- [Security](../11_security.md)
- [Myrmic CLI reference](../10_reference/02_myrmic-cli.md)
- [Runtime configuration reference](../10_reference/01_configuration/01_runtime-configuration.md)
