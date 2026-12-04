//! Event pub/sub integration tests.
//!
//! Migrated to the new cell model: commands are fire-and-forget (`command_send`),
//! event subscription is runtime-driven (the runtime auto-subscribes to a cell's
//! discovered `event_*` handlers), and the host observes results via
//! `subscribe_cell_event`.

use std::time::Duration;

use claims::assert_none;
use test_framework::{
    setup::{Fixture, start_cell_node},
    swarm::SorgExt,
};

const EVENT_PUBLISH: Fixture = Fixture {
    dir: "../../tests/fixtures/event_publish",
    name: "event_publish",
};
const EVENT_SUBSCRIBE: Fixture = Fixture {
    dir: "../../tests/fixtures/event_subscribe",
    name: "event_subscribe",
};
const EVENT_SUBSCRIBE_B: Fixture = Fixture {
    dir: "../../tests/fixtures/event_subscribe_b",
    name: "event_subscribe_b",
};

const EVENT_ONE: &str = "my_event";
const EVENT_TWO: &str = "other_event";
const EVENT_THREE: &str = "third_event";

const CMD_PUBLISH: &str = "publish_event";

const SRI_PUB: &str = "publisher";
const SRI_SUB: &str = "subscriber";
const SRI_SUB_B: &str = "subscriber_b";

#[test_framework::test(worker_threads = 1)]
pub async fn sorg_client_event_pub_sub() -> anyhow::Result<()> {
    // Arrange – bring up a minimal swarm so we have a running zenoh + plugins
    let t = start_cell_node([]).await?;
    let sorg = t.swarm.get_sorg();

    // Act I – subscribe to the first event
    let mut event_queue = sorg.subscribe(EVENT_ONE).await?;

    // Act II – publish on the subscribed event
    let payload = b"hello world".to_vec();
    sorg.publish_cell_event(EVENT_ONE, Some(payload.clone()))
        .await?;

    // Assert I - we have subscribed so we expect to receive it
    let received = event_queue.receive().await?;
    assert_eq!(payload, received);

    // Act III – publish on a different event
    let other_payload = b"should not be received".to_vec();
    sorg.publish_cell_event(EVENT_TWO, Some(other_payload))
        .await?;

    // Assert II – we should not receive this one at the event queue
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_none!(event_queue.try_receive().await?);
    Ok(())
}

#[test_framework::test(worker_threads = 1)]
pub async fn cell_publishes_event() -> anyhow::Result<()> {
    // Arrange - bring up a swarm and register the test publisher
    let t = start_cell_node([EVENT_PUBLISH]).await?;
    let sorg = t.swarm.get_sorg();
    let mut e_queue = sorg.subscribe(EVENT_ONE).await?;

    // Act - load cell + command it to publish (fire-and-forget)
    sorg.deploy_by_name("event_publish.wasm", SRI_PUB).await?;
    sorg.send(SRI_PUB, CMD_PUBLISH, None).await?;

    // Assert - we expect to receive the event
    let expected = b"pub_payload";
    let received = e_queue.receive().await?;
    assert_eq!(*expected, *received);
    Ok(())
}

#[test_framework::test(worker_threads = 1)]
pub async fn cell_subscribes_to_event() -> anyhow::Result<()> {
    // Arrange - bring up swarm and register the subscriber cell
    let t = start_cell_node([EVENT_SUBSCRIBE]).await?;
    let sorg = t.swarm.get_sorg();

    let mut e_queue = sorg.subscribe(EVENT_TWO).await?; // event the sub cell pubs to in its handler

    // Act I - load cell (runtime auto-subscribes it to `my_event` from its `event_my_event` export)
    sorg.deploy_by_name("event_subscribe.wasm", SRI_SUB).await?;

    // Act II - publish an event via sorg-client
    let expected = b"hello from sorg-client";
    sorg.publish_cell_event(EVENT_ONE, Some(expected.to_vec()))
        .await?;

    // Assert - check that the cell received it then published on the other event
    let received = e_queue.receive().await?;
    assert_eq!(*expected, *received);
    Ok(())
}

#[test_framework::test(worker_threads = 1)]
pub async fn cell_to_cell_event_fan_out() -> anyhow::Result<()> {
    // Arrange - register all three modules: publisher + two subscribers forwarding to different events
    let t = start_cell_node([EVENT_PUBLISH, EVENT_SUBSCRIBE, EVENT_SUBSCRIBE_B]).await?;
    let sorg = t.swarm.get_sorg();

    // Subscribe the sorg-client to both forwarded events
    let mut queue_a = sorg.subscribe(EVENT_TWO).await?;
    let mut queue_b = sorg.subscribe(EVENT_THREE).await?;

    // Load publisher and both subscriber cells
    sorg.deploy_by_name("event_publish.wasm", SRI_PUB).await?;
    sorg.deploy_by_name("event_subscribe.wasm", SRI_SUB).await?;
    sorg.deploy_by_name("event_subscribe_b.wasm", SRI_SUB_B)
        .await?;

    // Act - command the publisher to fire the event (fire-and-forget)
    sorg.send(SRI_PUB, CMD_PUBLISH, None).await?;
    tokio::time::sleep(Duration::from_millis(200)).await;

    // Assert - both subscribers should have forwarded the payload to their respective events
    let expected = b"pub_payload";

    let received_a = queue_a.receive().await?;
    assert_eq!(*expected, *received_a);

    let received_b = queue_b.receive().await?;
    assert_eq!(*expected, *received_b);
    Ok(())
}
