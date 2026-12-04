//! Native bridge cell tests, driven on the standalone cell path (`deploy_http_bridge`/
//! `deploy_mqtt_bridge`/`undeploy_cell`), not through an app deployment. These are the
//! early-verification signal for the native bridge rebuild: a deploy -> round-trip ->
//! undeploy cycle for both bridge kinds, plus the deploy/undeploy edge cases.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::time::Duration;

use anyhow::Context as _;
use cell_protocol::{Gen, PlacementEntry, PlacementKind};
use claims::{assert_err, assert_none};
use sorg_client::EventQueue;
use sorg_common::{
    BodyTemplate, DeploymentError, FenceOutcome, HttpBridgeApi, MqttBridge, PlacementClaimOutcome,
    RequirementTags, WireHttpEndpoint, WireHttpRequestTemplate, WireHttpResponseVariant,
    WireMqttEgress, WireMqttIngress, claim_placement, commit_placement,
};
use test_framework::{
    host, myrmic::mqtt::MqttBroker, setup::start_in_process_node, swarm::SorgExt, wait::wait_for,
};
use tokio::time::Instant;

use super::start_full_node;
use crate::integration::to_sri;
use http_mock::HttpMockHandle;
use outage_proxy::MqttOutageProxy;

mod http_mock;
mod outage_proxy;

const HTTP_BRIDGE_SRI: &str = "standalone_http_bridge";
const MQTT_BRIDGE_SRI: &str = "standalone_mqtt_bridge";

fn http_bridge_api(cell_name: &str, base_url: &str) -> HttpBridgeApi {
    HttpBridgeApi {
        cell_name: cell_name.to_owned(),
        base_url: base_url.to_owned(),
        endpoints: vec![WireHttpEndpoint {
            id: "fetch_data".to_owned(),
            request: WireHttpRequestTemplate {
                method: "POST".to_owned(),
                path: "/api/data".parse().unwrap(),
                query: BTreeMap::new(),
                headers: BTreeMap::new(),
                body: None,
                timeout_ms: None,
            },
            response: BTreeMap::from([(
                200,
                WireHttpResponseVariant {
                    headers: BTreeMap::new(),
                    body: Some(BodyTemplate::String("body".to_owned())),
                },
            )]),
        }],
    }
}

/// Start an MQTT broker on a free port, which acts like an external broker in the tests: not one
/// a swarm plugin provides. Returns it with the URL a bridge reaches it under.
async fn start_broker() -> (MqttBroker, u16) {
    let port = host::Local.get_free_port().get();
    (MqttBroker::start(port).await, port)
}

/// Waits until the mock server has received at least one `POST {endpoint_path}`. The bridge's
/// outbound call is fire-and-forget, so it lands some time after the command.
async fn wait_for_post(mock_server: &HttpMockHandle, endpoint_path: &str) -> anyhow::Result<()> {
    let Ok(()) = wait_for(
        Duration::from_millis(2500),
        &format!("a POST to {endpoint_path} on the mock server"),
        || async {
            Ok::<_, Infallible>(
                (mock_server.received_post_count(endpoint_path).await >= 1).then_some(()),
            )
        },
    )
    .await?;
    Ok(())
}

/// Deploy an HTTP bridge cell natively, drive its outbound HTTP call via a fire-and-forget
/// command, then undeploy and verify the cell is gone and stops calling out.
///
/// Commands no longer return a value (fire-and-forget) and egress bridges return `Ok(None)`,
/// so the bridge's work is observed at its external edge instead: the mock HTTP server
/// records the outbound POST the bridge makes.
#[test_framework::test(worker_threads = 1)]
async fn http_bridge_deploy_round_trip_undeploy() -> anyhow::Result<()> {
    // Arrange — orch + exec + db, plus an HTTP mock server
    let (swarm, _node) = start_full_node().await?;
    let sorg = swarm.get_sorg();

    let mock_server = HttpMockHandle::start().await;
    mock_server
        .expect_post("/api/data", b"native-bridge-ok".to_vec())
        .await;

    // Act I — deploy the bridge cell directly, no application wrapper
    sorg.deploy_http_bridge(
        to_sri(HTTP_BRIDGE_SRI),
        http_bridge_api(HTTP_BRIDGE_SRI, mock_server.url()),
        RequirementTags::default(),
    )
    .await?;

    // Assert I — registered natively, keyed by its own sri
    assert!(sorg.placement_exists(&to_sri(HTTP_BRIDGE_SRI)).await?);
    let entry = sorg
        .get_placement(&to_sri(HTTP_BRIDGE_SRI))
        .await?
        .context("http bridge cell should be registered after deploy")?;
    let PlacementKind::Bridge { sri } = &entry.kind else {
        panic!("expected Bridge placement, got {:?}", entry.kind);
    };
    assert_eq!(sri, &to_sri(HTTP_BRIDGE_SRI));

    // Act II — command the bridge to make its outbound call (fire-and-forget)
    sorg.send(HTTP_BRIDGE_SRI, "fetch_data", None).await?;

    // Assert II — the bridge actually called out to the mock server. Fire-and-forget is
    // async, so wait until the request lands.
    wait_for_post(&mock_server, "/api/data").await?;
    assert_eq!(
        mock_server.received_post_count("/api/data").await,
        1,
        "bridge should have made exactly one outbound POST to /api/data"
    );

    // Act III — undeploy the native bridge cell
    sorg.undeploy_cell(to_sri(HTTP_BRIDGE_SRI)).await?;

    // Assert III — deregistered, and no longer calls out. Commanding the now-gone
    // bridge is rejected (it is no longer in the registry), and no further outbound
    // request reaches the mock server.
    assert!(!sorg.placement_exists(&to_sri(HTTP_BRIDGE_SRI)).await?);
    let err = assert_err!(
        sorg.send(HTTP_BRIDGE_SRI, "fetch_data", None).await,
        "commanding an undeployed bridge should be rejected"
    )
    .to_string();
    assert!(
        err.contains("has no placement"),
        "expected a 'has no placement' error, got: {err}"
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        mock_server.received_post_count("/api/data").await,
        1,
        "no further outbound POST should occur after the bridge is undeployed"
    );
    Ok(())
}

/// Deploy an MQTT bridge cell natively, round-trip an ingress message from an external
/// broker into a cell event, then undeploy and verify ingress no longer reaches anything.
#[test_framework::test(worker_threads = 1)]
async fn mqtt_bridge_deploy_round_trip_undeploy() -> anyhow::Result<()> {
    const INGRESS_TOPIC: &str = "test/standalone/ingress";
    const INGRESS_EVENT: &str = "standalone_mqtt_ingress";

    // Arrange — orch + exec + db, plus an external-looking MQTT broker
    let (swarm, _node) = start_full_node().await?;
    let sorg = swarm.get_sorg();
    let (broker, broker_port) = start_broker().await;

    let bridge = MqttBridge {
        cell_name: MQTT_BRIDGE_SRI.to_owned(),
        broker: format!("mqtt://localhost:{broker_port}"),
        ingress: vec![WireMqttIngress {
            id: INGRESS_EVENT.to_owned(),
            topic: INGRESS_TOPIC.to_owned(),
            qos: None,
            payload: BodyTemplate::String("payload".to_owned()),
        }],
        egress: vec![],
    };

    // Act I — deploy the bridge cell directly, no application wrapper
    sorg.deploy_mqtt_bridge(to_sri(MQTT_BRIDGE_SRI), bridge, RequirementTags::default())
        .await?;

    // Assert I — registered natively, keyed by its own sri
    assert!(sorg.placement_exists(&to_sri(MQTT_BRIDGE_SRI)).await?);
    let entry = sorg
        .get_placement(&to_sri(MQTT_BRIDGE_SRI))
        .await?
        .context("mqtt bridge cell should be registered after deploy")?;
    let PlacementKind::Bridge { sri } = &entry.kind else {
        panic!("expected Bridge placement, got {:?}", entry.kind);
    };
    assert_eq!(sri, &to_sri(MQTT_BRIDGE_SRI));

    // Act II — round-trip an ingress message from the external broker
    let mut event_queue = sorg.subscribe(INGRESS_EVENT).await?;
    tokio::time::sleep(Duration::from_millis(250)).await;
    broker
        .publish(INGRESS_TOPIC, b"hello from native mqtt bridge".to_vec())
        .await;

    // Assert II — the bridge decoded the raw mqtt payload and published a cell event as
    // a JSON object keyed by the ingress payload's placeholder name.
    let received = event_queue.receive().await?;
    let payload = String::from_utf8(received)?;
    assert_eq!(payload, r#"{"payload":"hello from native mqtt bridge"}"#);

    // Act III — undeploy the native bridge cell
    sorg.undeploy_cell(to_sri(MQTT_BRIDGE_SRI)).await?;

    // Assert III — deregistered, and ingress no longer produces an event
    assert!(!sorg.placement_exists(&to_sri(MQTT_BRIDGE_SRI)).await?);
    broker
        .publish(INGRESS_TOPIC, b"should not be forwarded".to_vec())
        .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_none!(event_queue.try_receive().await?);
    Ok(())
}

/// Publishes `payload` on `topic` every 500 ms until the bridge turns it into a cell
/// event. Retrying makes the first successful round trip the observable condition
/// instead of a guessed sleep; events from earlier publishes are skipped, so a caller
/// can prove a round trip before and again after an outage.
async fn mqtt_ingress_round_trip(
    broker: &MqttBroker,
    event_queue: &mut EventQueue,
    topic: &str,
    payload: &str,
    timeout: Duration,
) -> anyhow::Result<()> {
    let expected = format!(r#"{{"payload":"{payload}"}}"#);
    let deadline = Instant::now() + timeout;
    loop {
        broker.publish(topic, payload.as_bytes().to_vec()).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        let events = event_queue.try_receive_batch(64).await?;
        if events.iter().any(|event| event == expected.as_bytes()) {
            return Ok(());
        }
        assert!(
            Instant::now() < deadline,
            "no `{payload}` ingress event within {timeout:?} while publishing to `{topic}`"
        );
    }
}

/// A broker outage must not kill the bridge. Once the broker is back, ingress on the
/// re-subscribed topic reaches the cell again, and egress commands sent during and after
/// the outage reach the broker.
#[test_framework::test(worker_threads = 1)]
async fn mqtt_bridge_reconnects_after_broker_outage() -> anyhow::Result<()> {
    const BRIDGE_SRI: &str = "outage_mqtt_bridge";
    const INGRESS_TOPIC: &str = "test/outage/ingress";
    const INGRESS_EVENT: &str = "outage_mqtt_ingress";
    const EGRESS_TOPIC: &str = "test/outage/egress";
    const EGRESS_COMMAND: &str = "outage_mqtt_egress";
    const OUTAGE: Duration = Duration::from_secs(3);
    // Covers the 1 s + 2 s + 4 s reconnect backoff and the 2 s mailbox poll, and keeps
    // a failure inside nextest's 40 s budget so it reports the assertion, not a kill.
    const RECOVERY_TIMEOUT: Duration = Duration::from_secs(15);

    // Arrange — the bridge reaches the broker through a proxy whose link can be cut
    let (swarm, _node) = start_full_node().await?;
    let sorg = swarm.get_sorg();
    let (broker, broker_port) = start_broker().await;
    let mut egress = broker.subscribe(EGRESS_TOPIC).await;
    let proxy = MqttOutageProxy::start(broker_port).await;

    let bridge = MqttBridge {
        cell_name: BRIDGE_SRI.to_owned(),
        broker: proxy.broker_url(),
        ingress: vec![WireMqttIngress {
            id: INGRESS_EVENT.to_owned(),
            topic: INGRESS_TOPIC.to_owned(),
            qos: None,
            payload: BodyTemplate::String("payload".to_owned()),
        }],
        egress: vec![WireMqttEgress {
            id: EGRESS_COMMAND.to_owned(),
            topic: EGRESS_TOPIC.parse().map_err(anyhow::Error::msg)?,
            qos: None,
            payload: BodyTemplate::String("payload".to_owned()),
        }],
    };
    sorg.deploy_mqtt_bridge(to_sri(BRIDGE_SRI), bridge, RequirementTags::default())
        .await?;
    let mut event_queue = sorg.subscribe(INGRESS_EVENT).await?;

    // Assert I — ingress works before the outage
    mqtt_ingress_round_trip(
        &broker,
        &mut event_queue,
        INGRESS_TOPIC,
        "before",
        RECOVERY_TIMEOUT,
    )
    .await?;

    // Act — the broker goes away for a while; a command is sent while it is gone
    proxy.cut();
    tokio::time::sleep(OUTAGE / 2).await;
    sorg.send(BRIDGE_SRI, EGRESS_COMMAND, Some(br#"{"payload":"during"}"#))
        .await?;
    tokio::time::sleep(OUTAGE / 2).await;
    proxy.restore();

    // Assert II — ingress reaches the cell again on the re-subscribed topic
    mqtt_ingress_round_trip(
        &broker,
        &mut event_queue,
        INGRESS_TOPIC,
        "after",
        RECOVERY_TIMEOUT,
    )
    .await?;

    // Assert III — the egress sent during the outage and one sent after it both reach
    // the broker, in order
    sorg.send(BRIDGE_SRI, EGRESS_COMMAND, Some(br#"{"payload":"after"}"#))
        .await?;
    let published = egress
        .recv_n(2, RECOVERY_TIMEOUT)
        .await
        .map_err(anyhow::Error::msg)
        .context("egress did not reach the broker")?;
    assert_eq!(published, vec![b"during".to_vec(), b"after".to_vec()]);
    // and nothing else, e.g. the outage's message sent twice
    assert_none!(egress.recv_timeout(Duration::from_millis(250)).await);
    Ok(())
}

/// Collects `count` events within 10 s, waits a moment for stragglers, and returns every
/// event payload received, sorted, so the caller's equality check also catches extras.
async fn received_events(
    event_queue: &mut EventQueue,
    count: usize,
) -> anyhow::Result<Vec<String>> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut events = Vec::new();
    while events.len() < count {
        assert!(
            Instant::now() < deadline,
            "expected {count} events within 10s, got {events:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
        events.extend(event_queue.try_receive_batch(64).await?);
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    events.extend(event_queue.try_receive_batch(64).await?);

    let mut events = events
        .into_iter()
        .map(String::from_utf8)
        .collect::<Result<Vec<_>, _>>()?;
    events.sort();
    Ok(events)
}

/// Ingress filters match with MQTT semantics: `+` matches one level and `#` the rest, an
/// exact topic keeps working, and a publish that matches no filter reaches no event.
#[test_framework::test(worker_threads = 1)]
async fn mqtt_bridge_wildcard_ingress_matches_filters() -> anyhow::Result<()> {
    const BRIDGE_SRI: &str = "wildcard_mqtt_bridge";
    const PLUS_EVENT: &str = "wildcard_plus_ingress";
    const HASH_EVENT: &str = "wildcard_hash_ingress";
    const EXACT_EVENT: &str = "wildcard_exact_ingress";

    // Arrange — one bridge with a `+`, a `#` and an exact ingress; the exact one is last,
    // so once it delivers the broker has processed all three subscriptions
    let (swarm, _node) = start_full_node().await?;
    let sorg = swarm.get_sorg();
    let (broker, broker_port) = start_broker().await;

    let ingress = |id: &str, topic: &str| WireMqttIngress {
        id: id.to_owned(),
        topic: topic.to_owned(),
        qos: None,
        payload: BodyTemplate::String("payload".to_owned()),
    };
    let bridge = MqttBridge {
        cell_name: BRIDGE_SRI.to_owned(),
        broker: format!("mqtt://localhost:{broker_port}"),
        ingress: vec![
            ingress(PLUS_EVENT, "plant/+/temp"),
            ingress(HASH_EVENT, "site/#"),
            ingress(EXACT_EVENT, "exact/topic"),
        ],
        egress: vec![],
    };
    sorg.deploy_mqtt_bridge(to_sri(BRIDGE_SRI), bridge, RequirementTags::default())
        .await?;
    let mut plus_events = sorg.subscribe(PLUS_EVENT).await?;
    let mut hash_events = sorg.subscribe(HASH_EVENT).await?;
    let mut exact_events = sorg.subscribe(EXACT_EVENT).await?;

    // Assert I — the exact ingress delivers, which also proves the subscriptions are live
    mqtt_ingress_round_trip(
        &broker,
        &mut exact_events,
        "exact/topic",
        "exact",
        Duration::from_secs(15),
    )
    .await?;

    // Act — one publish per probe topic; `plant/a/b/temp` matches no filter
    for topic in [
        "plant/a/temp",
        "plant/b/temp",
        "plant/a/b/temp",
        "site",
        "site/x/y",
    ] {
        broker.publish(topic, topic.as_bytes().to_vec()).await;
    }

    // Assert II — each wildcard ingress got exactly its matches
    assert_eq!(
        received_events(&mut plus_events, 2).await?,
        [
            r#"{"payload":"plant/a/temp"}"#,
            r#"{"payload":"plant/b/temp"}"#
        ]
    );
    assert_eq!(
        received_events(&mut hash_events, 2).await?,
        [r#"{"payload":"site"}"#, r#"{"payload":"site/x/y"}"#]
    );
    Ok(())
}

/// Deploying a second bridge under an sri already claimed by a live bridge is rejected as
/// an explicit `DuplicateSri` deploy error — not a panic or a silent half-spawn — and the
/// first bridge is left untouched.
#[test_framework::test(worker_threads = 1)]
async fn bridge_deploy_sri_collision() -> anyhow::Result<()> {
    let (swarm, _node) = start_full_node().await?;
    let sorg = swarm.get_sorg();

    let mock_server = HttpMockHandle::start().await;
    mock_server
        .expect_post("/api/data", b"first-bridge".to_vec())
        .await;

    sorg.deploy_http_bridge(
        to_sri(HTTP_BRIDGE_SRI),
        http_bridge_api(HTTP_BRIDGE_SRI, mock_server.url()),
        RequirementTags::default(),
    )
    .await?;
    assert!(sorg.placement_exists(&to_sri(HTTP_BRIDGE_SRI)).await?);

    // Act — attempt to deploy a second (mqtt) bridge under the same sri.
    // Its app name must differ from the first bridge's so the collision is
    // decided by the sri claim, not the app-name guard that precedes it.
    // The collision is decided before the bridge connects, so no broker runs.
    let colliding_bridge = MqttBridge {
        cell_name: MQTT_BRIDGE_SRI.to_owned(),
        broker: "mqtt://localhost:1883".to_owned(),
        ingress: vec![],
        egress: vec![],
    };
    let err = assert_err!(
        sorg.deploy_mqtt_bridge(
            to_sri(HTTP_BRIDGE_SRI),
            colliding_bridge,
            RequirementTags::default()
        )
        .await,
        "deploying a bridge under an sri already in use should be rejected"
    );

    // Assert — explicit DuplicateSri, not a panic; the first bridge is untouched
    let DeploymentError::DuplicateSri { sri } = &err else {
        panic!("expected DuplicateSri, got: {err:?}");
    };
    assert_eq!(*sri, to_sri(HTTP_BRIDGE_SRI));

    let entry = sorg
        .get_placement(&to_sri(HTTP_BRIDGE_SRI))
        .await?
        .context("first bridge should still be registered after the rejected collision")?;
    assert!(
        matches!(entry.kind, PlacementKind::Bridge { .. }),
        "first bridge's placement kind should be untouched, got {:?}",
        entry.kind
    );

    // Assert — the first bridge is still live: commanding it still fires its outbound call.
    // (Fire-and-forget, so wait for the mock rather than await a response.)
    sorg.send(HTTP_BRIDGE_SRI, "fetch_data", None).await?;
    wait_for_post(&mock_server, "/api/data")
        .await
        .context("the first bridge should still call out after the rejected collision")?;
    Ok(())
}

/// A bridge whose external endpoint is unreachable fails deploy with an explicit error
/// — not a panic or a silent half-spawn — and leaves no cell registered behind.
#[test_framework::test(worker_threads = 1)]
async fn bridge_deploy_native_spawn_failure() -> anyhow::Result<()> {
    const UNREACHABLE_BRIDGE_SRI: &str = "unreachable_mqtt_bridge";

    let (swarm, _node) = start_full_node().await?;
    let sorg = swarm.get_sorg();

    // Nothing listens on this port, so connecting to the broker fails immediately.
    let bridge = MqttBridge {
        cell_name: UNREACHABLE_BRIDGE_SRI.to_owned(),
        broker: "mqtt://127.0.0.1:1".to_owned(),
        ingress: vec![],
        egress: vec![],
    };

    let err = assert_err!(
        sorg.deploy_mqtt_bridge(
            to_sri(UNREACHABLE_BRIDGE_SRI),
            bridge,
            RequirementTags::default()
        )
        .await,
        "deploying a bridge that cannot reach its broker should fail, not hang or panic"
    );
    assert!(
        matches!(err, DeploymentError::DeploymentFailed(_)),
        "expected DeploymentFailed, got: {err:?}"
    );

    // No half-spawned cell is left registered behind the failed deploy.
    assert!(
        !sorg
            .placement_exists(&to_sri(UNREACHABLE_BRIDGE_SRI))
            .await?
    );
    Ok(())
}

/// Undeploying a bridge sri that was never deployed is a clean, defined error — not a
/// panic — the same as for any other cell kind.
#[test_framework::test(worker_threads = 1)]
async fn bridge_undeploy_when_absent() -> anyhow::Result<()> {
    let (swarm, _node) = start_full_node().await?;

    let err_msg = assert_err!(
        swarm
            .get_sorg()
            .undeploy_cell(to_sri("never_deployed_bridge"))
            .await,
        "undeploying a bridge sri that was never deployed should fail cleanly"
    )
    .to_string();
    assert!(
        err_msg.contains("not deployed"),
        "expected a 'not deployed' error, got: {err_msg}"
    );
    Ok(())
}

/// Plants the placement row a bridge deploy leaves behind, with no bridge task behind
/// it. This is the state an orchestrator restart produces: the bridge registry lives
/// only in the process that spawned the bridge, the row outlives that process.
async fn plant_orphaned_bridge_row(session: &zenoh::Session, name: &str) -> anyhow::Result<()> {
    let sri = to_sri(name);
    let gen_id = Gen::from_parts(1, 1);
    let placeholder = PlacementEntry {
        sri,
        kind: PlacementKind::Placeholder,
        app: Some(name.to_owned()),
        gen_id,
    };
    assert_eq!(
        claim_placement(session, placeholder).await?,
        PlacementClaimOutcome::Claimed
    );
    let entry = PlacementEntry {
        sri,
        kind: PlacementKind::Bridge { sri },
        app: Some(name.to_owned()),
        gen_id,
    };
    assert_eq!(
        commit_placement(session, entry).await?,
        FenceOutcome::Applied
    );
    Ok(())
}

/// A bridge row whose bridge is no longer running anywhere must still undeploy.
/// Releasing the row is the authoritative delete, and nothing else ever releases it.
#[test_framework::test(worker_threads = 1)]
async fn bridge_undeploy_releases_row_with_no_bridge_behind_it() -> anyhow::Result<()> {
    const ORPHAN_SRI: &str = "orphaned_bridge";
    let (swarm, _node) =
        start_in_process_node(|rt| rt.orchestration(Default::default()).db()).await?;
    let sorg = swarm.get_sorg();

    plant_orphaned_bridge_row(swarm.get_session(), ORPHAN_SRI).await?;
    assert!(sorg.placement_exists(&to_sri(ORPHAN_SRI)).await?);

    sorg.undeploy_cell(to_sri(ORPHAN_SRI)).await?;

    assert!(!sorg.placement_exists(&to_sri(ORPHAN_SRI)).await?);
    Ok(())
}

/// The same orphan seen from the app: deleting the app must clear the row so the app
/// name is free again, and a fresh deploy under that name must then be admitted rather
/// than rejected as already deployed.
#[test_framework::test(worker_threads = 1)]
async fn app_delete_clears_orphaned_bridge_row_and_frees_the_app_name() -> anyhow::Result<()> {
    const ORPHAN_SRI: &str = "orphaned_app_bridge";
    let (swarm, _node) = start_full_node().await?;
    let sorg = swarm.get_sorg();

    plant_orphaned_bridge_row(swarm.get_session(), ORPHAN_SRI).await?;

    sorg.delete_application(ORPHAN_SRI).await?;
    assert!(!sorg.placement_exists(&to_sri(ORPHAN_SRI)).await?);

    let mock_server = HttpMockHandle::start().await;
    sorg.deploy_http_bridge(
        to_sri(ORPHAN_SRI),
        http_bridge_api(ORPHAN_SRI, mock_server.url()),
        RequirementTags::default(),
    )
    .await?;
    assert!(sorg.placement_exists(&to_sri(ORPHAN_SRI)).await?);
    Ok(())
}
