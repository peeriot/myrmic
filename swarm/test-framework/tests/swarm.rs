//! Tests of [`test_framework::swarm`] with CLI runtimes on the host. They need a built `myrmic`
//! binary (see [`test_framework::resolve_binary!`]).

use std::{
    net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket},
    num::NonZeroU16,
    time::{Duration, Instant},
};

use anyhow::Context;
use cell_protocol::{ArtifactPlatform, ClassInfo, replication::runtime_tag};
use claims::assert_err;
use introspection_client::v1::Client;
use test_framework::{
    World, host, in_process,
    myrmic::{self, Error, Myrmic, cell::CellSpec, log},
    overlay::Overlay,
    start_runtimes,
    swarm::{
        Rt, Swarm, cell,
        rt::{Running, Stopped},
    },
    wait::DEFAULT_TIMEOUT,
    wait_for,
};
use zenoh::config::ZenohId;

/// a running CLI runtime of a swarm
type CliRt = Rt<myrmic::RunningRt<myrmic::Local>>;

/// a swarm of three CLI runtimes on one group, started
async fn three_runtimes() -> anyhow::Result<(Swarm, [CliRt; 3])> {
    let group = Overlay::new(&World::local()).new_multicast_group();
    let swarm = Swarm::new(&group).await;
    let a = swarm.add(swarm.get_myrmic().runtime());
    let b = swarm.add(swarm.get_myrmic().runtime());
    let c = swarm.add(swarm.get_myrmic().runtime());
    start_runtimes!(swarm; a, b, c);
    Ok((swarm, [a, b, c]))
}

/// The swarm is really connected: the orchestrator places a cell on each of its runtimes.
#[tokio::test(flavor = "multi_thread")]
async fn cells_are_placed_on_every_runtime() -> anyhow::Result<()> {
    let (swarm, runtimes) = three_runtimes().await?;
    let cell = new_cell(swarm.get_myrmic()).await?;

    for runtime in &runtimes {
        let zid = runtime.get_zid();
        let placed_on = deploy_pinned(swarm.get_myrmic(), &cell, zid).await?;
        assert_eq!(placed_on, zid.to_string(), "the cell pinned to {zid}");
    }
    Ok(())
}

/// Two swarms started side by side don't see each other: each one's start checks that exactly
/// its own runtimes answer, and neither can place a cell on the other's runtime.
#[tokio::test(flavor = "multi_thread")]
async fn parallel_swarms_are_isolated() -> anyhow::Result<()> {
    let (one, other) = tokio::join!(three_runtimes(), three_runtimes());
    let (one, _one_runtimes) = one?;
    let (_other, [other_a, _other_b, _other_c]) = other?;
    let cell = new_cell(one.get_myrmic()).await?;

    let foreign = runtime_tag(other_a.get_zid().into());
    let deployed = one
        .get_myrmic()
        .cell(cell.as_path())
        .tags(&[&foreign])
        .deploy()
        .await;
    let stderr = match deployed {
        Err(Error::Cli { stderr }) => stderr,
        Err(err) => panic!("the deploy failed without the CLI failing: {err}"),
        Ok(cell) => panic!(
            "a cell pinned to the other swarm's runtime was deployed: {}",
            cell.get_output().expect("the CLI deployed it")
        ),
    };
    assert!(
        stderr.contains(&format!("missing required tags [{foreign}]")),
        "the deploy failed for another reason than the missing runtime: {stderr}"
    );
    Ok(())
}

/// A killed runtime comes back under the same zid, and cells can be placed on it again.
#[tokio::test(flavor = "multi_thread")]
async fn a_killed_runtime_restarts_under_the_same_zid() -> anyhow::Result<()> {
    let (swarm, [_a, b, _c]) = three_runtimes().await?;
    let zid = b.get_zid();

    let b = b.stop_with(|rt| rt.kill()).await?;
    let b = b.start().await?;
    assert_eq!(b.get_zid(), zid);

    let cell = new_cell(swarm.get_myrmic()).await?;
    let placed_on = deploy_pinned(swarm.get_myrmic(), &cell, zid).await?;
    assert_eq!(placed_on, zid.to_string());
    Ok(())
}

/// A runtime's log outlives it: after a kill, its stopped handle still reads what it logged.
#[tokio::test(flavor = "multi_thread")]
async fn a_killed_runtimes_log_stays_readable() -> anyhow::Result<()> {
    /// what every runtime logs at info level when it starts (`swarm/src/lib.rs`)
    const STARTED: &str = "Session created";

    let group = Overlay::new(&World::local()).new_multicast_group();
    let swarm = Swarm::new(&group).await;
    let runtime = swarm.add(swarm.get_myrmic().runtime());
    start_runtimes!(swarm; runtime);

    let runtime = runtime.stop_with(|rt| rt.kill()).await?;
    let log = runtime.get_log().get_lines().await;
    anyhow::ensure!(
        log.iter().any(|line| line.contains(STARTED)),
        "the killed runtime's log lacks `{STARTED}`: {log:?}"
    );
    Ok(())
}

/// A field that a runtime's log call added is read from the line by its name: here the subject of
/// the replicator that received a replication message, for the `sys` namespace, which every
/// runtime replicates.
#[tokio::test(flavor = "multi_thread")]
async fn a_log_lines_field_is_read_by_its_name() -> anyhow::Result<()> {
    /// where the replicator logs, at debug level, each message it receives
    /// (`db/src/replication.rs`)
    const REPLICATION: &str = "db::replication";
    /// what that line says
    const RECEIVED: &str = "Received";
    /// how the line names the replicator of the `sys` namespace
    const SYS: &str = "sys/*/*";

    let telemetry = swarm_telemetry::TelemetryConfig {
        logs: swarm_telemetry::config::logs::Config {
            env_filter: Some(format!("info,{REPLICATION}=debug")),
            ..Default::default()
        },
        ..Default::default()
    };
    let group = Overlay::new(&World::local()).new_multicast_group();
    let swarm = Swarm::new(&group).await;
    let a = swarm.add(swarm.get_myrmic().runtime().telemetry(telemetry));
    let b = swarm.add(swarm.get_myrmic().runtime());
    let mut cursor = log::Cursor::start([a.get_log()]).await;
    start_runtimes!(swarm; a, b);

    let started = Instant::now();
    let mut subject = None;
    while subject.as_deref() != Some(SYS) && started.elapsed() < DEFAULT_TIMEOUT {
        let line = cursor
            .get_next_timeout(DEFAULT_TIMEOUT)
            .await
            .context("`a` logged nothing more")?;
        let received = line.target == REPLICATION
            && line
                .message
                .as_deref()
                .is_some_and(|message| message.contains(RECEIVED));
        if received {
            subject = Some(line.get_field::<String>("subject")?);
        }
    }
    anyhow::ensure!(
        subject.as_deref() == Some(SYS),
        "`a` logged no message received for `{SYS}`, last for {subject:?}"
    );
    Ok(())
}

/// A runtime moved to a group of its own comes back cut off: the swarm's runtimes no longer
/// reach it, and it reaches none of them.
#[tokio::test(flavor = "multi_thread")]
async fn a_runtime_moved_to_its_own_group_is_cut_off() -> anyhow::Result<()> {
    let overlay = Overlay::new(&World::local());
    let group = overlay.new_multicast_group();
    let swarm = Swarm::new(&group).await;
    let a = swarm.add(swarm.get_myrmic().runtime());
    let b = swarm.add(swarm.get_myrmic().runtime());
    start_runtimes!(swarm; a, b);

    let b = b.stop_with(|rt| rt.kill()).await?;
    let alone = overlay.new_multicast_group();
    overlay.set_group(&b, &alone);
    let b = b.start_without_check().await?;

    // `a` answers alone, linked to nobody: `b` is expected to stay silent
    swarm.wait_until_connected().await?;
    let lone = Client::new(
        zenoh::open(alone.get_zenoh_config())
            .await
            .map_err(|err| anyhow::anyhow!("failed to open a zenoh session: {err}"))?,
    )
    .await;
    let status = wait_for(DEFAULT_TIMEOUT, "the cut-off runtime to answer", || async {
        lone.swarm_status()
            .await
            .expect("failed to query the status on the lone group")
            .into_iter()
            .find(|status| status.id == b.get_zid())
    })
    .await?;
    assert!(
        status.peers.is_empty() && status.routers.is_empty(),
        "the cut-off runtime is linked to {:?} and {:?}",
        status.peers,
        status.routers
    );
    Ok(())
}

/// A runtime attached by a connect links to its target: the target lists it as its peer.
#[tokio::test(flavor = "multi_thread")]
async fn a_connected_runtime_links_to_its_target() -> anyhow::Result<()> {
    let overlay = Overlay::new(&World::local());
    let group = overlay.new_multicast_group();
    let target = in_process::StoppedRt::new(&group).orchestration();
    let to_target = overlay.connect_to(&target);
    let target = target.start().await?;
    let connected = host::Local
        .myrmic_isolated(to_target)
        .runtime()
        .start()
        .await?;

    let client = Client::new(target.get_session().clone()).await;
    wait_for(
        DEFAULT_TIMEOUT,
        "the target to list the connected runtime",
        || async {
            let status = client
                .own_status()
                .await
                .expect("failed to query the target's own status");
            status.peers.contains(&connected.get_zid()).then_some(())
        },
    )
    .await?;
    Ok(())
}

/// A runtime that connects to one member of a group ends up linked to all of the group: zenoh's
/// gossip tells it about its target's links, and it connects to them. The swarm's check expects
/// exactly that, so its start only returns when the links are there.
#[tokio::test(flavor = "multi_thread")]
async fn a_connected_runtime_links_to_its_targets_whole_group() -> anyhow::Result<()> {
    let overlay = Overlay::new(&World::local());
    let group = overlay.new_multicast_group();
    let swarm = Swarm::new(&group).await;
    let target = in_process::StoppedRt::new(&group).orchestration();
    let to_target = overlay.connect_to(&target);
    let target = swarm.add(target);
    let other = swarm.add(in_process::StoppedRt::new(&group).orchestration());
    let connected = swarm.add(in_process::StoppedRt::new(to_target).orchestration());
    start_runtimes!(swarm; target, other, connected);
    Ok(())
}

/// A device reaches a runtime at the loopback address set for it, from outside the overlay.
#[tokio::test(flavor = "multi_thread")]
async fn a_device_reaches_a_runtime_at_its_loopback_address() -> anyhow::Result<()> {
    device_reaches_runtime_at(Ipv4Addr::LOCALHOST).await
}

/// A device reaches a runtime at the test machine's LAN address set for it, the way a board with
/// that address built into its firmware dials it.
#[tokio::test(flavor = "multi_thread")]
async fn a_device_reaches_a_runtime_at_its_lan_address() -> anyhow::Result<()> {
    device_reaches_runtime_at(get_lan_address()?).await
}

/// A class registered with an AOT carries it: the class registry lists the AOT under its
/// platform.
#[tokio::test(flavor = "multi_thread")]
async fn a_class_is_registered_with_its_aots() -> anyhow::Result<()> {
    let group = Overlay::new(&World::local()).new_multicast_group();
    let swarm = Swarm::new(&group).await;
    let runtime = swarm.add(in_process::StoppedRt::new(&group).orchestration().db());
    start_runtimes!(swarm; runtime);
    let dir = tempfile::tempdir()?;
    let wasm = dir.path().join("empty.wasm");
    std::fs::write(&wasm, EMPTY_WASM_MODULE)?;
    let aot = dir.path().join("empty.aot");
    std::fs::write(&aot, [0xA0])?;

    swarm
        .register(&cell::Binaries::from_file(&wasm).aot(ArtifactPlatform::Riscv32imac, &aot))
        .await?;

    let sorg = swarm.get_sorg();
    let class = sorg
        .resolve_class_name("empty.wasm")
        .await?
        .context("the wasm's name is bound to the class")?;
    let Some(ClassInfo::Wasm { aot, .. }) = sorg.get_class_info(class).await? else {
        anyhow::bail!("the class is no wasm class");
    };
    assert!(aot.contains_key(&ArtifactPlatform::Riscv32imac));
    Ok(())
}

/// the smallest valid wasm module: its header, no sections
const EMPTY_WASM_MODULE: [u8; 8] = *b"\0asm\x01\0\0\0";

/// Waiting for a runtime with the tags one of the swarm's runtimes has finds it.
#[tokio::test(flavor = "multi_thread")]
async fn waiting_for_a_runtime_finds_one_with_its_tags() -> anyhow::Result<()> {
    let group = Overlay::new(&World::local()).new_multicast_group();
    let swarm = Swarm::new(&group).await;
    let runtime = swarm.add(swarm.get_myrmic().runtime().tags(&["gpu"]));
    start_runtimes!(swarm; runtime);

    swarm.wait_for_runtime(&["gpu"], DEFAULT_TIMEOUT).await?;
    Ok(())
}

/// Waiting for a runtime with tags no runtime has gives up after its timeout.
#[tokio::test(flavor = "multi_thread")]
async fn waiting_for_a_runtime_none_matches_times_out() -> anyhow::Result<()> {
    let group = Overlay::new(&World::local()).new_multicast_group();
    let swarm = Swarm::new(&group).await;
    let runtime = swarm.add(swarm.get_myrmic().runtime().tags(&["gpu"]));
    start_runtimes!(swarm; runtime);

    assert_err!(
        swarm
            .wait_for_runtime(&["fpga"], Duration::from_secs(1))
            .await
    );
    Ok(())
}

/// a TCP port free on the test's machine right now
fn free_port() -> std::io::Result<NonZeroU16> {
    let port = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?
        .local_addr()?
        .port();
    Ok(NonZeroU16::new(port).expect("the system picks no port 0"))
}

/// The test machine's address on its network: the one it sends from towards an address beyond
/// it. Connecting a UDP socket sends nothing; it only asks the system for the route, here to an
/// address of TEST-NET-1, which no network uses.
fn get_lan_address() -> anyhow::Result<Ipv4Addr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    socket
        .connect((Ipv4Addr::new(192, 0, 2, 1), 9))
        .context("the test's machine has no route beyond it")?;
    let SocketAddr::V4(local) = socket.local_addr()? else {
        panic!("a socket bound to an IPv4 address has an IPv6 one");
    };
    Ok(*local.ip())
}

/// Start a runtime on the test's machine that a device reaches at `ip` and a free port, and wait
/// until it answers a device that dials it there.
async fn device_reaches_runtime_at(ip: Ipv4Addr) -> anyhow::Result<()> {
    let overlay = Overlay::new(&World::local());
    let runtime = in_process::StoppedRt::new(&overlay.new_multicast_group());
    let address = SocketAddrV4::new(ip, free_port()?.get());
    overlay.set_device_address(&runtime, address);
    let runtime = runtime.start().await?;

    wait_until_answers_at(address, runtime.get_zid()).await
}

/// Wait until the runtime `zid` answers a zenoh client that dials `address` from outside the
/// overlay, as a device would; fails if it doesn't within [`DEFAULT_TIMEOUT`].
async fn wait_until_answers_at(address: SocketAddrV4, zid: ZenohId) -> anyhow::Result<()> {
    let mut config = zenoh::Config::default();
    for (key, value) in [
        ("mode", r#""client""#.to_owned()),
        ("connect/endpoints", format!(r#"["tcp/{address}"]"#)),
        ("scouting/multicast/enabled", "false".to_owned()),
    ] {
        config
            .insert_json5(key, &value)
            .map_err(|err| anyhow::anyhow!("invalid zenoh config {key}: {err}"))?;
    }
    let outside = zenoh::open(config)
        .await
        .map_err(|err| anyhow::anyhow!("failed to dial {address}: {err}"))?;
    let client = Client::new(outside).await;
    wait_for(
        DEFAULT_TIMEOUT,
        "the runtime to answer at its address",
        || async {
            let statuses = client
                .swarm_status()
                .await
                .expect("failed to query the swarm's status");
            statuses.iter().any(|status| status.id == zid).then_some(())
        },
    )
    .await?;
    Ok(())
}

/// a fresh cell from `myrmic new`, against the SDK in this checkout: the git default pins the
/// revision the CLI was built from, which only exists once pushed to the myrmic remote
async fn new_cell(myrmic: &Myrmic<myrmic::Local>) -> anyhow::Result<CellSpec<myrmic::Local>> {
    let name = format!("Cell{}", uuid::Uuid::new_v4().simple());
    let sdk = concat!(env!("CARGO_MANIFEST_DIR"), "/../../sdk/myrmic-sdk");
    Ok(myrmic.new_cell(&name, Some(sdk)).await?)
}

/// Deploy `cell` pinned to the runtime `zid` by its runtime tag; returns the runtime `myrmic
/// deploy` reports it was placed on. The deployed cell is deleted again on return.
async fn deploy_pinned(
    myrmic: &Myrmic<myrmic::Local>,
    cell: &CellSpec<myrmic::Local>,
    zid: ZenohId,
) -> anyhow::Result<String> {
    let tag = runtime_tag(zid.into());
    let deployed = myrmic.cell(cell.as_path()).tags(&[&tag]).deploy().await?;
    let output = deployed.get_output().expect("the CLI deployed it");
    Ok(output
        .lines()
        .find_map(|line| {
            line.strip_prefix("INFO  ")?
                .strip_prefix("deployed cell (srn = ")?
                .split_once(", runtime = ")?
                .1
                .strip_suffix(')')
        })
        .unwrap_or_else(|| panic!("`myrmic deploy` reported no runtime: {output}"))
        .to_owned())
}
